#[cfg_attr(feature = "fixture", path = "microphone/fixture.rs")]
#[cfg_attr(
    all(not(feature = "fixture"), target_os = "macos"),
    path = "microphone/macos.rs"
)]
#[cfg_attr(all(not(feature = "fixture"), windows), path = "microphone/windows.rs")]
mod platform;

use crate::{acknowledged, before_effect, confirm, feedback, REFRESH, RUN};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tokio::sync::{Mutex, Notify};

const MENU: &str = "mute-menu-bar";
const STORE: &str = "audio-input";

#[derive(PartialEq)]
struct Input {
    device: String,
    level: u8,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(default)]
struct MenuPreferences {
    hide_unmuted: bool,
    red_when_muted: bool,
}

#[derive(Default)]
struct Runtime {
    audio: platform::Audio,
    menu: Option<MenuPreferences>,
    restore_pending: bool,
}

#[derive(Default)]
pub struct Microphone {
    runtime: Arc<Mutex<Runtime>>,
    refresh: Arc<Notify>,
}

impl Extension for Microphone {
    fn id(&self) -> &'static str {
        "com.tezbar.native.mute-microphone"
    }
    fn version(&self) -> &'static str {
        crate::VERSION
    }

    fn commands(&self) -> &'static [&'static str] {
        if cfg!(target_os = "macos") {
            &[MENU, "toggle-mute", "set-level"]
        } else {
            &["toggle-mute", "set-level"]
        }
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if cfg!(target_os = "macos") {
                let runtime = self.runtime.clone();
                let background = ctx.clone();
                let refresh = self.refresh.clone();
                ctx.spawn(async move {
                    let mut delay = Duration::from_secs(300);
                    loop {
                        tokio::select! {
                            _ = refresh.notified() => {},
                            _ = tokio::time::sleep(delay) => {},
                        }
                        let mut rt = runtime.lock().await;
                        let outcome = tokio::time::timeout(
                            Duration::from_secs(10),
                            rt.refresh_menu(&background),
                        )
                        .await;
                        delay = match outcome {
                            Ok(Ok(())) => Duration::from_secs(300),
                            _ => Duration::from_secs(5),
                        };
                    }
                })?;
            }
            Ok(json!({"ready":true}))
        })
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        _state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if operation != RUN && !(command == MENU && operation == REFRESH) {
                return Ok(sdk::unchanged());
            }
            let mut runtime = self.runtime.lock().await;
            if command == MENU {
                let prefs = &payload["preferences"];
                let menu = if operation == REFRESH && prefs.is_null() {
                    runtime.menu.unwrap_or_default()
                } else {
                    MenuPreferences {
                        hide_unmuted: prefs["hideIconWhenUnmuted"] == true,
                        red_when_muted: prefs["tint"].as_str().unwrap_or("true") == "true",
                    }
                };
                return runtime.activate(ctx, menu).await;
            }
            let level = if command == "set-level" {
                match requested_level(payload) {
                    Ok(level) => Some(level),
                    Err(error) => return Ok(feedback("failure", &error, None)),
                }
            } else {
                None
            };
            Ok(runtime.change(ctx, level).await)
        })
    }

    fn background_activate<'a>(
        &'a self,
        _ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if !cfg!(target_os = "macos") || params["key"] != MENU {
                return Err("Unknown microphone background key".into());
            }
            let preferences =
                serde_json::from_value(params["data"].clone()).map_err(|e| e.to_string())?;
            {
                let mut runtime = self.runtime.lock().await;
                runtime.menu = Some(preferences);
                runtime.restore_pending = true;
            }
            self.refresh.notify_one();
            Ok(json!(true))
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let mut runtime = self.runtime.lock().await;
            if params["resourceId"] != MENU || runtime.menu.is_none() {
                return Err("Unknown microphone menu resource".into());
            }
            match params["actionId"].as_str() {
                Some(action @ ("mute" | "unmute")) => {
                    let current = runtime.audio.read()?;
                    if (current.level == 0) != (action == "unmute") {
                        runtime.sync(ctx).await?;
                        return Ok(feedback(
                            "failure",
                            "The microphone level changed. Try again.",
                            None,
                        ));
                    }
                    Ok(runtime.change(ctx, None).await)
                }
                Some("default-level" | "settings") => {
                    ctx.host("host.settings.open", json!({"section":"extensions"}))
                        .await?;
                    Ok(sdk::unchanged())
                }
                _ => Err("Unknown microphone menu action".into()),
            }
        })
    }
}

impl Runtime {
    async fn change(&mut self, ctx: &ExtensionContext, requested: Option<u8>) -> Value {
        match self.apply(ctx, requested).await {
            Ok(None) => sdk::no_view("Cancelled"),
            Ok(Some(level)) => {
                let title = match (requested, level) {
                    (Some(_), _) => format!("Audio input set to {level}"),
                    (None, 0) => "Audio input muted".into(),
                    (None, _) => "Audio input unmuted".into(),
                };
                let detail = self
                    .sync(ctx)
                    .await
                    .err()
                    .map(|error| format!("Menu update failed: {error}"));
                feedback("success", &title, detail)
            }
            Err(error) => feedback("failure", "Failed to change the input level", Some(error)),
        }
    }

