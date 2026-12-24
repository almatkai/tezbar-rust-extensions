mod kagi_news;
mod inoreader;
mod cyber_security_pulse;
mod music_news;
mod orbita;
mod techmeme;
mod signal_500;
mod tagesschau;
mod consoledev;
mod raycast_weekly_newsletter;
mod feed;
mod markup;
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
        "kagi-news" => Port {
            id: "com.tezbar.native.kagi-news",
            commands: &["kagi-news", "time-travel"],
        },
        "inoreader" => Port {
            id: "com.tezbar.native.inoreader",
            commands: &["my-feed", "saved-articles", "sources", "executive-summary"],
        },
        "cyber-security-pulse" => Port {
            id: "com.tezbar.native.cyber-security-pulse",
            commands: &["latest-news"],
        },
        "music-news" => Port {
            id: "com.tezbar.native.music-news",
            commands: &["index"],
        },
        "orbita" => Port {
            id: "com.tezbar.native.orbita",
            commands: &["orbita"],
        },
        "techmeme" => Port {
            id: "com.tezbar.native.techmeme",
            commands: &["techmeme", "river"],
        },
        "signal-500" => Port {
            id: "com.tezbar.native.signal-500",
            commands: &["search-signal-500"],
        },
        "tagesschau" => Port {
            id: "com.tezbar.native.tagesschau",
            commands: &["show-latest-news"],
        },
        "consoledev" => Port {
            id: "com.tezbar.native.consoledev",
            commands: &["tools_list", "betas_list", "interviews_list"],
        },
        "raycast-weekly-newsletter" => Port {
            id: "com.tezbar.native.raycast-weekly-newsletter",
            commands: &["browse-posts", "subscribe", "submit-content"],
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
                "kagi-news" => kagi_news::handle(ctx, command, op, payload, state).await,
                "inoreader" => inoreader::handle(ctx, command, op, payload, state).await,
                "cyber-security-pulse" => cyber_security_pulse::handle(ctx, command, op, payload, state).await,
                "music-news" => music_news::handle(ctx, command, op, payload, state).await,
                "orbita" => orbita::handle(ctx, command, op, payload, state).await,
                "techmeme" => techmeme::handle(ctx, command, op, payload, state).await,
                "signal-500" => signal_500::handle(ctx, command, op, payload, state).await,
                "tagesschau" => tagesschau::handle(ctx, command, op, payload, state).await,
                "consoledev" => consoledev::handle(ctx, command, op, payload, state).await,
                "raycast-weekly-newsletter" => raycast_weekly_newsletter::handle(ctx, command, op, payload, state).await,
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
