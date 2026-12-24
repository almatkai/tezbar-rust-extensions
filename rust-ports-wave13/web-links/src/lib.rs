mod shared;
mod wayback_machine;
mod url_unshortener;
mod short_io;
mod domainr;
mod virustotal;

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
        "wayback-machine" => Port {
            id: "com.tezbar.native.wayback-machine",
            commands: &["open", "browser", "save", "saveMultiple", "search-pages"],
        },
        "url-unshortener" => Port {
            id: "com.tezbar.native.url-unshortener",
            commands: &["unshorten-url-quick", "unshorten-url-interactive"],
        },
        "short-io" => Port {
            id: "com.tezbar.native.short-io",
            commands: &["shorten-link", "search-links", "search-links-menu-bar", "shorten-link-with-domain"],
        },
        "domainr" => Port {
            id: "com.tezbar.native.domainr",
            commands: &["domainr"],
        },
        "virustotal" => Port {
            id: "com.tezbar.native.virustotal",
            commands: &["check"],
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
                "wayback-machine" => wayback_machine::handle(ctx, command, op, payload, state).await,
                "url-unshortener" => url_unshortener::handle(ctx, command, op, payload, state).await,
                "short-io" => short_io::handle(ctx, command, op, payload, state).await,
                "domainr" => domainr::handle(ctx, command, op, payload, state).await,
                "virustotal" => virustotal::handle(ctx, command, op, payload, state).await,
                _ => Err("Unknown extension".into()),
            };
            reply::settle(before, state, result)
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "short-io" => short_io::background_activate(ctx, params).await,
                _ => Err("This extension has no background task".into()),
            }
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match self.0 {
                "short-io" => short_io::background_event(ctx, params).await,
                _ => Err("This extension has no menu".into()),
            }
        })
    }
}

pub async fn run(slug: &'static str) -> Result<(), String> {
    let port = port(slug).ok_or("Unknown extension")?;
    sdk::serve(Adapter(slug, port)).await
}
