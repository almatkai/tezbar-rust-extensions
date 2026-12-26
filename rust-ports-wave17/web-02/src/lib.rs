mod kit;
mod pictures;
mod secrets;
mod signin;
mod tray;

mod clippyx;
mod jetpack_commands;
mod jules_agents;
mod jules_api;
mod jules_data;
mod jules_menu;
mod lgtmeow;
mod myanimelist_search;
mod rateyourmusic_search;
mod skyscanner_flights;

use jules_menu::Overview;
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
        "myanimelist-search" => Port { id: "com.tezbar.native.myanimelist-search", commands: &["index", "manage-watchlist"] },
        "jetpack-commands" => Port {
            id: "com.tezbar.native.jetpack-commands",
            commands: &["add-new-site", "import-site", "open-my-profile", "open-reader", "open-account-settings", "view-my-purchases", "view-my-sites", "add-jetpack", "manage-domains", "manage-dns-records", "open-site-dashboard", "open-stats", "register-domain", "open-activity-log", "open-backups", "open-jetpack-scan", "open-jetpack-social", "open-site-monitoring-metrics", "open-php-logs", "open-phpmyadmin", "open-web-server-logs", "manage-hosting-configuration", "manage-staging-sites", "change-php-version", "manage-cache-settings", "change-admin-interface-style", "open-ssh-credentials", "copy-ssh-connection", "reset-ssh-password", "manage-posts", "manage-pages", "manage-comments", "view-media-uploads", "upload-media", "manage-themes", "install-theme", "manage-plugins", "install-plugin", "manage-users", "open-general-settings", "add-new-post", "add-new-page", "add-new-user", "disable-global-edge-cache", "enable-global-edge-cache", "clear-cache"],
        },
        "jules-agents" => Port { id: "com.tezbar.native.jules-agents", commands: &["launch-session", "list-sessions", "list-sources", "menu-bar"] },
        "skyscanner-flights" => Port { id: "com.tezbar.native.skyscanner-flights", commands: &["search-flights", "search-flights-manual"] },
        "rateyourmusic-search" => Port { id: "com.tezbar.native.rateyourmusic-search", commands: &["rym-search"] },
        "clippyx" => Port { id: "com.tezbar.native.clippyx", commands: &["caption", "text", "similar"] },
        "lgtmeow" => Port { id: "com.tezbar.native.lgtmeow", commands: &["choose-lgtm-image"] },
        _ => return None,
    })
}

struct Adapter(&'static str, Port);

impl Adapter {
    /// Only Jules has something in the menu bar.
    fn tray(&self) -> Result<(), String> {
        if self.0 == "jules-agents" { Ok(()) } else { Err("This extension has no background work".into()) }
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
                tray::start::<Overview>(ctx)?;
            }
            Ok(json!({"ready": true}))
        })
    }

    fn background_activate<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            self.tray()?;
            tray::activate::<Overview>(ctx, params).await
        })
    }

    fn background_event<'a>(&'a self, ctx: &'a ExtensionContext, params: &'a Value) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            self.tray()?;
            tray::event::<Overview>(ctx, params).await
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
                "myanimelist-search" => myanimelist_search::handle(ctx, command, op, payload, state).await,
                "jetpack-commands" => jetpack_commands::handle(ctx, command, op, payload, state).await,
                "jules-agents" => jules_agents::handle(ctx, command, op, payload, state).await,
                "skyscanner-flights" => skyscanner_flights::handle(ctx, command, op, payload, state).await,
                "rateyourmusic-search" => rateyourmusic_search::handle(ctx, command, op, payload, state).await,
                "clippyx" => clippyx::handle(ctx, command, op, payload, state).await,
                "lgtmeow" => lgtmeow::handle(ctx, command, op, payload, state).await,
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
