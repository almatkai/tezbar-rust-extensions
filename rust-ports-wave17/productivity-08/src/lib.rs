mod delivery_tracker;
mod ship24_client;
mod time_logs;
mod comodoro;
mod youtube_subscriber_count;
mod hipster_ipsum;
mod kit;
mod secrets;
mod store;
mod tray;
mod when;

use comodoro::Status;
use delivery_tracker::Overview;
use serde_json::{json, Value};
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use time_logs::Running;
use youtube_subscriber_count::Subscribers;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "delivery-tracker" => Port {
            id: "com.tezbar.native.delivery-tracker",
            commands: &["track-deliveries", "track-new-delivery", "menu-bar", "view-archived"],
        },
        "ship24-client" => Port {
            id: "com.tezbar.native.ship24-client",
            commands: &["my-packages"],
        },
        "time-logs" => Port {
            id: "com.tezbar.native.time-logs",
            commands: &["startTimer", "stopTimer", "viewLogs", "viewProjects", "exportLogs", "menuBarTimer"],
        },
        "comodoro" => Port {
            id: "com.tezbar.native.comodoro",
            commands: &["get", "start", "stop"],
        },
        "youtube-subscriber-count" => Port {
            id: "com.tezbar.native.youtube-subscriber-count",
            commands: &["index"],
        },
        "hipster-ipsum" => Port {
            id: "com.tezbar.native.hipster-ipsum",
            commands: &["paragraphs", "sentences"],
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
            match self.0 {
                "delivery-tracker" => tray::start::<Overview>(ctx)?,
                "time-logs" => tray::start::<Running>(ctx)?,
                "comodoro" => tray::start::<Status>(ctx)?,
                "youtube-subscriber-count" => tray::start::<Subscribers>(ctx)?,
                _ => {}
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "delivery-tracker" => tray::activate::<Overview>(ctx, params).await,
                "time-logs" => tray::activate::<Running>(ctx, params).await,
                "comodoro" => tray::activate::<Status>(ctx, params).await,
                "youtube-subscriber-count" => tray::activate::<Subscribers>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "delivery-tracker" => tray::event::<Overview>(ctx, params).await,
                "time-logs" => tray::event::<Running>(ctx, params).await,
                "comodoro" => tray::event::<Status>(ctx, params).await,
                "youtube-subscriber-count" => tray::event::<Subscribers>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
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
                "delivery-tracker" => delivery_tracker::handle(ctx, command, op, payload, state).await,
                "ship24-client" => ship24_client::handle(ctx, command, op, payload, state).await,
                "time-logs" => time_logs::handle(ctx, command, op, payload, state).await,
                "comodoro" => comodoro::handle(ctx, command, op, payload, state).await,
                "youtube-subscriber-count" => youtube_subscriber_count::handle(ctx, command, op, payload, state).await,
                "hipster-ipsum" => hipster_ipsum::handle(ctx, command, op, payload, state).await,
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
