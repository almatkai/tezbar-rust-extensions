//! Keeps this extension's process running for work that outlives the screen that started it.
//! Tezbar stops an extension, with everything it started, shortly after its last screen closes.
use serde_json::json;
use std::{future::Future, sync::OnceLock, time::Duration};
use tezbar_extension_sdk::ExtensionContext;
use tokio::sync::Mutex;

/// The process-wide context. A command's own context ends with its screen.
static ROOT: OnceLock<ExtensionContext> = OnceLock::new();

pub fn set_root(ctx: &ExtensionContext) {
    let _ = ROOT.set(ctx.clone());
}

pub fn root() -> Result<&'static ExtensionContext, String> {
    ROOT.get().ok_or_else(|| "The extension is still starting".into())
}

pub struct Lease {
    key: &'static str,
    /// Whether a task is waiting for the work to end.
    watched: Mutex<bool>,
}

impl Lease {
    pub const fn new(key: &'static str) -> Self {
        Self { key, watched: Mutex::const_new(false) }
    }

    /// Runs `start` while holding the lease, then keeps the lease until `busy` is false.
    pub async fn during<T>(
        &'static self,
        start: impl Future<Output = Result<T, String>>,
        busy: fn() -> bool,
    ) -> Result<T, String> {
        let root = root()?;
        let mut watched = self.watched.lock().await;
        let reply = root
            .host("host.background.retain", json!({"key": self.key, "durable": false}))
            .await?;
        if reply["retained"] != true {
            return Err("Tezbar could not keep this running in the background".into());
        }
        let result = start.await;
        if !*watched {
            *watched = true;
            root.spawn(async move {
                loop {
                    let mut watched = self.watched.lock().await;
                    if !busy() {
                        let _ = root.host("host.background.release", json!({"key": self.key})).await;
                        *watched = false;
                        break;
                    }
                    drop(watched);
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            })?;
        }
        result
    }
}