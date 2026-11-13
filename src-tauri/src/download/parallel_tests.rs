use super::*;
use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

struct Request {
    gid: u64,
    index: i32,
    release: oneshot::Sender<Result<(), EhError>>,
}

#[derive(Default)]
struct Activity {
    active: AtomicUsize,
    peak: AtomicUsize,
}

struct ActiveFetch(Arc<Activity>);
impl Drop for ActiveFetch {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

struct ControlledSource {
    requests: mpsc::UnboundedSender<Request>,
    activity: Arc<Activity>,
}

impl PageSource for ControlledSource {
    fn resolve_page<'a>(
        &'a self,
        gid: u64,
        _token: &'a str,
        index: i32,
    ) -> Pin<Box<dyn Future<Output = Result<ResolvedPage, EhError>> + Send + 'a>> {
        Box::pin(async move {
            Ok(ResolvedPage {
                image_url: format!("{gid}/{index}"),
                referer: String::new(),
                ptoken: Some(format!("token-{index}")),
            })
        })
    }

    fn fetch_image<'a>(
        &'a self,
        url: &'a str,
        _referer: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<FetchedImage, EhError>> + Send + 'a>> {
        Box::pin(async move {
            let (gid, index) = url.split_once('/').unwrap();
            let active = self.activity.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.activity.peak.fetch_max(active, Ordering::SeqCst);
            let _active = ActiveFetch(self.activity.clone());
            let (release, wait) = oneshot::channel();
            self.requests
                .send(Request {
                    gid: gid.parse().unwrap(),
                    index: index.parse().unwrap(),
                    release,
                })
                .unwrap();
            wait.await.expect("test releases the request")?;
            Ok(FetchedImage {
                bytes: url.as_bytes().to_vec(),
                extension: "jpg".into(),
            })
        })
    }
}

fn source() -> (Arc<ControlledSource>, mpsc::UnboundedReceiver<Request>) {
    let (requests, receiver) = mpsc::unbounded_channel();
    (
        Arc::new(ControlledSource {
            requests,
            activity: Arc::new(Activity::default()),
        }),
        receiver,
    )
}

async fn receive<T>(receiver: &mut mpsc::UnboundedReceiver<T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .expect("pipeline did not make progress")
        .expect("pipeline stopped unexpectedly")
}

fn temp_root() -> std::path::PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "yomira-parallel-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ))
}

type GalleryRun = (
    tokio::task::JoinHandle<(SpiderInfo, Result<(), EhError>)>,
    mpsc::UnboundedReceiver<(i32, i32)>,
    std::path::PathBuf,
);

fn start(
    root: &std::path::Path,
    source: Arc<ControlledSource>,
    budget: Arc<PageConcurrency>,
    gid: u64,
    pages: i32,
) -> GalleryRun {
    let den = GalleryDen::open(root, &gid.to_string()).unwrap();
    let path = den.path().to_path_buf();
    let (progress, receiver) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let mut info = SpiderInfo::new(gid as i64, "synthetic", pages, 1, pages);
        let result = run_gallery(
            source,
            &den,
            gid,
            "synthetic",
            pages,
            0,
            &mut info,
            Arc::new(AtomicBool::new(false)),
            budget,
            &Mutex::new(()),
            &|finished| {
                let saved = SpiderInfo::read(&den.path().join(".ehviewer"))
                    .unwrap()
                    .unwrap();
                progress.send((finished, saved.start_page)).unwrap();
            },
        )
        .await;
        (info, result)
    });
    (task, receiver, path)
}

