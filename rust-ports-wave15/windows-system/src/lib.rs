//! Ten small tools for the computer itself. Six of them exist only on Windows.
#[cfg(all(windows, not(feature = "fixture-network")))]
mod detached;
#[cfg(feature = "fixture-network")]
mod fixture;
mod flameshot;
mod kit;
mod launch;
mod lemniscate_system_monitor;
mod printer_status;
mod tuneblade;
#[cfg(windows)]
mod win;

#[cfg(windows)]
mod blackr;
#[cfg(windows)]
mod hdr_toggle;
#[cfg(windows)]
mod media_switcher;
#[cfg(windows)]
mod sharex;
#[cfg(windows)]
mod system_status;
#[cfg(windows)]
mod thumbnail;
#[cfg(windows)]
mod virtual_desktop_manager;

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
        "hdr-toggle" => Port {
            id: "com.tezbar.native.hdr-toggle",
            commands: if cfg!(windows) { &["toggle-hdr", "toggle-hdr-1", "toggle-hdr-2", "toggle-hdr-3", "toggle-hdr-4"] } else { &[] },
        },
        "blackr" => Port {
            id: "com.tezbar.native.blackr",
            commands: if cfg!(windows) { &["blackr"] } else { &[] },
        },
        "system-status" => Port {
            id: "com.tezbar.native.system-status",
            commands: if cfg!(windows) { &["system-status"] } else { &[] },
        },
        "lemniscate-system-monitor" => Port {
            id: "com.tezbar.native.lemniscate-system-monitor",
            commands: &["show-information"],
        },
        "printer-status" => Port {
            id: "com.tezbar.native.printer-status",
            commands: &["xerox"],
        },
        "media-switcher" => Port {
            id: "com.tezbar.native.media-switcher",
            commands: if cfg!(windows) { &["switch-media"] } else { &[] },
        },
        "flameshot" => Port {
            id: "com.tezbar.native.flameshot",
            commands: &["capture-screen", "capture-selection", "capture-all-screens"],
        },
        "sharex" => Port {
            id: "com.tezbar.native.sharex",
            commands: if cfg!(windows) { &["browse-library", "capture-screenshot", "capture-video", "capture-gif", "capture-screenshot-delayed", "ocr", "color-picker", "image-effects", "image-splitter", "qr-code", "clipboard-upload"] } else { &[] },
        },
        "tuneblade" => Port {
            id: "com.tezbar.native.tuneblade",
            commands: &["control-device"],
        },
        "virtual-desktop-manager" => Port {
            id: "com.tezbar.native.virtual-desktop-manager",
            commands: if cfg!(windows) { &["view-shortcuts", "edit-keybindings", "run-keybindings-daemon", "stop-keybindings-daemon", "go-to-desktop-1", "go-to-desktop-2", "go-to-desktop-3", "go-to-desktop-4", "go-to-desktop-5", "go-to-next-desktop", "go-to-previous-desktop", "move-to-desktop-1", "move-to-desktop-2", "move-to-desktop-3", "move-to-desktop-4", "move-to-desktop-5", "move-window-stay-1", "move-window-stay-2", "move-window-stay-3", "move-window-next-desktop", "move-window-previous-desktop", "create-desktop", "create-desktop-stay", "remove-desktop", "ensure-desktops", "pin-window", "explicit-pin-window", "explicit-unpin-window", "check-window-pinned", "pin-app", "explicit-pin-app", "explicit-unpin-app", "check-app-pinned", "get-current-desktop", "get-desktop-count"] } else { &[] },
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
                #[cfg(windows)]
                "hdr-toggle" => hdr_toggle::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "blackr" => blackr::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "system-status" => system_status::handle(ctx, command, op, payload, state).await,
                "lemniscate-system-monitor" => lemniscate_system_monitor::handle(ctx, command, op, payload, state).await,
                "printer-status" => printer_status::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "media-switcher" => media_switcher::handle(ctx, command, op, payload, state).await,
                "flameshot" => flameshot::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "sharex" => sharex::handle(ctx, command, op, payload, state).await,
                "tuneblade" => tuneblade::handle(ctx, command, op, payload, state).await,
                #[cfg(windows)]
                "virtual-desktop-manager" => virtual_desktop_manager::handle(ctx, command, op, payload, state).await,
                _ => Err("Unknown extension".into()),
            };
            reply::settle(before, state, result)
        })
    }
}

/// Two extensions start their own program again, to keep a window or shortcuts alive after the
/// command has closed. Such a copy never talks to Tezbar.
#[cfg(all(windows, not(feature = "fixture-network")))]
fn helper(slug: &str) -> Option<Result<(), String>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match (slug, arguments.as_slice()) {
        ("blackr", [flag, seconds]) if flag == blackr::OVERLAY => Some(blackr::overlay(seconds)),
        ("virtual-desktop-manager", [flag, bindings]) if flag == virtual_desktop_manager::DAEMON => {
            Some(virtual_desktop_manager::daemon(bindings))
        }
        _ => None,
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    #[cfg(all(windows, not(feature = "fixture-network")))]
    if let Some(done) = helper(slug) {
        return done;
    }
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter(slug, port)).await
}
