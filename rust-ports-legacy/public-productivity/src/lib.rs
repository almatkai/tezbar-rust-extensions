mod cal;
mod github;
mod http;
mod ui;
mod wolfram;

use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const RUN: &str = "extension:run-command";
const ACTION: &str = "extension:invoke-action";
const SEARCH: &str = "extension:search-text-changed";
const REFRESH: &str = "extension:refresh-session";

#[derive(Clone, Copy)]
pub enum Port {
    Wolfram,
    GitHub,
    Cal,
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self {
            Self::Wolfram => "com.tezbar.native.wolfram-alpha",
            Self::GitHub => "com.tezbar.native.github-gist",
            Self::Cal => "com.tezbar.native.cal-com-share-meeting-links",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::Wolfram => &["index"],
            Self::GitHub => &["search-gists", "create-gist"],
            Self::Cal => &[
                "index",
                "view-bookings",
                "view-availability",
                "out-of-office",
                "create-out-of-office",
            ],
        }
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match operation {
                RUN => *state = json!({}),
                ACTION | SEARCH | REFRESH => {}
                "extension:dispose-session" => return Ok(sdk::unchanged()),
                _ => return Err("Unsupported operation".into()),
            }
            let route = if operation == ACTION {
                state["routes"]
                    .get(text(payload, "actionId"))
                    .cloned()
                    .ok_or("This action has expired. Use the current view.")?
            } else {
                Value::Null
            };
            if text(&route, "op") == "settings" {
                ctx.host("host.settings.open", json!({"section":"extensions"}))
                    .await?;
                return Ok(sdk::unchanged());
            }
            match self {
                Self::Wolfram => wolfram::handle(ctx, operation, payload, state, &route).await,
                Self::GitHub => {
                    github::handle(ctx, command, operation, payload, state, &route).await
                }
                Self::Cal => cal::handle(ctx, command, operation, payload, state, &route).await,
            }
        })
    }
}

pub async fn run(port: Port) {
    if let Err(error) = tezbar_visible_replies::serve(port).await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn text<'a>(object: &'a Value, name: &str) -> &'a str {
    object[name].as_str().unwrap_or("")
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn numeric_id(value: &Value) -> Option<u64> {
    value.as_u64().filter(|id| *id > 0)
}

fn slug(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn clipped(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}
