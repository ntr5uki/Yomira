//! Per-gallery page pipeline — the download-mode half of `SpiderQueen.java`,
//! restructured from a lock-based state machine into one async function per
//! gallery (`run_gallery`).
//!
//! Per page `n` (0-based): resolve the page token through the `gtoken` API,
//! fetch the `s/{ptoken}/{gid}-{n}` page, parse the image URL / showkey,
//! follow a H@H JS redirect once when no `<img>` is present, then download
//! the image bytes. A bounded pool resolves and transfers multiple pages;
//! completed images are committed by page index, even when they finish out of
//! order. All galleries share the reader-preload-derived page budget.
//!
//! Network access is isolated behind [`PageSource`] so the whole pipeline
//! is unit-testable without a network (the mock lives in `manager::tests`).

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::core::client::url as eh_url;
use crate::core::error::EhError;
use crate::core::parser;
use crate::core::EhClient;

use super::concurrency::PageConcurrency;
use super::den::{GalleryDen, SpiderInfo};

/// One resolved page: the image URL plus everything needed to fetch it.
/// Port of the REQUEST stage of SpiderQueen's per-page state machine.
#[derive(Debug, Clone)]
pub struct ResolvedPage {
    pub image_url: String,
    /// Referer for the image request (the page URL itself).
    pub referer: String,
    /// Page token used to resolve this page; recorded into `.ehviewer`.
    pub ptoken: Option<String>,
}

/// One downloaded page image, ready to be written to disk (the DOWNLOADING
/// stage's result).
pub struct FetchedImage {
    pub bytes: Vec<u8>,
    /// File extension without dot, derived from the content type.
    pub extension: String,
}

/// The network seam of the download pipeline. Implemented by
/// [`EhPageSource`] in production and by a mock in tests.
pub trait PageSource: Send + Sync {
    /// Resolve page `index` to its image URL (gtoken API → gallery page →
    /// redirect follow). HTML/API requests retain the client's rate limit.
    fn resolve_page<'a>(
        &'a self,
        gid: u64,
        gtoken: &'a str,
        index: i32,
    ) -> Pin<Box<dyn Future<Output = Result<ResolvedPage, EhError>> + Send + 'a>>;

    /// Download the image bytes for a resolved page.
    fn fetch_image<'a>(
        &'a self,
        image_url: &'a str,
        referer: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<FetchedImage, EhError>> + Send + 'a>>;

    /// Apply network-config changes to an underlying client. No-op for
    /// sources without a client (mocks).
    fn update_config(&self, _config: &crate::core::ClientConfig) -> Result<(), EhError> {
        Ok(())
    }
}

/// Production [`PageSource`] driving the download engine's own [`EhClient`]
/// (port of the SpiderQueen → EhEngine call chain).
///
/// The engine uses a second client instance sharing the app's cookie store
/// and hosts table (the reader's client lives in `AppState` and cannot be
/// aliased); `apply_client_config` keeps proxy/site changes in sync — the
/// `set_network_config` command should call `DownloadManager::apply_client_config`.
pub struct EhPageSource {
    client: EhClient,
}

impl EhPageSource {
    pub fn new(client: EhClient) -> Self {
        Self { client }
    }
}

impl PageSource for EhPageSource {
    fn update_config(&self, config: &crate::core::ClientConfig) -> Result<(), EhError> {
        self.client.update_config(config.clone())
    }

    fn resolve_page<'a>(
        &'a self,
        gid: u64,
        gtoken: &'a str,
        index: i32,
    ) -> Pin<Box<dyn Future<Output = Result<ResolvedPage, EhError>> + Send + 'a>> {
        Box::pin(async move {
            // The page endpoint needs the page token (ptoken). The original
            // resolved it through the gtoken API, which now answers "Invalid
            // page." to everything, so ptokens are harvested from the gallery
            // preview pages instead (API kept as fallback inside
            // resolve_ptoken).
            let site = self.client.site();
            let ptoken = self.client.resolve_ptoken(gid, gtoken, index).await?;
            let mut data = self.client.get_page_data(gid, &ptoken, index).await?;

            // H@H redirect pages carry no <img>; follow the JS redirect once
            // and re-parse (the original does this through nl(skipHathKey)).
            if data.image_url.is_none() {
                if let Some(redirect) = data.redirect_url.clone() {
                    let referer = eh_url::gallery_detail_url(site, gid, gtoken, 0, false);
                    let body = self.client.get_string(&redirect, Some(&referer)).await?;
                    data = parser::parse_gallery_page(&body, &ptoken)?;
                }
            }

            let image_url = data
                .image_url
                .ok_or_else(|| EhError::Parse("gallery page has no image URL".into()))?;
            Ok(ResolvedPage {
                image_url,
                referer: eh_url::page_url(site, gid, index, &ptoken),
                ptoken: Some(ptoken),
            })
        })
    }

    fn fetch_image<'a>(
        &'a self,
        image_url: &'a str,
        referer: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<FetchedImage, EhError>> + Send + 'a>> {
        Box::pin(async move {
            let (bytes, content_type) = self
                .client
                .get_image_bytes(image_url, Some(referer))
                .await?;
            Ok(FetchedImage {
                bytes,
                extension: extension_from_content_type(&content_type),
            })
        })
    }
}

