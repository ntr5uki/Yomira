//! Bounded on-disk image cache + local HTTP URL formatting.
//!
//! All thumbnails and reader pages go through here: `get_image` fetches the
//! bytes through [`EhClient::get_image_bytes`], stores them under
//! `{app_data}/image_cache/<key>.<ext>` and returns a
//! `http://127.0.0.1:<port>/<file_name>` URL served by
//! [`crate::http_images`] that the frontend can drop straight into
//! `<img src>`. (The Tauri `asset://` scheme would be nicer, but WebKit2GTK
//! refuses to load custom schemes from the dev origin — hence the loopback
//! server.)
//!
//! Keys are FNV-1a 64 (inline, no extra deps — deterministic across runs).
//! Eviction is LRU over an in-memory index (`atime` = a logical clock bumped
//! on every hit); when the total size passes the cap the oldest entries are
//! removed until at least ~10% of the cap in bytes is freed, so the cap is
//! not re-hit immediately. The index is rebuilt by scanning the directory
//! when it is missing (e.g. first run after an upgrade).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tokio::io::AsyncWriteExt;

use crate::core::error::EhError;
use crate::core::EhClient;
use crate::http_images::http_url;

/// Default cap, mirroring the original's 512 MiB `cacheThumb` budget.
pub const DEFAULT_MAX_BYTES: u64 = 500 * 1024 * 1024;
/// Fraction of entries dropped each time the cap is exceeded.
const EVICT_FRACTION: usize = 10;

/// FNV-1a 64-bit hash, hex-encoded — stable cache keys without extra crates.
pub fn cache_key(url: &str) -> String {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = FNV_OFFSET;
    for &b in url.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    format!("{hash:016x}")
}

/// Turn a cache file path into the loopback URL the webview loads.
fn serve_url(port: u16, path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    http_url(port, &name)
}

/// File extension for a cached image: prefer the original URL's suffix,
/// fall back to the response content type, finally `.jpg`.
pub fn extension_for(url: &str, content_type: &str) -> &'static str {
    let from_url = url
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match from_url.as_str() {
        "jpg" | "jpeg" => return "jpg",
        "png" => return "png",
        "gif" => return "gif",
        "webp" => return "webp",
        "avif" => return "avif",
        _ => {}
    }
    if content_type.contains("png") {
        "png"
    } else if content_type.contains("gif") {
        "gif"
    } else if content_type.contains("webp") {
        "webp"
    } else if content_type.contains("avif") {
        "avif"
    } else {
        "jpg"
    }
}

#[derive(Debug, Clone)]
struct CacheEntry {
    /// File name inside the cache dir (`<key>.<ext>`).
    file_name: String,
    size: u64,
    /// Logical access clock; higher = more recently used.
    atime: u64,
}

#[derive(Debug, Default)]
struct CacheInner {
    entries: HashMap<String, CacheEntry>,
    total: u64,
    clock: u64,
}

/// A private staging file removed if its write or publication fails, or if
/// the store future is cancelled. Its leading dot keeps it out of the index.
struct PendingCacheFile {
    path: PathBuf,
}

impl PendingCacheFile {
    fn create(dir: &Path, key: &str) -> std::io::Result<(Self, std::fs::File)> {
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        loop {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!(".{key}.{}.{}.tmp", std::process::id(), id));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => return Ok((Self { path }, file)),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
    }
}

impl Drop for PendingCacheFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// On-disk LRU cache rooted at a fixed directory.
pub struct ImageCache {
    dir: PathBuf,
    max_bytes: std::sync::atomic::AtomicU64,
    inner: Mutex<CacheInner>,
}

