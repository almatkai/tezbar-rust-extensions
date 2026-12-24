mod calendly;
mod harvest;
mod parcel;
mod reclaim_ai;
mod shared;
mod tray;
mod typefully;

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
        "calendly" => Port {
            id: "com.tezbar.native.calendly",
            commands: &["calendly", "upcoming-meetings", "event-types", "book-meeting"],
        },
        "harvest" => Port {
            id: "com.tezbar.native.harvest",
            commands: &["new", "listTimeEntries", "listFavorites", "stopTimer", "toggleTimer", "menu-bar"],
        },
        "reclaim-ai" => Port {
            id: "com.tezbar.native.reclaim-ai",
            commands: &["notifications", "quick-task", "my-calendar", "task-form", "scheduling-links", "list-tasks"],
        },
        "typefully" => Port {
            id: "com.tezbar.native.typefully",
            commands: &["create-draft", "drafts", "view-scheduled", "view-posted", "social-sets"],
        },
        "parcel" => Port {
            id: "com.tezbar.native.parcel",
            commands: &["my-deliveries", "add-delivery"],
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

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            tray::start(ctx, self.0)?;
            Ok(serde_json::json!({"ready": true}))
        })
    }

    fn background_activate<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(tray::restored(ctx, self.0, params))
    }

    fn background_event<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(tray::clicked(ctx, self.0, params))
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
            if tray::is_menu(self.0, command) {
                return tray::handle(ctx, self.0, op, payload).await;
            }
            if op == shared::RUN {
                tray::learn_account(self.0, &payload["preferences"]);
            }
            let before = reply::before(op, state);
            let result = match self.0 {
                "calendly" => calendly::handle(ctx, command, op, payload, state).await,
                "harvest" => harvest::handle(ctx, command, op, payload, state).await,
                "reclaim-ai" => reclaim_ai::handle(ctx, command, op, payload, state).await,
                "typefully" => typefully::handle(ctx, command, op, payload, state).await,
                "parcel" => parcel::handle(ctx, command, op, payload, state).await,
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