/// Content type → file extension without dot (jpeg → jpg, like the original
/// `MimeTypeMap` lookups; unknown types default to jpg).
pub fn extension_from_content_type(content_type: &str) -> String {
    let mime = content_type.split(';').next().unwrap_or_default().trim();
    match mime {
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/avif" => "avif",
        _ => "jpg", // image/jpeg and everything else
    }
    .to_string()
}

/// Download pages `start..pages` of gallery `gid` into `den`.
///
/// Page tasks hold a shared permit from resolution through disk commit, bounding
/// both network work and completed images waiting in memory. Only this parent
/// writes files; dropping it aborts every task, so no child can write after a
/// pause or removal. File numbers follow page indices, not completion order.
/// Metadata always records the first missing page, and progress counts actual
/// completed files, allowing an interrupted run to resume across holes.
///
/// The argument list is the per-gallery SpiderQueen input set; grouping it
/// into a struct would only shuffle the same state around.
#[allow(clippy::too_many_arguments)]
pub async fn run_gallery(
    source: Arc<dyn PageSource>,
    den: &GalleryDen,
    gid: u64,
    gtoken: &str,
    pages: i32,
    start: i32,
    spider_info: &mut SpiderInfo,
    cancel: Arc<AtomicBool>,
    concurrency: Arc<PageConcurrency>,
    files: &Mutex<()>,
    on_progress: &(dyn Fn(i32) + Send + Sync),
) -> Result<(), EhError> {
    let mut saved: BTreeSet<i32> = den.available_pages(pages).into_iter().collect();
    let mut missing = (start..pages)
        .filter(|index| !saved.contains(index))
        .collect::<Vec<_>>()
        .into_iter();
    let mut first_missing = 0;
    while first_missing < pages && saved.contains(&first_missing) {
        first_missing += 1;
    }
    let mut tasks = tokio::task::JoinSet::new();
    let mut limit = concurrency.subscribe();
    let mut exhausted = false;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(EhError::Cancelled);
        }
        let width = *limit.borrow_and_update();
        while tasks.len() < width && !exhausted {
            let Some(index) = missing.next() else {
                exhausted = true;
                break;
            };
            let source = source.clone();
            let gtoken = gtoken.to_string();
            let concurrency = concurrency.clone();
            tasks.spawn(async move {
                let permit = concurrency.acquire().await;
                let resolved = source.resolve_page(gid, &gtoken, index).await?;
                let image = source
                    .fetch_image(&resolved.image_url, &resolved.referer)
                    .await?;
                Ok::<_, EhError>((index, resolved.ptoken, image, permit))
            });
        }
        if tasks.is_empty() {
            return Ok(());
        }
        let result = tokio::select! {
            result = tasks.join_next() => result.expect("page tasks are not empty"),
            _ = limit.changed() => continue,
        };
        let (index, ptoken, image, _permit) =
            result.map_err(|e| EhError::Db(format!("page task failed: {e}")))??;
        {
            let _files = files.lock().unwrap_or_else(|e| e.into_inner());
            if cancel.load(Ordering::Relaxed) {
                return Err(EhError::Cancelled);
            }
            den.write_page(index, &image.extension, &image.bytes)?;
            saved.insert(index);
            if let Some(ptoken) = ptoken {
                spider_info.ptoken_map.insert(index, ptoken);
            }
            while first_missing < pages && saved.contains(&first_missing) {
                first_missing += 1;
            }
            spider_info.start_page = first_missing;
            spider_info.pages = pages;
            // Page files remain the authoritative resume source.
            let _ = spider_info.write_to_dir(den.path());
        }
        on_progress(saved.len() as i32);
    }
}

#[cfg(test)]
#[path = "spider_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "parallel_tests.rs"]
mod parallel_tests;