impl ImageCache {
    /// Open the cache rooted at `dir`, rebuilding the index from disk.
    pub fn open(dir: PathBuf, max_bytes: u64) -> Result<Self, EhError> {
        std::fs::create_dir_all(&dir)?;
        let mut inner = CacheInner::default();
        for item in std::fs::read_dir(&dir)? {
            let item = item?;
            if !item.file_type()?.is_file() {
                continue;
            }
            let name = item.file_name().to_string_lossy().into_owned();
            let Some(key) = name.split('.').next().filter(|k| k.len() == 16) else {
                continue;
            };
            let size = item.metadata()?.len();
            inner.clock += 1;
            inner.entries.insert(
                key.to_string(),
                CacheEntry {
                    file_name: name,
                    size,
                    atime: inner.clock,
                },
            );
            inner.total += size;
        }
        let cache = Self {
            dir,
            max_bytes: std::sync::atomic::AtomicU64::new(max_bytes),
            inner: Mutex::new(inner),
        };
        cache.evict_if_needed()?;
        Ok(cache)
    }

    /// Cache root (served by the loopback image server).
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_max_bytes(&self, max_bytes: u64) -> Result<(), EhError> {
        self.max_bytes
            .store(max_bytes, std::sync::atomic::Ordering::Relaxed);
        self.evict_if_needed()
    }

    /// Return the cached file for `url` if present (bumping its LRU position),
    /// or `None` on a miss.
    pub fn get(&self, url: &str) -> Result<Option<PathBuf>, EhError> {
        let key = cache_key(url);
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| EhError::Db("cache lock poisoned".into()))?;
        let Some(file_name) = inner.entries.get(&key).map(|e| e.file_name.clone()) else {
            return Ok(None);
        };
        let path = self.dir.join(&file_name);
        if !path.is_file() {
            if let Some(entry) = inner.entries.remove(&key) {
                inner.total = inner.total.saturating_sub(entry.size);
            }
            return Ok(None);
        }
        inner.clock += 1;
        let clock = inner.clock;
        if let Some(entry) = inner.entries.get_mut(&key) {
            entry.atime = clock;
        }
        Ok(Some(path))
    }

    /// Store `bytes` for `url` and return the file path (replacing any
    /// previous entry). The write runs on the async fs so multi-MB reader
    /// pages don't block a runtime worker; eviction runs after the write.
    pub async fn store(
        &self,
        url: &str,
        bytes: &[u8],
        extension: &str,
    ) -> Result<PathBuf, EhError> {
        let key = cache_key(url);
        let file_name = format!("{key}.{extension}");
        let path = self.dir.join(&file_name);
        let (tmp, file) = PendingCacheFile::create(&self.dir, &key)?;
        let mut file = tokio::fs::File::from_std(file);
        file.write_all(bytes).await?;
        file.flush().await?;
        drop(file);

        // Publish and update the index together so concurrent stores cannot
        // leave the file from one write indexed with another write's size.
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| EhError::Db("cache lock poisoned".into()))?;
        std::fs::rename(&tmp.path, &path)?;
        if let Some(old) = inner
            .entries
            .get(&key)
            .filter(|old| old.file_name != file_name)
        {
            if let Err(err) = std::fs::remove_file(self.dir.join(&old.file_name)) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    // Keep the previous index entry if its file cannot be removed.
                    if let Err(rollback_err) = std::fs::remove_file(&path) {
                        return Err(EhError::Eh(format!(
                            "io error removing previous cache file: {err}; \
                             could not remove replacement: {rollback_err}"
                        )));
                    }
                    return Err(err.into());
                }
            }
        }
        if let Some(old) = inner.entries.remove(&key) {
            inner.total = inner.total.saturating_sub(old.size);
        }
        inner.clock += 1;
        let clock = inner.clock;
        inner.entries.insert(
            key,
            CacheEntry {
                file_name,
                size: bytes.len() as u64,
                atime: clock,
            },
        );
        inner.total += bytes.len() as u64;
        drop(inner);
        self.evict_if_needed()?;
        Ok(path)
    }

    /// Drop the oldest entries until the total is back under the cap. When
    /// eviction triggers, at least 1/`EVICT_FRACTION` of the cap in *bytes*
    /// goes, so the cap is not re-hit immediately on the next stores; the
    /// single pass always continues until the total is under the cap.
    fn evict_if_needed(&self) -> Result<(), EhError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| EhError::Db("cache lock poisoned".into()))?;
        let max = self.max_bytes();
        if inner.total <= max {
            return Ok(());
        }
        let target_free = (max / EVICT_FRACTION as u64).max(1);
        let mut victims: Vec<(String, u64)> = inner
            .entries
            .iter()
            .map(|(k, e)| (k.clone(), e.atime))
            .collect();
        victims.sort_by_key(|(_, atime)| *atime);
        let mut freed = 0u64;
        for (key, _) in victims {
            // `inner.total` already excludes every entry freed so far.
            if freed >= target_free && inner.total <= max {
                break;
            }
            if let Some(entry) = inner.entries.get(&key) {
                if let Err(err) = std::fs::remove_file(self.dir.join(&entry.file_name)) {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        return Err(err.into());
                    }
                }
            }
            if let Some(entry) = inner.entries.remove(&key) {
                freed += entry.size;
                inner.total = inner.total.saturating_sub(entry.size);
            }
        }
        Ok(())
    }
}