#[tokio::test]
async fn slow_first_image_does_not_block_later_pages_or_live_limit_changes() {
    let root = temp_root();
    let (source, mut requests) = source();
    let budget = PageConcurrency::new(3);
    let (worker, mut progress, path) = start(&root, source.clone(), budget.clone(), 7, 5);
    let mut pending = HashMap::new();
    for _ in 0..3 {
        let request = receive(&mut requests).await;
        pending.insert(request.index, request);
    }
    assert_eq!(source.activity.peak.load(Ordering::SeqCst), 3);
    pending.remove(&2).unwrap().release.send(Ok(())).unwrap();
    assert_eq!(receive(&mut progress).await, (1, 0));
    let next = receive(&mut requests).await;
    assert_eq!(next.index, 3);
    pending.insert(3, next);
    assert!(GalleryDen::at(path.clone()).find_page(0).is_none());

    budget.set_limit(1);
    pending.remove(&1).unwrap().release.send(Ok(())).unwrap();
    assert_eq!(receive(&mut progress).await, (2, 0));
    pending.remove(&3).unwrap().release.send(Ok(())).unwrap();
    assert_eq!(receive(&mut progress).await, (3, 0));
    assert!(requests.try_recv().is_err());
    // Raising the value starts work without waiting for slow page zero.
    budget.set_limit(4);
    let next = receive(&mut requests).await;
    assert_eq!(next.index, 4);
    next.release.send(Ok(())).unwrap();
    assert_eq!(receive(&mut progress).await, (4, 0));
    pending.remove(&0).unwrap().release.send(Ok(())).unwrap();
    assert_eq!(receive(&mut progress).await, (5, 5));
    let (info, result) = worker.await.unwrap();
    result.unwrap();
    assert_eq!(info.ptoken_map.len(), 5);
    for index in 0..5 {
        assert_eq!(
            std::fs::read(GalleryDen::at(path.clone()).find_page(index).unwrap()).unwrap(),
            format!("7/{index}").as_bytes()
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn multiple_galleries_share_the_budget_and_aborting_releases_all_pages() {
    let root = temp_root();
    let (source, mut requests) = source();
    let budget = PageConcurrency::new(3);
    let (first, _first_progress, first_path) = start(&root, source.clone(), budget.clone(), 7, 6);
    let (second, _second_progress, second_path) =
        start(&root, source.clone(), budget.clone(), 8, 6);
    let mut pending = Vec::new();
    for _ in 0..3 {
        pending.push(receive(&mut requests).await);
    }
    assert_eq!(source.activity.active.load(Ordering::SeqCst), 3);
    assert!(requests.try_recv().is_err());
    first.abort();
    second.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    assert!(second.await.unwrap_err().is_cancelled());
    // Every permit must be reusable, including permits held by aborted children.
    let _permits = tokio::time::timeout(Duration::from_secs(5), async {
        let mut permits = Vec::new();
        for _ in 0..3 {
            permits.push(budget.acquire().await);
        }
        permits
    })
    .await
    .expect("cancelled pages leaked the global budget");
    assert_eq!(source.activity.active.load(Ordering::SeqCst), 0);
    assert_eq!(source.activity.peak.load(Ordering::SeqCst), 3);
    for request in pending {
        assert!(request.release.send(Ok(())).is_err());
    }
    assert_eq!(GalleryDen::at(first_path).count_pages(), 0);
    assert_eq!(GalleryDen::at(second_path).count_pages(), 0);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn real_http_image_bodies_transfer_concurrently() {
    use crate::core::{ClientConfig, EhClient};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct HttpSource {
        base: String,
        images: EhPageSource,
    }
    impl PageSource for HttpSource {
        fn resolve_page<'a>(
            &'a self,
            _gid: u64,
            _token: &'a str,
            index: i32,
        ) -> Pin<Box<dyn Future<Output = Result<ResolvedPage, EhError>> + Send + 'a>> {
            Box::pin(async move {
                Ok(ResolvedPage {
                    image_url: format!("{}/{index}.jpg", self.base),
                    referer: self.base.clone(),
                    ptoken: None,
                })
            })
        }
        fn fetch_image<'a>(
            &'a self,
            url: &'a str,
            referer: &'a str,
        ) -> Pin<Box<dyn Future<Output = Result<FetchedImage, EhError>> + Send + 'a>> {
            self.images.fetch_image(url, referer)
        }
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let gate = Arc::new(tokio::sync::Barrier::new(4));
    let (started, mut receiving) = mpsc::unbounded_channel();
    let release = gate.clone();
    let server = tokio::spawn(async move {
        let mut connections = tokio::task::JoinSet::new();
        for _ in 0..3 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let gate = gate.clone();
            let started = started.clone();
            connections.spawn(async move {
                let mut headers = Vec::new();
                let mut byte = [0];
                while !headers.ends_with(b"\r\n\r\n") {
                    socket.read_exact(&mut byte).await.unwrap();
                    headers.push(byte[0]);
                    assert!(headers.len() < 16384);
                }
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: 8192\r\nConnection: close\r\n\r\n").await.unwrap();
                socket.write_all(&[0x41; 1024]).await.unwrap();
                started.send(()).unwrap();
                gate.wait().await;
                socket.write_all(&[0x41; 7168]).await.unwrap();
            });
        }
        while let Some(result) = connections.join_next().await {
            result.unwrap();
        }
    });
    let root = temp_root();
    let den = GalleryDen::open(&root, "http").unwrap();
    let path = den.path().to_path_buf();
    let source = Arc::new(HttpSource {
        base: format!("http://{address}"),
        // Use an explicit loopback proxy so this test cannot inherit an external proxy.
        images: EhPageSource::new(
            EhClient::with_defaults(ClientConfig {
                proxy: Some(format!("http://{address}")),
                ..ClientConfig::default()
            })
            .unwrap()
            .into(),
        ),
    });
    let worker = tokio::spawn(async move {
        run_gallery(
            source,
            &den,
            7,
            "synthetic",
            3,
            0,
            &mut SpiderInfo::new(7, "synthetic", 3, 1, 3),
            Arc::new(AtomicBool::new(false)),
            PageConcurrency::new(3),
            &Mutex::new(()),
            &|_| {},
        )
        .await
    });
    // All three real response bodies are in flight before any can finish.
    for _ in 0..3 {
        receive(&mut receiving).await;
    }
    assert_eq!(GalleryDen::at(path.clone()).count_pages(), 0);
    release.wait().await;
    worker.await.unwrap().unwrap();
    server.await.unwrap();
    for index in 0..3 {
        assert_eq!(
            std::fs::read(GalleryDen::at(path.clone()).find_page(index).unwrap()).unwrap(),
            vec![0x41; 8192]
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn ten_images_can_transfer_before_any_one_finishes() {
    let root = temp_root();
    let (source, mut requests) = source();
    let (worker, mut progress, path) =
        start(&root, source.clone(), PageConcurrency::new(10), 7, 12);
    let mut pending = Vec::new();
    for _ in 0..10 {
        pending.push(receive(&mut requests).await);
    }
    assert_eq!(source.activity.active.load(Ordering::SeqCst), 10);
    assert_eq!(source.activity.peak.load(Ordering::SeqCst), 10);
    assert!(requests.try_recv().is_err());
    for request in pending {
        request.release.send(Ok(())).unwrap();
    }
    for _ in 0..2 {
        receive(&mut requests).await.release.send(Ok(())).unwrap();
    }
    let (_, result) = worker.await.unwrap();
    result.unwrap();
    let mut finished = Vec::new();
    while let Ok(update) = progress.try_recv() {
        finished.push(update.0);
    }
    assert_eq!(finished, (1..=12).collect::<Vec<_>>());
    assert_eq!(source.activity.peak.load(Ordering::SeqCst), 10);
    assert_eq!(GalleryDen::at(path).count_pages(), 12);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn failure_keeps_out_of_order_pages_and_resume_fetches_only_holes() {
    let root = temp_root();
    let (source, mut requests) = source();
    let budget = PageConcurrency::new(3);
    let (worker, mut progress, path) = start(&root, source.clone(), budget.clone(), 7, 3);
    let mut pending = HashMap::new();
    for _ in 0..3 {
        let request = receive(&mut requests).await;
        pending.insert(request.index, request);
    }
    pending.remove(&2).unwrap().release.send(Ok(())).unwrap();
    assert_eq!(receive(&mut progress).await, (1, 0));
    pending
        .remove(&1)
        .unwrap()
        .release
        .send(Err(EhError::Image509))
        .unwrap();
    let (_, result) = worker.await.unwrap();
    assert!(matches!(result, Err(EhError::Image509)));
    assert_eq!(GalleryDen::at(path.clone()).available_pages(3), vec![2]);

    let (resumed, mut progress, _) = start(&root, source, budget, 7, 3);
    let mut indices = Vec::new();
    for _ in 0..2 {
        let request = receive(&mut requests).await;
        assert_eq!(request.gid, 7);
        indices.push(request.index);
        request.release.send(Ok(())).unwrap();
    }
    indices.sort_unstable();
    assert_eq!(indices, vec![0, 1]);
    assert_eq!(receive(&mut progress).await.0, 2);
    assert_eq!(receive(&mut progress).await, (3, 3));
    let (_, result) = resumed.await.unwrap();
    result.unwrap();
    assert_eq!(GalleryDen::at(path).available_pages(3), vec![0, 1, 2]);
    assert!(pending.remove(&0).unwrap().release.send(Ok(())).is_err());
    std::fs::remove_dir_all(root).unwrap();
}
