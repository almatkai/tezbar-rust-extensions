mod brightness_control;
mod wifi_password_reveal;
mod single_disk_eject;
#[cfg(windows)]
mod ports;
#[cfg(windows)]
mod powertoys_tool_runner;

/// Windows test builds only. They hold no code that can touch the real system.
#[cfg(all(windows, feature = "fixture-network"))]
mod fixture;
#[cfg(any(target_os = "macos", test))]
mod mac;
mod shared;
#[cfg(all(windows, not(feature = "fixture-network")))]
mod win;

use serde_json::Value;
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "brightness-control" => Port {
            id: "com.tezbar.native.brightness-control",
            commands: &["up", "down", "set-brightness", "max-brightness", "min-brightness"],
        },
        "wifi-password-reveal" => Port {
            id: "com.tezbar.native.wifi-password-reveal",
            commands: &["index"],
        },
        "single-disk-eject" => Port {
            id: "com.tezbar.native.single-disk-eject",
            commands: &["index"],
        },
        "ports" => Port {
            id: "com.tezbar.native.ports",
            commands: if cfg!(windows) { &["index", "kill-port"] } else { &[] },
        },
        "powertoys-tool-runner" => Port {
            id: "com.tezbar.native.powertoys-tool-runner",
            commands: if cfg!(windows) { &["color-picker", "measure-tool", "shortcut-guide", "always-on-top", "extract-text", "fancy-zones", "hosts-editor", "registry-preview", "workspaces", "crop-and-lock-reparent", "crop-and-lock-thumbnail", "environment-variables", "awake", "light-switch", "keyboard-manager"] } else { &[] },
        },
        _ => return None,
    })
}

struct Adapter(&'static str, Port);

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        self.1.id
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        self.1.commands
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        op: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let before = reply::before(op, state);
            let result = match self.0 {
                "brightness-control" => brightness_control::handle(ctx, command, op, payload, state).await,
                "wifi-password-reveal" => wifi_password_reveal::handle(ctx, command, op, payload, state).await,
                "single-disk-eject" => single_disk_eject::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "ports" => ports::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "powertoys-tool-runner" => powertoys_tool_runner::handle(ctx, command, op, payload, state).await,
                _ => Err("Unknown extension".into()),
            };
            reply::settle(before, state, result)
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter(slug, port)).await
}