/// Cache `url` if it is not already stored and return the file backing it.
/// Must run on the runtime that owns the client: reqwest pools connections
/// against the reactor that created them.
pub async fn ensure_cached(
    client: &EhClient,
    cache: &ImageCache,
    url: &str,
) -> Result<PathBuf, EhError> {
    if let Some(path) = cache.get(url)? {
        return Ok(path);
    }
    // Thumbs from ehgt need no referer; everything else (reader pages on the
    // exhentai image hosts) requires one or the server answers 403.
    let referer = if url.contains("ehgt.org") {
        None
    } else {
        Some(crate::core::client::url::referer(client.site()))
    };
    let (bytes, content_type) = client.get_image_bytes(url, referer).await?;
    cache
        .store(url, &bytes, extension_for(url, &content_type))
        .await
}

/// Fetch `url` through the client (with hotlink referer rules) and return a
/// ready-to-display loopback URL, using the disk cache when possible.
pub async fn get_image(
    client: &EhClient,
    cache: &ImageCache,
    port: u16,
    url: &str,
) -> Result<String, EhError> {
    Ok(serve_url(port, &ensure_cached(client, cache, url).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "exviewer-cache-test-{tag}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn review_cache_cap_reduction_must_respect_new_limit() {
        let dir = temp_dir("review-shrink");
        let cache = ImageCache::open(dir.clone(), 1000).unwrap();
        for n in 0..3 {
            cache
                .store(&format!("https://review/{n}.jpg"), &[0; 100], "jpg")
                .await
                .unwrap();
        }
        cache.set_max_bytes(100).unwrap();
        let total = cache.inner.lock().unwrap().total;
        assert!(
            total <= 100,
            "new limit 100 bytes, actual cached bytes {total}"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn review_concurrent_same_url_stores_must_both_succeed() {
        let dir = temp_dir("review-concurrent");
        let cache = ImageCache::open(dir.clone(), 1000).unwrap();
        let (a, b) = tokio::join!(
            cache.store("https://review/same.jpg", &[1; 100], "jpg"),
            cache.store("https://review/same.jpg", &[1; 100], "jpg")
        );
        assert!(a.is_ok() && b.is_ok(), "concurrent stores: {a:?}; {b:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_same_url_preserves_content_and_single_index_entry() {
        use std::sync::Arc;

        let dir = temp_dir("concurrent-content");
        let cache = Arc::new(ImageCache::open(dir.clone(), DEFAULT_MAX_BYTES).unwrap());
        let barrier = Arc::new(tokio::sync::Barrier::new(24));
        let url = "https://review/same";
        let mut tasks = Vec::new();
        for n in 0..24u8 {
            let cache = Arc::clone(&cache);
            let barrier = Arc::clone(&barrier);
            tasks.push(tokio::spawn(async move {
                let bytes = vec![n + 1; 4096 + usize::from(n) * 131];
                let ext = if n.is_multiple_of(2) { "jpg" } else { "png" };
                barrier.wait().await;
                cache.store(url, &bytes, ext).await
            }));
        }
        for task in tasks {
            task.await.unwrap().unwrap();
        }

        let path = cache.get(url).unwrap().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let n = bytes[0] - 1;
        assert!(n < 24);
        assert_eq!(bytes, vec![n + 1; 4096 + usize::from(n) * 131]);
        assert_eq!(
            path.extension().unwrap(),
            if n.is_multiple_of(2) { "jpg" } else { "png" }
        );
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert_eq!(files.len(), 1, "old extensions or staging files remain");
        {
            let inner = cache.inner.lock().unwrap();
            assert_eq!(inner.entries.len(), 1);
            assert_eq!(inner.total, bytes.len() as u64);
            assert_eq!(inner.entries[&cache_key(url)].size, bytes.len() as u64);
        }
        drop(cache);
        let reopened = ImageCache::open(dir.clone(), DEFAULT_MAX_BYTES).unwrap();
        assert_eq!(reopened.inner.lock().unwrap().total, bytes.len() as u64);
        assert_eq!(
            std::fs::read(reopened.get(url).unwrap().unwrap()).unwrap(),
            bytes
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_different_urls_can_stage_before_either_publishes() {
        use std::sync::Arc;
        use std::time::Duration;

        let dir = temp_dir("concurrent-distinct");
        let cache = Arc::new(ImageCache::open(dir.clone(), DEFAULT_MAX_BYTES).unwrap());
        let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let lock_cache = Arc::clone(&cache);
        let lock_thread = std::thread::spawn(move || {
            let _guard = lock_cache.inner.lock().unwrap();
            locked_tx.send(()).unwrap();
            let _ = release_rx.recv();
        });
        locked_rx.await.unwrap();

        let first_cache = Arc::clone(&cache);
        let first = tokio::spawn(async move {
            first_cache
                .store("https://review/a", &[1; 65536], "jpg")
                .await
        });
        let second_cache = Arc::clone(&cache);
        let second = tokio::spawn(async move {
            second_cache
                .store("https://review/b", &[2; 65536], "png")
                .await
        });
        let both_staged = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let count = std::fs::read_dir(&dir)
                    .unwrap()
                    .flatten()
                    .filter(|entry| {
                        entry.file_name().to_string_lossy().starts_with('.')
                            && entry
                                .metadata()
                                .map(|meta| meta.len() == 65536)
                                .unwrap_or(false)
                    })
                    .count();
                if count == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        release_tx.send(()).unwrap();
        lock_thread.join().unwrap();
        let first = first.await.unwrap().unwrap();
        let second = second.await.unwrap().unwrap();
        assert!(
            both_staged.is_ok(),
            "different URLs did not stage independently"
        );
        assert_eq!(std::fs::read(first).unwrap(), vec![1; 65536]);
        assert_eq!(std::fs::read(second).unwrap(), vec![2; 65536]);
        assert_eq!(cache.inner.lock().unwrap().total, 2 * 65536);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn failed_publish_cleans_staging_and_preserves_previous_entry() {
        let dir = temp_dir("publish-failure");
        let cache = ImageCache::open(dir.clone(), DEFAULT_MAX_BYTES).unwrap();
        let url = "https://review/failure";
        let original = cache.store(url, &[7; 100], "jpg").await.unwrap();
        let blocked = dir.join(format!("{}.png", cache_key(url)));
        std::fs::create_dir(&blocked).unwrap();

        assert!(cache.store(url, &[9; 200], "png").await.is_err());
        assert_eq!(cache.get(url).unwrap().unwrap(), original);
        assert_eq!(std::fs::read(original).unwrap(), vec![7; 100]);
        assert_eq!(cache.inner.lock().unwrap().total, 100);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn failed_old_extension_removal_rolls_back_replacement() {
        let dir = temp_dir("old-removal-failure");
        let cache = ImageCache::open(dir.clone(), DEFAULT_MAX_BYTES).unwrap();
        let url = "https://review/old-removal";
        let original = cache.store(url, &[7; 100], "jpg").await.unwrap();
        std::fs::remove_file(&original).unwrap();
        std::fs::create_dir(&original).unwrap();
        let replacement = dir.join(format!("{}.png", cache_key(url)));

        assert!(cache.store(url, &[9; 200], "png").await.is_err());
        assert!(!replacement.exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert!(cache.get(url).unwrap().is_none());
        assert_eq!(cache.inner.lock().unwrap().total, 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cancelled_store_removes_its_staging_file() {
        use std::future::Future;
        use std::task::Poll;

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let dir = temp_dir("cancel-store");
            let cache = ImageCache::open(dir.clone(), DEFAULT_MAX_BYTES).unwrap();
            let (started_tx, started_rx) = tokio::sync::oneshot::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                started_tx.send(()).unwrap();
                let _ = release_rx.recv();
            });
            started_rx.await.unwrap();

            // Keep the filesystem worker busy so store pauses after creating
            // its staging file and before its background write can finish.
            let bytes = vec![42; 65536];
            let mut store = Box::pin(cache.store("https://review/cancel", &bytes, "jpg"));
            let poll = std::future::poll_fn(|cx| Poll::Ready(store.as_mut().poll(cx))).await;
            assert!(poll.is_pending());
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
            drop(store);
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

            release_tx.send(()).unwrap();
            blocker.await.unwrap();
            tokio::task::spawn_blocking(|| ()).await.unwrap();
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
            assert!(cache.get("https://review/cancel").unwrap().is_none());
            std::fs::remove_dir_all(dir).unwrap();
        });
    }

    #[test]
    fn staged_file_is_not_indexed_and_is_removed_on_drop() {
        use std::io::Write;

        let dir = temp_dir("staging");
        let url = "https://review/staging";
        let (pending, mut file) = PendingCacheFile::create(&dir, &cache_key(url)).unwrap();
        file.write_all(&[1; 20]).unwrap();
        let cache = ImageCache::open(dir.clone(), DEFAULT_MAX_BYTES).unwrap();
        assert!(cache.get(url).unwrap().is_none());
        assert_eq!(cache.inner.lock().unwrap().total, 0);
        let path = pending.path.clone();
        drop(file);
        drop(pending);
        assert!(!path.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cache_key_is_stable_and_distinct() {
        assert_eq!(
            cache_key("https://ehgt.org/a.jpg"),
            cache_key("https://ehgt.org/a.jpg")
        );
        assert_ne!(
            cache_key("https://ehgt.org/a.jpg"),
            cache_key("https://ehgt.org/b.jpg")
        );
        assert_eq!(cache_key("x").len(), 16);
        assert!(cache_key("x").chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[tokio::test]
    async fn serve_url_uses_loopback_http() {
        let dir = temp_dir("url");
        let cache = ImageCache::open(dir.clone(), DEFAULT_MAX_BYTES).unwrap();
        let path = cache
            .store("https://x/a.jpg", &[0u8; 4], "jpg")
            .await
            .unwrap();
        let url = serve_url(4321, &path);
        assert!(url.starts_with("http://127.0.0.1:4321/"), "{url}");
        assert!(url.ends_with(".jpg"), "{url}");
        let name = &url[url.rfind('/').unwrap() + 1..];
        assert!(
            name[..name.rfind('.').unwrap()]
                .chars()
                .all(|c| c.is_ascii_hexdigit()),
            "{url}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn extension_prefers_url_then_content_type() {
        assert_eq!(extension_for("https://x/a.JPG?y=1", ""), "jpg");
        assert_eq!(extension_for("https://x/a.webp", ""), "webp");
        assert_eq!(extension_for("https://x/a", "image/png"), "png");
        assert_eq!(
            extension_for("https://x/a.bin", "application/octet-stream"),
            "jpg"
        );
    }

    #[tokio::test]
    async fn store_get_roundtrip_and_lru_eviction() {
        let dir = temp_dir("lru");
        // 100-byte cap: three 40-byte files must trigger eviction.
        let cache = ImageCache::open(dir.clone(), 100).unwrap();

        let path = cache
            .store("https://x/a.jpg", &[0u8; 40], "jpg")
            .await
            .unwrap();
        assert!(path.is_file());
        cache
            .store("https://x/b.jpg", &[0u8; 40], "jpg")
            .await
            .unwrap();
        cache
            .store("https://x/c.jpg", &[0u8; 40], "jpg")
            .await
            .unwrap();

        // Oldest (a) was evicted once the cap was exceeded; b and c remain.
        assert!(cache.get("https://x/a.jpg").unwrap().is_none());
        assert!(cache.get("https://x/b.jpg").unwrap().is_some());
        assert!(cache.get("https://x/c.jpg").unwrap().is_some());

        // b and c were both touched above, so b is the coldest of the two;
        // storing d must evict b and keep the recently used c.
        cache
            .store("https://x/d.jpg", &[0u8; 40], "jpg")
            .await
            .unwrap();
        assert!(cache.get("https://x/b.jpg").unwrap().is_none());
        assert!(cache.get("https://x/c.jpg").unwrap().is_some());
        assert!(cache.get("https://x/d.jpg").unwrap().is_some());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn eviction_gets_under_cap_in_one_pass() {
        let dir = temp_dir("evict-pass");
        // 100-byte cap, 8-byte entries: the old count-based eviction (10% of
        // ~15 entries = 2) could not free enough bytes and re-triggered on
        // every subsequent store. The byte-targeted pass must leave the
        // total under the cap after a single store.
        let cache = ImageCache::open(dir.clone(), 100).unwrap();
        for i in 0..15 {
            cache
                .store(&format!("https://x/{i}.jpg"), &[0u8; 8], "jpg")
                .await
                .unwrap();
        }
        let total = cache.inner.lock().unwrap().total;
        assert!(total <= 100, "total {total} still over cap after eviction");
        // LRU order kept: the most recent entries survive on disk.
        assert!(cache.get("https://x/14.jpg").unwrap().is_some());
        assert!(cache.get("https://x/0.jpg").unwrap().is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn eviction_large_shrink_respects_lru_with_unequal_sizes() {
        let dir = temp_dir("evict-unequal");
        let cache = ImageCache::open(dir.clone(), 1000).unwrap();
        let entries = [
            ("https://x/a.jpg", 10),
            ("https://x/b.jpg", 70),
            ("https://x/c.jpg", 5),
            ("https://x/d.jpg", 90),
            ("https://x/e.jpg", 25),
        ];
        let mut paths = Vec::new();
        for &(url, size) in &entries {
            paths.push(cache.store(url, &vec![0; size], "jpg").await.unwrap());
        }
        // Make the first entry the newest; eviction must start with b.
        assert!(cache.get(entries[0].0).unwrap().is_some());

        cache.set_max_bytes(60).unwrap();

        assert_eq!(cache.inner.lock().unwrap().total, 35);
        for index in [0, 4] {
            assert!(paths[index].is_file());
            assert!(cache.get(entries[index].0).unwrap().is_some());
        }
        for index in [1, 2, 3] {
            assert!(!paths[index].exists());
            assert!(cache.get(entries[index].0).unwrap().is_none());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn eviction_large_shrink_handles_freed_exceeding_remaining() {
        let dir = temp_dir("evict-underflow");
        let cache = ImageCache::open(dir.clone(), 1000).unwrap();
        let mut paths = Vec::new();
        for i in 0..3 {
            paths.push(
                cache
                    .store(&format!("https://x/{i}.jpg"), &[0; 100], "jpg")
                    .await
                    .unwrap(),
            );
        }

        cache.set_max_bytes(1).unwrap();

        assert_eq!(cache.inner.lock().unwrap().total, 0);
        assert!(paths.iter().all(|path| !path.exists()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn eviction_zero_cap_removes_all_positive_size_files() {
        let dir = temp_dir("evict-zero");
        let cache = ImageCache::open(dir.clone(), 1000).unwrap();
        let mut paths = Vec::new();
        for i in 0..4 {
            paths.push(
                cache
                    .store(&format!("https://x/{i}.jpg"), &[0; 8], "jpg")
                    .await
                    .unwrap(),
            );
        }

        cache.set_max_bytes(0).unwrap();

        assert_eq!(cache.inner.lock().unwrap().total, 0);
        for (i, path) in paths.iter().enumerate() {
            assert!(!path.exists());
            assert!(cache.get(&format!("https://x/{i}.jpg")).unwrap().is_none());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn eviction_frees_ten_percent_even_after_reaching_cap() {
        let dir = temp_dir("evict-fraction");
        let cache = ImageCache::open(dir.clone(), 100).unwrap();
        let mut small_paths = Vec::new();
        for i in 0..3 {
            small_paths.push(
                cache
                    .store(&format!("https://x/small-{i}.jpg"), &[0; 4], "jpg")
                    .await
                    .unwrap(),
            );
        }
        let large_path = cache
            .store("https://x/large.jpg", &[0; 88], "jpg")
            .await
            .unwrap();
        assert_eq!(cache.inner.lock().unwrap().total, 100);
        assert!(small_paths.iter().all(|path| path.is_file()));

        let newest_path = cache
            .store("https://x/newest.jpg", &[0; 1], "jpg")
            .await
            .unwrap();

        assert_eq!(cache.inner.lock().unwrap().total, 89);
        assert!(small_paths.iter().all(|path| !path.exists()));
        assert!(large_path.is_file());
        assert!(newest_path.is_file());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn eviction_keeps_accounting_if_removal_fails() {
        let dir = temp_dir("evict-remove-error");
        let cache = ImageCache::open(dir.clone(), 100).unwrap();
        let url = "https://x/unremovable.jpg";
        let path = cache.store(url, &[0; 8], "jpg").await.unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();

        assert!(cache.set_max_bytes(0).is_err());

        let inner = cache.inner.lock().unwrap();
        assert_eq!(inner.total, 8);
        assert!(inner.entries.contains_key(&cache_key(url)));
        drop(inner);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn eviction_discards_already_missing_files() {
        let dir = temp_dir("evict-missing");
        let cache = ImageCache::open(dir.clone(), 100).unwrap();
        let first = cache
            .store("https://x/missing.jpg", &[0; 8], "jpg")
            .await
            .unwrap();
        let second = cache
            .store("https://x/present.jpg", &[0; 8], "jpg")
            .await
            .unwrap();
        std::fs::remove_file(first).unwrap();

        cache.set_max_bytes(0).unwrap();

        assert_eq!(cache.inner.lock().unwrap().total, 0);
        assert!(!second.exists());
        assert!(cache.inner.lock().unwrap().entries.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn eviction_removes_oversized_entry_on_open() {
        let dir = temp_dir("evict-oversized");
        let url = "https://x/oversized.jpg";
        let path = dir.join(format!("{}.jpg", cache_key(url)));
        std::fs::write(&path, [0; 101]).unwrap();

        let cache = ImageCache::open(dir.clone(), 100).unwrap();

        assert_eq!(cache.inner.lock().unwrap().total, 0);
        assert!(!path.exists());
        assert!(cache.get(url).unwrap().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn index_survives_reopen() {
        let dir = temp_dir("reopen");
        let cache = ImageCache::open(dir.clone(), DEFAULT_MAX_BYTES).unwrap();
        cache
            .store("https://x/z.png", &[1u8; 10], "png")
            .await
            .unwrap();
        drop(cache);

        let cache = ImageCache::open(dir.clone(), DEFAULT_MAX_BYTES).unwrap();
        let path = cache
            .get("https://x/z.png")
            .unwrap()
            .expect("entry rebuilt from disk");
        assert!(path.is_file());
        assert_eq!(path.extension().unwrap(), "png");

        std::fs::remove_dir_all(&dir).ok();
    }
}
