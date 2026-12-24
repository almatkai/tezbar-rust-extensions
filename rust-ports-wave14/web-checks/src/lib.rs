mod grokipedia;
mod downdetector;
mod similarweb;
mod inspire_search;
mod llms_txt;
mod open_graph;
mod url_parse;
mod http_observatory;
mod can_i_php;
mod end_of_life;
mod html;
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
        "grokipedia" => Port {
            id: "com.tezbar.native.grokipedia",
            commands: &["search-grokipedia"],
        },
        "downdetector" => Port {
            id: "com.tezbar.native.downdetector",
            commands: &["search-service"],
        },
        "similarweb" => Port {
            id: "com.tezbar.native.similarweb",
            commands: &["show-website-data", "history"],
        },
        "inspire-search" => Port {
            id: "com.tezbar.native.inspire-search",
            commands: &["index"],
        },
        "llms-txt" => Port {
            id: "com.tezbar.native.llms-txt",
            commands: &["search-websites", "view-history"],
        },
        "open-graph" => Port {
            id: "com.tezbar.native.open-graph",
            commands: &["open-graph", "open-graph-extension"],
        },
        "url-parse" => Port {
            id: "com.tezbar.native.url-parse",
            commands: &["parse"],
        },
        "http-observatory" => Port {
            id: "com.tezbar.native.http-observatory",
            commands: &["scan-your-domain"],
        },
        "can-i-php" => Port {
            id: "com.tezbar.native.can-i-php",
            commands: &["index", "versions"],
        },
        "end-of-life" => Port {
            id: "com.tezbar.native.end-of-life",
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
                "grokipedia" => grokipedia::handle(ctx, command, op, payload, state).await,
                "downdetector" => downdetector::handle(ctx, command, op, payload, state).await,
                "similarweb" => similarweb::handle(ctx, command, op, payload, state).await,
                "inspire-search" => inspire_search::handle(ctx, command, op, payload, state).await,
                "llms-txt" => llms_txt::handle(ctx, command, op, payload, state).await,
                "open-graph" => open_graph::handle(ctx, command, op, payload, state).await,
                "url-parse" => url_parse::handle(ctx, command, op, payload, state).await,
                "http-observatory" => http_observatory::handle(ctx, command, op, payload, state).await,
                "can-i-php" => can_i_php::handle(ctx, command, op, payload, state).await,
                "end-of-life" => end_of_life::handle(ctx, command, op, payload, state).await,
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
