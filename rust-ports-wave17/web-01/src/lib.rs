mod kit;
mod markup;
mod random;
mod times;
mod tray;

mod at_profile;
mod cuid_generator;
mod leetcode;
mod masked_link_generator;
mod no_as_a_service;
mod plausible_analytics;
mod quip;
mod random_color;
mod random_text_picker;
mod random_us_phone_number;
mod ray_clicker;
mod roll_d20;
mod web3_profile;

use leetcode::Today;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_port_kit::reply;

#[derive(Clone, Copy)]
struct Port {
    id: &'static str,
    commands: &'static [&'static str],
}

fn port(slug: &str) -> Option<Port> {
    Some(match slug {
        "leetcode" => Port {
            id: "com.tezbar.native.leetcode",
            commands: &["daily-challenge", "problem-search", "random-problem", "user-profile", "potd-menu-bar"],
        },
        "at-profile" => Port {
            id: "com.tezbar.native.at-profile",
            commands: &["open-profile", "quick-open", "find-profile", "manage-apps", "history", "export-apps", "import-apps"],
        },
        "web3-profile" => Port { id: "com.tezbar.native.web3-profile", commands: &["search-web3-profile"] },
        "plausible-analytics" => Port { id: "com.tezbar.native.plausible-analytics", commands: &["index"] },
        "random-text-picker" => Port { id: "com.tezbar.native.random-text-picker", commands: &["index"] },
        "random-color" => Port { id: "com.tezbar.native.random-color", commands: &["random-color", "select-color"] },
        "ray-clicker" => Port { id: "com.tezbar.native.ray-clicker", commands: &["index"] },
        "quip" => Port { id: "com.tezbar.native.quip", commands: &["search"] },
        "masked-link-generator" => Port { id: "com.tezbar.native.masked-link-generator", commands: &["index"] },
        "no-as-a-service" => Port { id: "com.tezbar.native.no-as-a-service", commands: &["random-no"] },
        "random-us-phone-number" => Port { id: "com.tezbar.native.random-us-phone-number", commands: &["index"] },
        "roll-d20" => Port { id: "com.tezbar.native.roll-d20", commands: &["index"] },
        "cuid-generator" => Port { id: "com.tezbar.native.cuid-generator", commands: &["generate"] },
        _ => return None,
    })
}

struct Adapter(&'static str, Port);

impl Adapter {
    /// Only LeetCode has something in the menu bar.
    fn tray(&self) -> Result<(), String> {
        if self.0 == "leetcode" { Ok(()) } else { Err("This extension has no background work".into()) }
    }
}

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
            if self.tray().is_ok() {
                tray::start::<Today>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            self.tray()?;
            tray::activate::<Today>(ctx, params).await
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            self.tray()?;
            tray::event::<Today>(ctx, params).await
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
                "leetcode" => leetcode::handle(ctx, command, op, payload, state).await,
                "at-profile" => at_profile::handle(ctx, command, op, payload, state).await,
                "web3-profile" => web3_profile::handle(ctx, command, op, payload, state).await,
                "plausible-analytics" => plausible_analytics::handle(ctx, command, op, payload, state).await,
                "random-text-picker" => random_text_picker::handle(ctx, command, op, payload, state).await,
                "random-color" => random_color::handle(ctx, command, op, payload, state).await,
                "ray-clicker" => ray_clicker::handle(ctx, command, op, payload, state).await,
                "quip" => quip::handle(ctx, command, op, payload, state).await,
                "masked-link-generator" => masked_link_generator::handle(ctx, command, op, payload, state).await,
                "no-as-a-service" => no_as_a_service::handle(ctx, command, op, payload, state).await,
                "random-us-phone-number" => random_us_phone_number::handle(ctx, command, op, payload, state).await,
                "roll-d20" => roll_d20::handle(ctx, command, op, payload, state).await,
                "cuid-generator" => cuid_generator::handle(ctx, command, op, payload, state).await,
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
