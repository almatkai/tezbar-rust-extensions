mod body;
mod kit;
mod secrets;
mod slack;
mod resend;
mod himalaya;
mod v0_by_vercel;
mod slack_templated_message;
mod slack_summarizer;
mod bbc_news_headlines;
mod horoscope;
mod deutscherwetterdienst;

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
        "resend" => Port {
            id: "com.tezbar.native.resend",
            commands: &["api_keys", "domains", "emails", "received-emails", "inboxes", "contacts", "careers"],
        },
        "himalaya" => Port {
            id: "com.tezbar.native.himalaya",
            commands: &["sync", "envelopes", "reset"],
        },
        "v0-by-vercel" => Port {
            id: "com.tezbar.native.v0-by-vercel",
            commands: &["view-chats", "new-chat", "create-project", "view-projects", "view-billing", "manage-profiles"],
        },
        "slack-templated-message" => Port {
            id: "com.tezbar.native.slack-templated-message",
            commands: &["create-template", "send-message", "export-templates", "import-templates"],
        },
        "slack-summarizer" => Port {
            id: "com.tezbar.native.slack-summarizer",
            commands: &["summarize-channel", "summarize-thread"],
        },
        "bbc-news-headlines" => Port {
            id: "com.tezbar.native.bbc-news-headlines",
            commands: &["bbc-news"],
        },
        "horoscope" => Port {
            id: "com.tezbar.native.horoscope",
            commands: &["daily-horoscope", "weekly-horoscope", "monthly-horoscope"],
        },
        "deutscherwetterdienst" => Port {
            id: "com.tezbar.native.deutscherwetterdienst",
            commands: &["rainradar"],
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
            "slack-summarizer" => "0.1.1",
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
                "resend" => resend::handle(ctx, command, op, payload, state).await,
                "himalaya" => himalaya::handle(ctx, command, op, payload, state).await,
                "v0-by-vercel" => v0_by_vercel::handle(ctx, command, op, payload, state).await,
                "slack-templated-message" => slack_templated_message::handle(ctx, command, op, payload, state).await,
                "slack-summarizer" => slack_summarizer::handle(ctx, command, op, payload, state).await,
                "bbc-news-headlines" => bbc_news_headlines::handle(ctx, command, op, payload, state).await,
                "horoscope" => horoscope::handle(ctx, command, op, payload, state).await,
                "deutscherwetterdienst" => deutscherwetterdienst::handle(ctx, command, op, payload, state).await,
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