    async fn apply(
        &mut self,
        ctx: &ExtensionContext,
        requested: Option<u8>,
    ) -> Result<Option<u8>, String> {
        let current = self.audio.read()?;
        let saved = sdk::read_store(ctx, STORE).await?;
        let previous = saved["previous"]
            .as_u64()
            .filter(|n| (1..=100).contains(n))
            .unwrap_or(50) as u8;
        let next = requested.unwrap_or(if current.level == 0 { previous } else { 0 });
        if next == current.level {
            return Ok(Some(next));
        }
        let message = match (requested, next) {
            (None, 0) => "Mute the default microphone?".to_owned(),
            (None, _) => format!("Unmute the default microphone at {next}%?"),
            (Some(_), _) => format!("Set the default microphone level to {next}%?"),
        };
        if !confirm(ctx, &message, "Apply").await? {
            return Ok(None);
        }
        before_effect(ctx).await?;
        self.audio.set(&current, next)?;
        // Hardware acknowledgment precedes writing the restore level.
        let restore = if next == 0 { current.level } else { next };
        let update = sdk::update_store(ctx, STORE, move |data| {
            data["previous"] = json!(restore);
            Ok(())
        })
        .await;
        if let Err(error) = update {
            return Err(format!(
                "Input changed to {next}%, but the restore level could not be saved: {error}"
            ));
        }
        Ok(Some(next))
    }

    async fn activate(&mut self, ctx: &ExtensionContext, menu: MenuPreferences) -> CoreResult {
        let level = self.audio.read()?.level;
        set_menu(ctx, menu, level).await?;
        let lease = ctx
            .host(
                "host.background.retain",
                json!({"key":MENU,"durable":true,"data":menu}),
            )
            .await;
        match lease {
            Ok(reply) if reply["retained"] == true && reply["key"] == MENU => {
                self.menu = Some(menu);
                self.restore_pending = false;
                Ok(sdk::unchanged())
            }
            _ => {
                let _ = ctx
                    .host("host.tray.remove", json!({"resourceId":MENU}))
                    .await;
                Err("Tezbar could not retain the microphone menu".into())
            }
        }
    }

    async fn refresh_menu(&mut self, ctx: &ExtensionContext) -> Result<(), String> {
        if let Some(menu) = self.menu.filter(|_| self.restore_pending) {
            let reply = ctx
                .host(
                    "host.background.retain",
                    json!({"key":MENU,"durable":true,"data":menu}),
                )
                .await?;
            if reply["retained"] != true || reply["key"] != MENU {
                return Err("Tezbar could not restore the microphone menu lease".into());
            }
            self.restore_pending = false;
        }
        self.sync(ctx).await
    }

    async fn sync(&self, ctx: &ExtensionContext) -> Result<(), String> {
        if let Some(menu) = self.menu {
            set_menu(ctx, menu, self.audio.read()?.level).await?;
        }
        Ok(())
    }
}

async fn set_menu(ctx: &ExtensionContext, menu: MenuPreferences, level: u8) -> Result<(), String> {
    let reply = if level > 0 && menu.hide_unmuted {
        ctx.host("host.tray.remove", json!({"resourceId":MENU}))
            .await?
    } else {
        let (action, title, icon) = match (level == 0, menu.red_when_muted) {
            (true, true) => ("unmute", "Unmute", "microphone-muted-red.png"),
            (true, false) => ("unmute", "Unmute", "microphone-muted.png"),
            (false, _) => ("mute", "Mute", "microphone.png"),
        };
        ctx.host("host.tray.set", json!({
            "resourceId":MENU,"tooltip":"Audio input volume",
            "icon":format!("resources/{icon}"),
            "items":[{"id":action,"title":title},{"id":"default-level","title":"Configure default level"},
                     {"id":"settings","title":"Settings"}]
        })).await?
    };
    if acknowledged(&reply) {
        Ok(())
    } else {
        Err("Tezbar did not update the microphone menu".into())
    }
}

fn requested_level(payload: &Value) -> Result<u8, String> {
    fn parse(value: &Value) -> Option<u8> {
        let level = value
            .as_f64()
            .or_else(|| value.as_str()?.trim().parse().ok())?;
        (0.0..=100.0).contains(&level).then(|| level.round() as u8)
    }
    let argument = &payload["argumentValues"]["level"];
    if !argument.is_null() && argument.as_str().is_none_or(|s| !s.trim().is_empty()) {
        return parse(argument).ok_or_else(|| "Level must be a number between 0 and 100".into());
    }
    let preference = &payload["preferences"]["default-level"];
    if preference.is_null() {
        return Ok(100);
    }
    parse(preference).ok_or_else(|| "Default level must be a number between 0 and 100".into())
}
