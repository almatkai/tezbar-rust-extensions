use crate::{desktop, effect, hide, text, RUN};
use serde_json::{json, Value};
use std::{fs, path::Path};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tokio::sync::Mutex;

const MENU: &str = "menubar-keyboard-brightness";
const TOGGLE: &str = "toggle-keyboard-brightness";
const INCREASE: &str = "increase-keyboard-brightness";
const DECREASE: &str = "decrease-keyboard-brightness";
const SET: &str = "set-keyboard-brightness";
const COMMANDS: &[&str] = &[TOGGLE, INCREASE, DECREASE, MENU, SET];

#[derive(Default)]
struct Menu {
    shown: bool,
    percent: Option<u8>,
}

#[derive(Default)]
pub struct KeyboardBrightness {
    // Serialize tray callbacks with no-view commands, including read/modify/write.
    menu: Mutex<Menu>,
}

pub fn worker() -> KeyboardBrightness {
    KeyboardBrightness::default()
}

fn percentage(input: &Value) -> Result<u8, String> {
    let value = input
        .as_str()
        .and_then(|value| value.trim().parse::<u8>().ok())
        .filter(|value| *value <= 100);
    value.ok_or_else(|| "Enter a whole keyboard brightness percentage from 0 to 100".into())
}

fn remember(dir: &Path, percent: u8) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|_| "Cannot store the keyboard brightness level")?;
    let pending = dir.join("last-nonzero.pending");
    fs::write(&pending, percent.to_string())
        .and_then(|()| fs::rename(&pending, dir.join("last-nonzero")))
        .map_err(|_| "Cannot store the keyboard brightness level".into())
}

fn remembered(dir: &Path) -> u8 {
    fs::read_to_string(dir.join("last-nonzero"))
        .ok()
        .and_then(|value| value.trim().parse::<u8>().ok())
        .filter(|value| (1..=100).contains(value))
        .unwrap_or(100)
}

async fn adjust(ctx: &ExtensionContext, command: &str, target: Option<u8>) -> Result<u8, String> {
    if let Some(target) = target {
        if target == 0 {
            let before = desktop::keyboard(None).await?;
            if before == 0 {
                return Ok(0);
            }
            remember(&ctx.paths.data_dir, before)?;
        }
        return desktop::keyboard(Some(target)).await;
    }
    let before = desktop::keyboard(None).await?;
    let after = match command {
        INCREASE => before.saturating_add(10).min(100),
        DECREASE => before.saturating_sub(10),
        TOGGLE if before == 0 => remembered(&ctx.paths.data_dir),
        TOGGLE => {
            remember(&ctx.paths.data_dir, before)?;
            0
        }
        _ => return Err("Unknown keyboard brightness command".into()),
    };
    if after == before {
        return Ok(before);
    }
    desktop::keyboard(Some(after)).await
}

async fn tray(ctx: &ExtensionContext, percent: Option<u8>) -> CoreResult {
    let level = percent.map_or_else(
        || "Keyboard Brightness".to_owned(),
        |p| format!("Keyboard Brightness: {p}%"),
    );
    let read = percent.map_or_else(
        || "Read Current Brightness".to_owned(),
        |p| format!("Refresh Current Brightness ({p}%)"),
    );
    effect(
        ctx,
        "host.tray.set",
        json!({
            "resourceId":MENU,"title":"☀","tooltip":level,
            "items":[
            {"id":"read","title":read},
                {"id":INCREASE,"title":"Increase Brightness"},
                {"id":DECREASE,"title":"Decrease Brightness"},
                {"id":TOGGLE,"title":"Toggle Brightness"},
                {"id":"remove","title":"Remove from Menu Bar"}
            ]
        }),
    )
    .await
}

async fn publish(ctx: &ExtensionContext, menu: &mut Menu, percent: u8) -> Result<(), String> {
    let result = tray(ctx, Some(percent)).await;
    if result.is_ok() {
        menu.percent = Some(percent);
    }
    result.map(|_| ())
}

impl Extension for KeyboardBrightness {
    fn id(&self) -> &'static str {
        "com.tezbar.native.keyboard-brightness"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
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
            if operation != RUN {
                return Ok(sdk::unchanged());
            }
            if !COMMANDS.contains(&command) {
                return Err("Unknown keyboard brightness command".into());
            }
            let target = (command == SET)
                .then(|| percentage(&payload["argumentValues"]["percentage"]))
                .transpose()?;
            let mut menu = self.menu.lock().await;
            hide(ctx).await?;
            if command == MENU {
                let percent = desktop::keyboard(None).await?;
                if !menu.shown {
                    effect(
                        ctx,
                        "host.background.retain",
                        json!({"key":MENU,"durable":true,"data":{}}),
                    )
                    .await?;
                }
                if let Err(error) = publish(ctx, &mut menu, percent).await {
                    if !menu.shown {
                        let _ = effect(ctx, "host.background.release", json!({"key":MENU})).await;
                    }
                    return Err(error);
                }
                menu.shown = true;
                return Ok(sdk::unchanged());
            }
            let percent = adjust(ctx, command, target).await?;
            if menu.shown {
                let _ = publish(ctx, &mut menu, percent).await;
            }
            Ok(sdk::no_view(&format!("Keyboard brightness: {percent}%")))
        })
    }

    fn background_activate<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if params["key"] != MENU {
                return Err("Unknown keyboard brightness lease".into());
            }
            let mut menu = self.menu.lock().await;
            tray(ctx, menu.percent).await?;
            menu.shown = true;
            Ok(json!(true))
        })
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if params["resourceId"] != MENU {
                return Err("Unknown keyboard brightness menu".into());
            }
            let mut menu = self.menu.lock().await;
            if !menu.shown {
                return Err("Keyboard brightness menu is inactive".into());
            }
            match text(params, "actionId") {
                "remove" => {
                    effect(ctx, "host.tray.remove", json!({"resourceId":MENU})).await?;
                    if let Err(error) =
                        effect(ctx, "host.background.release", json!({"key":MENU})).await
                    {
                        let _ = tray(ctx, menu.percent).await;
                        return Err(error);
                    }
                    *menu = Menu::default();
                }
                "read" => publish(ctx, &mut menu, desktop::keyboard(None).await?).await?,
                command @ (INCREASE | DECREASE | TOGGLE) => {
                    publish(ctx, &mut menu, adjust(ctx, command, None).await?).await?;
                }
                _ => return Err("Unknown keyboard brightness menu action".into()),
            }
            Ok(json!(true))
        })
    }
}
