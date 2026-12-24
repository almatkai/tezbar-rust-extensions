//! Cloudflare: zones, DNS, cache, certificates, Pages, Workers, members and audit logs.
mod api;
mod compute;
mod dns;
mod records;
mod zone;

use crate::kit::{self, text, After, App, Fault, Page, View};
use api::Api;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

struct Cloudflare {
    api: Result<Api, Fault>,
    command: String,
}

impl App for Cloudflare {
    fn home(&self, _payload: &Value) -> Value {
        match self.command.as_str() {
            "view-zone-analytics" => json!({"name": "pick", "next": "analytics"}),
            "view-zone-settings" => json!({"name": "pick", "next": "settings"}),
            "view-ssl-certificates" => json!({"name": "pick", "next": "certificates"}),
            "view-worker-routes" => json!({"name": "pick", "next": "routes"}),
            "search-dns-records" => json!({"name": "dns-search", "server": true, "query": ""}),
            "quick-create-dns-record" => json!({"name": "dns-form", "mode": "create", "home": true}),
            "dns-toolkit" => json!({"name": "toolkit"}),
            "purge-cache" => json!({"name": "purge"}),
            "view-pages" => json!({"name": "pages"}),
            "view-deployments" => json!({"name": "deployments", "product": ""}),
            "view-members" => json!({"name": "members"}),
            "view-audit-logs" => json!({"name": "audit", "result": ""}),
            "view-workers" => json!({"name": "workers", "sort": "modified-desc"}),
            _ => json!({"name": "sites"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = self.api.clone()?;
        match text(screen, "name") {
            "sites" | "pick" | "site" | "analytics" | "settings" | "certificates" | "routes" | "purge" | "purge-form" | "history" => {
                zone::load(&api, ctx, screen).await
            }
            "records" | "dns-search" | "dns-form" | "toolkit" | "health" | "dnssec" | "bulk" | "import" => dns::load(&api, screen).await,
            _ => compute::load(&api, screen).await,
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "sites" | "pick" | "site" | "analytics" | "settings" | "certificates" | "routes" | "purge" | "purge-form" | "history" => {
                zone::draw(screen, view)
            }
            "records" | "dns-search" | "dns-form" | "toolkit" | "health" | "dnssec" | "bulk" | "import" => dns::draw(screen, view),
            _ => compute::draw(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let api = self.api.clone()?;
        match verb {
            "favourite" | "purge-now" | "purge-submit" | "history-remove" => zone::act(&api, ctx, verb, data, payload, screen).await,
            _ => dns::act(&api, ctx, verb, data, payload, screen).await,
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Cloudflare { api: Api::new(&payload["preferences"]), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}
