//! Shared download page budget, driven by the existing reader preload setting.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::Value;
use tauri::{Listener, Manager};
use tauri_plugin_store::StoreExt;
use tokio::sync::{watch, Notify};

pub const DEFAULT_PAGE_CONCURRENCY: usize = 3;
pub const MAX_PAGE_CONCURRENCY: usize = 10;

struct Budget {
    limit: usize,
    active: usize,
}

/// One budget for all gallery workers. Reductions let existing pages finish
/// while preventing new work until the number of active pages is below the limit.
pub struct PageConcurrency {
    budget: Mutex<Budget>,
    limit: watch::Sender<usize>,
    available: Notify,
}

pub struct PagePermit(Arc<PageConcurrency>);

impl Drop for PagePermit {
    fn drop(&mut self) {
        self.0
            .budget
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active -= 1;
        self.0.available.notify_one();
    }
}

impl PageConcurrency {
    pub fn new(limit: usize) -> Arc<Self> {
        let limit = limit.clamp(1, MAX_PAGE_CONCURRENCY);
        Arc::new(Self {
            budget: Mutex::new(Budget { limit, active: 0 }),
            limit: watch::channel(limit).0,
            available: Notify::new(),
        })
    }

    pub fn subscribe(&self) -> watch::Receiver<usize> {
        self.limit.subscribe()
    }

    pub fn set_limit(&self, limit: usize) {
        let limit = limit.clamp(1, MAX_PAGE_CONCURRENCY);
        self.budget.lock().unwrap_or_else(|e| e.into_inner()).limit = limit;
        self.limit.send_if_modified(|previous| {
            if *previous == limit {
                false
            } else {
                *previous = limit;
                true
            }
        });
        self.available.notify_waiters();
    }

    pub async fn acquire(self: &Arc<Self>) -> PagePermit {
        loop {
            // Register before checking the budget so releasing a page cannot
            // race with a waiter going to sleep.
            let notified = self.available.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut budget = self.budget.lock().unwrap_or_else(|e| e.into_inner());
                if budget.active < budget.limit {
                    budget.active += 1;
                    return PagePermit(self.clone());
                }
            }
            notified.await;
        }
    }

    /// Read the same plugin store used by the settings UI, including on startup.
    /// Events carry the new value: do not read the store inside the listener,
    /// since the plugin emits its event while holding the store lock.
    pub fn bind_reader_settings(
        self: &Arc<Self>,
        app: &tauri::AppHandle,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = app.store("settings.json")?;
        let path = app.path().app_data_dir()?.join("settings.json");
        let concurrency = self.clone();
        app.listen("store://change", move |event| {
            if let Ok(change) = serde_json::from_str::<SettingsChange>(event.payload()) {
                if change.path == path && change.key == "settings" {
                    concurrency.set_limit(preload_limit(change.value.as_ref()));
                }
            }
        });
        self.set_limit(preload_limit(store.get("settings").as_ref()));
        Ok(())
    }
}

#[derive(Deserialize)]
struct SettingsChange {
    path: PathBuf,
    key: String,
    value: Option<Value>,
}

fn preload_limit(settings: Option<&Value>) -> usize {
    settings
        .and_then(|settings| settings.get("readerPreloadCount"))
        .and_then(Value::as_f64)
        .map(|value| value.round().clamp(1.0, MAX_PAGE_CONCURRENCY as f64) as usize)
        .unwrap_or(DEFAULT_PAGE_CONCURRENCY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::task::Poll;

    #[test]
    fn reader_preload_handles_disabled_missing_and_invalid_settings() {
        assert_eq!(preload_limit(None), 3);
        for (value, expected) in [
            (serde_json::json!({}), 3),
            (serde_json::json!({"readerPreloadCount": 0}), 1),
            (serde_json::json!({"readerPreloadCount": 10}), 10),
            (serde_json::json!({"readerPreloadCount": 100}), 10),
            (serde_json::json!({"readerPreloadCount": -2}), 1),
            (serde_json::json!({"readerPreloadCount": 2.5}), 3),
            (serde_json::json!({"readerPreloadCount": "10"}), 3),
            (serde_json::json!({"readerPreloadCount": null}), 3),
        ] {
            assert_eq!(preload_limit(Some(&value)), expected);
        }
    }

    #[tokio::test]
    async fn budget_changes_wake_waiters_and_decreases_drain_existing_pages() {
        let budget = PageConcurrency::new(1);
        let first = budget.acquire().await;
        let second = budget.acquire();
        tokio::pin!(second);
        std::future::poll_fn(|cx| {
            assert!(second.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        budget.set_limit(2);
        let second = second.await;
        budget.set_limit(1);
        let third = budget.acquire();
        tokio::pin!(third);
        drop(first);
        std::future::poll_fn(|cx| {
            assert!(third.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        drop(second);
        let _third = third.await;
    }
}
