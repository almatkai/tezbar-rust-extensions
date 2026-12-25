mod element;
mod instapaper;
mod kit;
mod proton_mail;
mod search_router;
mod smart_calendars_ai_create_events_using_ai;
mod spark;
mod switchhosts;

use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "spark" => Port {
            id: "com.tezbar.native.spark",
            commands: &[
                "show-inbox", "search-mail", "find-verification-code", "pick-verification-code", "show-folders", "show-agenda",
                "find-free-time", "search-contacts", "compose-email", "show-meetings",
            ],
        },
        "proton-mail" => Port { id: "com.tezbar.native.proton-mail", commands: &["list-emails", "compose-email"] },
        "search-router" => Port {
            id: "com.tezbar.native.search-router",
            commands: &["search", "browse-search-engines", "add-custom-search-engine"],
        },
        "element" => Port { id: "com.tezbar.native.element", commands: &["index", "calculateMolarMass"] },
        "smart-calendars-ai-create-events-using-ai" => Port {
            id: "com.tezbar.native.smart-calendars-ai-create-events-using-ai",
            // The app Smart Calendars exists only for the Mac.
            commands: if cfg!(target_os = "macos") {
                &["create-calendar-event-from-url", "create-calendar-event-from-text", "create-calendar-event-from-image"]
            } else {
                &[]
            },
        },
        "switchhosts" => Port { id: "com.tezbar.native.switchhosts", commands: &["switchhosts"] },
        "instapaper" => Port { id: "com.tezbar.native.instapaper", commands: &["save-clipboard"] },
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
                "spark" => spark::handle(ctx, command, op, payload, state).await,
                "proton-mail" => proton_mail::handle(ctx, command, op, payload, state).await,
                "search-router" => search_router::handle(ctx, command, op, payload, state).await,
                "element" => element::handle(ctx, command, op, payload, state).await,
                "smart-calendars-ai-create-events-using-ai" => {
                    smart_calendars_ai_create_events_using_ai::handle(ctx, command, op, payload, state).await
                }
                "switchhosts" => switchhosts::handle(ctx, command, op, payload, state).await,
                "instapaper" => instapaper::handle(ctx, command, op, payload, state).await,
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
