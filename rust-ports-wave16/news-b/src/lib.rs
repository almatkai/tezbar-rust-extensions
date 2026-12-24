mod new_york_times;
mod latest_news;
mod macrumors;
mod techcrunch;
mod the_verge;
mod dev_to;
mod v2ex;
mod v2ex_viewer;
mod lobsters;
mod feedbin;
mod feedly;
mod y_combinator;
mod cricketcast;
mod feed;
mod markup;
mod secrets;
mod shared;
mod tray;

use serde_json::{json, Value};
use tezbar_port_kit::reply;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "new-york-times" => Port {
            id: "com.tezbar.native.new-york-times",
            commands: &["nyt-popular-posts", "nyt-search-posts", "nyt-top-posts"],
        },
        "latest-news" => Port {
            id: "com.tezbar.native.latest-news",
            commands: &["index"],
        },
        "macrumors" => Port {
            id: "com.tezbar.native.macrumors",
            commands: &["macrumors"],
        },
        "techcrunch" => Port {
            id: "com.tezbar.native.techcrunch",
            commands: &["index"],
        },
        "the-verge" => Port {
            id: "com.tezbar.native.the-verge",
            commands: &["the-verge"],
        },
        "dev-to" => Port {
            id: "com.tezbar.native.dev-to",
            commands: &["search-article", "create-article", "search-reading-list"],
        },
        "v2ex" => Port {
            id: "com.tezbar.native.v2ex",
            commands: &["hot"],
        },
        "v2ex-viewer" => Port {
            id: "com.tezbar.native.v2ex-viewer",
            commands: &["viewNodeTopics", "viewLatestTopics", "viewHotTopics", "viewNotifications", "viewToken"],
        },
        "lobsters" => Port {
            id: "com.tezbar.native.lobsters",
            commands: &["index"],
        },
        "feedbin" => Port {
            id: "com.tezbar.native.feedbin",
            commands: &["all-feeds", "unread-menu-bar", "starred-entries", "subscriptions", "add-subscription", "read-later"],
        },
        "feedly" => Port {
            id: "com.tezbar.native.feedly",
            commands: &["feedly"],
        },
        "y-combinator" => Port {
            id: "com.tezbar.native.y-combinator",
            commands: &["search-companies", "demo-day-countdown"],
        },
        "cricketcast" => Port {
            id: "com.tezbar.native.cricketcast",
            commands: &["index", "news", "scores-menu-bar"],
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
                "feedbin" => tray::start::<feedbin::Unread>(ctx)?,
                "y-combinator" => tray::start::<y_combinator::Countdown>(ctx)?,
                "cricketcast" => tray::start::<cricketcast::Scores>(ctx)?,
                _ => {}
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "feedbin" => tray::activate::<feedbin::Unread>(ctx, params).await,
                "y-combinator" => tray::activate::<y_combinator::Countdown>(ctx, params).await,
                "cricketcast" => tray::activate::<cricketcast::Scores>(ctx, params).await,
                _ => Err("This extension has no background work".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "feedbin" => tray::event::<feedbin::Unread>(ctx, params).await,
                "y-combinator" => tray::event::<y_combinator::Countdown>(ctx, params).await,
                "cricketcast" => tray::event::<cricketcast::Scores>(ctx, params).await,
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
                "new-york-times" => new_york_times::handle(ctx, command, op, payload, state).await,
                "latest-news" => latest_news::handle(ctx, command, op, payload, state).await,
                "macrumors" => macrumors::handle(ctx, command, op, payload, state).await,
                "techcrunch" => techcrunch::handle(ctx, command, op, payload, state).await,
                "the-verge" => the_verge::handle(ctx, command, op, payload, state).await,
                "dev-to" => dev_to::handle(ctx, command, op, payload, state).await,
                "v2ex" => v2ex::handle(ctx, command, op, payload, state).await,
                "v2ex-viewer" => v2ex_viewer::handle(ctx, command, op, payload, state).await,
                "lobsters" => lobsters::handle(ctx, command, op, payload, state).await,
                "feedbin" => feedbin::handle(ctx, command, op, payload, state).await,
                "feedly" => feedly::handle(ctx, command, op, payload, state).await,
                "y-combinator" => y_combinator::handle(ctx, command, op, payload, state).await,
                "cricketcast" => cricketcast::handle(ctx, command, op, payload, state).await,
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
