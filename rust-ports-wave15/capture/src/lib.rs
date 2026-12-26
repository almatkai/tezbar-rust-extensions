mod otp_inbox;
mod google_contacts;
mod luma;
mod morgen_calendar;
mod keep_md;
mod memo_to_flomo;
mod napkin;
mod fleeting;
mod fibery_quick_capture;
mod cognimemo;

mod clock;
mod google;
mod secrets;
mod shared;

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
        "otp-inbox" => Port {
            id: "com.tezbar.native.otp-inbox",
            commands: &["otp-inbox"],
        },
        "google-contacts" => Port {
            id: "com.tezbar.native.google-contacts",
            commands: &["search-contacts", "quick-add-contact", "create-contact"],
        },
        "luma" => Port {
            id: "com.tezbar.native.luma",
            commands: &["discover-events", "search-events"],
        },
        "morgen-calendar" => Port {
            id: "com.tezbar.native.morgen-calendar",
            commands: &["create-event", "events", "create-task", "tasks"],
        },
        "keep-md" => Port {
            id: "com.tezbar.native.keep-md",
            commands: &["search-bookmarks", "save-bookmark"],
        },
        "memo-to-flomo" => Port {
            id: "com.tezbar.native.memo-to-flomo",
            commands: &["send-memo"],
        },
        "napkin" => Port {
            id: "com.tezbar.native.napkin",
            commands: &["generate-visual"],
        },
        "fleeting" => Port {
            id: "com.tezbar.native.fleeting",
            commands: &["start-meeting", "block-calendar", "quick-meeting"],
        },
        "fibery-quick-capture" => Port {
            id: "com.tezbar.native.fibery-quick-capture",
            commands: &["create-task"],
        },
        "cognimemo" => Port {
            id: "com.tezbar.native.cognimemo",
            commands: &["add-memory", "search-memories"],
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
        match self.0 {
            "google-contacts" => "0.1.1",
            _ => env!("CARGO_PKG_VERSION"),
        }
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
                "otp-inbox" => otp_inbox::handle(ctx, command, op, payload, state).await,
                "google-contacts" => google_contacts::handle(ctx, command, op, payload, state).await,
                "luma" => luma::handle(ctx, command, op, payload, state).await,
                "morgen-calendar" => morgen_calendar::handle(ctx, command, op, payload, state).await,
                "keep-md" => keep_md::handle(ctx, command, op, payload, state).await,
                "memo-to-flomo" => memo_to_flomo::handle(ctx, command, op, payload, state).await,
                "napkin" => napkin::handle(ctx, command, op, payload, state).await,
                "fleeting" => fleeting::handle(ctx, command, op, payload, state).await,
                "fibery-quick-capture" => fibery_quick_capture::handle(ctx, command, op, payload, state).await,
                "cognimemo" => cognimemo::handle(ctx, command, op, payload, state).await,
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
