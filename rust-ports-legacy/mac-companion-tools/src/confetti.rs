use crate::{effect, REFRESH, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tokio::sync::{oneshot, Mutex};

const MENU: &str = "confetti-menu";
const COMMAND: &str = "confetti-no-view";

struct Burst {
    sound: bool,
    completion: oneshot::Sender<bool>,
}

struct Confetti {
    published: Mutex<Option<bool>>,
    renderer: std::sync::mpsc::Sender<Burst>,
}

impl Confetti {
    async fn show(&self, sound: bool) -> Result<(), String> {
        #[cfg(feature = "protocol-fixtures")]
        {
            let _ = &self.renderer;
            return crate::record_effect(json!({"effect":"confetti","sound":sound}));
        }
        #[cfg(not(feature = "protocol-fixtures"))]
        {
            let (completion, result) = oneshot::channel();
            self.renderer
                .send(Burst { sound, completion })
                .map_err(|_| "Confetti renderer unavailable")?;
            match result.await {
                Ok(true) => Ok(()),
                _ => Err("Confetti needs an active macOS display".into()),
            }
        }
    }

    async fn start(&self, ctx: &ExtensionContext, sound: bool) -> CoreResult {
        let mut published = self.published.lock().await;
        if *published == Some(sound) {
            return Ok(json!(true));
        }
        effect(
            ctx,
            "host.background.retain",
            json!({"key":MENU,"durable":true,"data":{"sound":sound}}),
        )
        .await?;
        let result = effect(
            ctx,
            "host.tray.set",
            json!({
                "resourceId": MENU, "title": "🎉", "tooltip": "1-Click Confetti",
                "items": [
                    {"id":"fire","title":"Fire Confetti"},
                    {"id":"remove","title":"Remove from Menu Bar"}
                ]
            }),
        )
        .await;
        if result.is_err() {
            if let Some(previous) = *published {
                let _ = effect(
                    ctx,
                    "host.background.retain",
                    json!({"key":MENU,"durable":true,"data":{"sound":previous}}),
                )
                .await;
            } else {
                let _ = effect(ctx, "host.background.release", json!({"key":MENU})).await;
            }
            return result;
        }
        *published = Some(sound);
        Ok(json!(true))
    }
}

impl Extension for Confetti {
    fn id(&self) -> &'static str {
        "com.tezbar.native.1-click-confetti"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        &[MENU, COMMAND]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if operation == RUN || (operation == REFRESH && command == MENU) {
                if payload["preferences"].is_object() {
                    *state = payload["preferences"].clone();
                }
                let sound = state["confettiSound"].as_bool().unwrap_or(true);
                if command == MENU {
                    self.start(ctx, sound).await?;
                } else if command == COMMAND {
                    self.show(sound).await?;
                    return Ok(sdk::no_view(""));
                }
            }
            Ok(sdk::unchanged())
        })
    }

    fn background_activate<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if params["key"] != MENU {
                return Err("Unknown Confetti lease".into());
            }
            self.start(ctx, params["data"]["sound"].as_bool().unwrap_or(true))
                .await
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if params["resourceId"] != MENU {
                return Err("Unknown Confetti tray resource".into());
            }
            let mut published = self.published.lock().await;
            let sound = published.ok_or("Confetti tray is inactive")?;
            match params["actionId"].as_str() {
                Some("fire") => self.show(sound).await?,
                Some("remove") => {
                    effect(ctx, "host.background.release", json!({"key":MENU})).await?;
                    *published = None;
                    effect(ctx, "host.tray.remove", json!({"resourceId":MENU})).await?;
                }
                _ => return Err("Unknown Confetti tray action".into()),
            }
            Ok(json!(true))
        })
    }
}

pub fn serve() -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let (renderer, requests) = std::sync::mpsc::channel::<Burst>();
    let worker = Confetti {
        published: Mutex::new(None),
        renderer,
    };
    let protocol = std::thread::spawn(move || runtime.block_on(tezbar_visible_replies::serve(worker)));
    while let Ok(Burst { sound, completion }) = requests.recv() {
        if !completion.is_closed() {
            let _ = completion.send(render(sound));
        }
    }
    protocol
        .join()
        .map_err(|_| "Confetti protocol worker panicked".to_owned())?
}

#[cfg(all(target_os = "macos", not(feature = "protocol-fixtures")))]
fn render(sound: bool) -> bool {
    extern "C" {
        fn companion_confetti_burst(sound: bool) -> bool;
    }
    // Called only on the process main thread. The bridge owns the native window.
    unsafe { companion_confetti_burst(sound) }
}

#[cfg(any(not(target_os = "macos"), feature = "protocol-fixtures"))]
fn render(_sound: bool) -> bool {
    false
}
