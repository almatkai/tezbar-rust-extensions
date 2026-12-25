mod microsoft_teams;
mod microsoft_teams_calling;
mod microsoft_azure;
mod terminaldotshop;
mod slack_status;
mod transmission;
mod cursor;
mod jira_search;
mod twitter_video_downloader;
mod twitter_trendscast;
mod clear_clipboard;
mod dashlane;
mod typographer;
mod kit;
mod oauth;
mod secrets;
mod tokens;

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
        "microsoft-teams" => Port {
            id: "com.tezbar.native.microsoft-teams",
            commands: &["findChat", "findUser", "setPresence", "setStatus"],
        },
        "microsoft-teams-calling" => Port {
            id: "com.tezbar.native.microsoft-teams-calling",
            commands: &["controlMeeting", "toggleMute", "toggleVideo", "leaveCall"],
        },
        "microsoft-azure" => Port {
            id: "com.tezbar.native.microsoft-azure",
            commands: &["console"],
        },
        "terminaldotshop" => Port {
            id: "com.tezbar.native.terminaldotshop",
            commands: &["terminaldotshop"],
        },
        "slack-status" => Port {
            id: "com.tezbar.native.slack-status",
            commands: &["setStatus"],
        },
        "transmission" => Port {
            id: "com.tezbar.native.transmission",
            commands: &["listTorrents", "addNewTorrent", "openTransmissionWebInterface"],
        },
        "cursor" => Port {
            id: "com.tezbar.native.cursor",
            commands: &["index"],
        },
        "jira-search" => Port {
            id: "com.tezbar.native.jira-search",
            commands: &["issue", "board", "filter", "project", "image"],
        },
        "twitter-video-downloader" => Port {
            id: "com.tezbar.native.twitter-video-downloader",
            commands: &["index", "download-from-clipboard"],
        },
        "twitter-trendscast" => Port {
            id: "com.tezbar.native.twitter-trendscast",
            commands: &["twitter-trendscast"],
        },
        "clear-clipboard" => Port {
            id: "com.tezbar.native.clear-clipboard",
            commands: &["index"],
        },
        "dashlane" => Port {
            id: "com.tezbar.native.dashlane",
            commands: &["open-dashlane"],
        },
        "typographer" => Port {
            id: "com.tezbar.native.typographer",
            commands: &["index"],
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
            "twitter-video-downloader" => "0.1.1",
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
                "microsoft-teams" => microsoft_teams::handle(ctx, command, op, payload, state).await,
                "microsoft-teams-calling" => microsoft_teams_calling::handle(ctx, command, op, payload, state).await,
                "microsoft-azure" => microsoft_azure::handle(ctx, command, op, payload, state).await,
                "terminaldotshop" => terminaldotshop::handle(ctx, command, op, payload, state).await,
                "slack-status" => slack_status::handle(ctx, command, op, payload, state).await,
                "transmission" => transmission::handle(ctx, command, op, payload, state).await,
                "cursor" => cursor::handle(ctx, command, op, payload, state).await,
                "jira-search" => jira_search::handle(ctx, command, op, payload, state).await,
                "twitter-video-downloader" => twitter_video_downloader::handle(ctx, command, op, payload, state).await,
                "twitter-trendscast" => twitter_trendscast::handle(ctx, command, op, payload, state).await,
                "clear-clipboard" => clear_clipboard::handle(ctx, command, op, payload, state).await,
                "dashlane" => dashlane::handle(ctx, command, op, payload, state).await,
                "typographer" => typographer::handle(ctx, command, op, payload, state).await,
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
