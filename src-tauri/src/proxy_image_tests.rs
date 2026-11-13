//! Offline integration checks for configured proxy → image cache → HTTP server.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::app_state::NetworkConfig;
use crate::core::{EhClient, InMemoryCookieStore};
use crate::http_images::{self, LocalImages, RemoteResolver};
use crate::image_cache::{self, ImageCache};

// A Pillow-generated, verified synthetic PNG shared with the renderer test.
const PNG: &[u8] = include_bytes!("../../e2e/fixtures/synthetic.png");

async fn read_head(stream: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") {
        assert!(bytes.len() < 16_384);
        bytes.push(stream.read_u8().await.unwrap());
    }
    String::from_utf8(bytes).unwrap()
}

async fn send_png(stream: &mut TcpStream) {
    stream
        .write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                PNG.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    stream.write_all(PNG).await.unwrap();
    stream.shutdown().await.unwrap();
}

async fn exercise_proxy(proxy_type: &str) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = listener.local_addr().unwrap().port();
    let mode = proxy_type.to_owned();
    let proxy_task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        if mode == "socks5" {
            let mut greeting = [0; 3];
            stream.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [5, 1, 0]);
            stream.write_all(&[5, 0]).await.unwrap();
            let mut header = [0; 4];
            stream.read_exact(&mut header).await.unwrap();
            assert_eq!(&header[..3], &[5, 1, 0]);
            assert_eq!(
                header[3], 3,
                "SOCKS5 proxy should resolve the destination domain, but received address type {}",
                header[3]
            );
            let length = stream.read_u8().await.unwrap() as usize;
            let mut hostname = vec![0; length];
            stream.read_exact(&mut hostname).await.unwrap();
            assert_eq!(hostname, b"proxy-image.invalid");
            let mut port = [0; 2];
            stream.read_exact(&mut port).await.unwrap();
            assert_eq!(port, [0, 80]);
            stream
                .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0])
                .await
                .unwrap();
            let head = read_head(&mut stream).await;
            assert!(head.starts_with("GET /preview.png HTTP/1.1\r\n"), "{head}");
        } else {
            let head = read_head(&mut stream).await;
            assert!(
                head.starts_with("GET http://proxy-image.invalid/preview.png HTTP/1.1\r\n"),
                "{head}"
            );
        }
        send_png(&mut stream).await;
    });

    let dir = std::env::temp_dir().join(format!(
        "yomira-proxy-images-{proxy_type}-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap()
    ));
    let cache = ImageCache::open(dir.clone(), 1024 * 1024).unwrap();
    let image_port = http_images::spawn_server(
        dir.clone(),
        LocalImages::default(),
        RemoteResolver::disconnected(),
    )
    .unwrap();
    let hosts = HashMap::from([(
        "proxy-image.invalid".to_owned(),
        vec![IpAddr::V4(Ipv4Addr::new(203, 0, 113, 17))],
    )]);
    let initial = NetworkConfig::default();
    let client = EhClient::new(
        initial.to_client_config().unwrap(),
        Arc::new(InMemoryCookieStore::new()),
        Arc::new(RwLock::new(hosts)),
    )
    .unwrap();
    let configured = NetworkConfig {
        proxy_type: proxy_type.to_owned(),
        proxy_host: "127.0.0.1".into(),
        proxy_port,
        ..initial
    };
    client
        .update_config(configured.to_client_config().unwrap())
        .unwrap();
    let url = "http://proxy-image.invalid/preview.png";
    let local_url = tokio::time::timeout(
        Duration::from_secs(5),
        image_cache::get_image(&client, &cache, image_port, url),
    )
    .await
    .unwrap()
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), proxy_task)
        .await
        .unwrap()
        .unwrap();
    assert!(local_url.starts_with(&format!("http://127.0.0.1:{image_port}/")));
    assert!(local_url.ends_with(".png"));
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(&local_url)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "image/png");
    assert_eq!(response.bytes().await.unwrap().as_ref(), PNG);
    // No second proxy connection is available: a second lookup must hit disk.
    assert_eq!(
        image_cache::get_image(&client, &cache, image_port, url)
            .await
            .unwrap(),
        local_url
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn http_proxy_image_is_cached_and_served_locally() {
    exercise_proxy("http").await;
}

#[tokio::test]
async fn socks5_proxy_image_is_cached_and_served_locally() {
    exercise_proxy("socks5").await;
}
