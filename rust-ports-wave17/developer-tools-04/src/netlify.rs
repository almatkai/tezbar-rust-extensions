//! Sites, deploys, people, domains and the documentation of Netlify.
mod api;
mod docs;
mod domains;
mod env;
mod local;
mod runs;
mod sites;
mod team;

use crate::kit::{self, text, After, App, Fault, Page, View};
use api::Netlify;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

struct Command<'a> {
    name: &'a str,
    prefs: &'a Value,
}

impl App for Command<'_> {
    fn home(&self) -> Value {
        match self.name {
            // Netlify searches the sites itself, page by page.
            "search-sites" => json!({"kind": "sites", "server": true}),
            "agent-runs" => kit::listing("runs", json!({"choice": true})),
            "build-status" => kit::listing("builds", json!({})),
            "search-team-members" => kit::listing("people", json!({})),
            "invite-team-members" => json!({"kind": "invite"}),
            "search-audit-log" => kit::listing("audit", json!({})),
            "search-domains" => json!({"kind": "domains", "server": true}),
            "find-local-sites" => kit::listing("local", json!({})),
            _ => json!({"kind": "docs", "server": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        match kind.as_str() {
            "local" => return local::load(ctx, text(self.prefs, "scanPath"), screen).await,
            "docs" => return docs::load(ctx, screen).await,
            "docs-area" => return docs::load_area(ctx, screen).await,
            "doc" => return docs::load_doc(screen).await,
            "env-form" | "new-hook" | "new-record" | "entry" => return Ok(()),
            _ => {}
        }
        let netlify = Netlify::new(self.prefs)?;
        match kind.as_str() {
            "sites" | "builds" | "people" | "audit" | "domains" => {
                let team = api::choose_team(&netlify, ctx, screen).await?;
                match kind.as_str() {
                    "sites" => sites::load(&netlify, &team, screen).await,
                    "builds" => team::load_builds(&netlify, &team, screen).await,
                    "people" => team::load_people(&netlify, &team, screen).await,
                    "audit" => team::load_audit(&netlify, &team, screen).await,
                    _ => domains::load(&netlify, &team, screen).await,
                }
            }
            "invite" => team::load_invite(&netlify, ctx, screen).await,
            "deploys" => sites::load_deploys(&netlify, screen).await,
            "branches" => sites::load_branches(&netlify, screen).await,
            "hooks" => sites::load_hooks(&netlify, screen).await,
            "env" => env::load(&netlify, screen).await,
            "runs" => runs::load(&netlify, ctx, screen).await,
            "run" => runs::load_run(&netlify, screen).await,
            "dns" => domains::load_records(&netlify, screen).await,
            _ => Err("Unknown screen".into()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "sites" => {
                let mut page = sites::draw(screen, view);
                api::team_dropdown(view, screen, &mut page.root);
                page
            }
            "deploys" => sites::draw_deploys(screen, view),
            "branches" => sites::draw_branches(screen, view),
            "hooks" => sites::draw_hooks(screen, view),
            "new-hook" => sites::draw_new_hook(screen, view),
            "env" => env::draw(screen, view),
            "env-form" => env::draw_form(screen, view),
            "runs" => runs::draw(screen, view),
            "run" => runs::draw_run(screen, view),
            "builds" => team::draw_builds(screen, view),
            "people" => team::draw_people(screen, view),
            "invite" => team::draw_invite(screen, view),
            "audit" => team::draw_audit(screen, view),
            "entry" => team::draw_entry(screen, view),
            "domains" => domains::draw(screen, view),
            "dns" => domains::draw_records(screen, view),
            "new-record" => domains::draw_form(screen, view),
            "local" => local::draw(screen, view),
            "docs-area" => docs::draw_area(screen, view),
            "doc" => docs::draw_doc(screen, view),
            _ => docs::draw(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let value = kit::given(payload, "value");
        match verb {
            "open-in" | "open-folder" | "reveal" => return local::act(ctx, verb, &data).await,
            "bookmark" => return docs::bookmark(ctx, data, screen).await,
            "copy-page" => return copy(ctx, text(screen, "text"), "Copied the page").await,
            "copy-diff" => return copy(ctx, text(screen, "diff"), "Copied the changes").await,
            "filter" => {
                (screen["filter"], screen["shown"]) = (json!(value), Value::Null);
                return Ok(After::Redraw);
            }
            "record-type" => {
                screen["type"] = json!(value);
                return Ok(After::Redraw);
            }
            "team" => {
                api::pick_team(ctx, value, screen).await?;
                return Ok(After::Reload);
            }
            "site" => return runs::pick_site(ctx, value, screen).await,
            _ => {}
        }
        if env::choose(verb, payload, screen) {
            return Ok(After::Redraw);
        }
        if let Some(after) = team::choose(verb, payload, screen)? {
            return Ok(after);
        }
        let netlify = Netlify::new(self.prefs)?;
        match verb {
            "star" => sites::star(&netlify, &data, screen).await,
            "deploy" => sites::trigger(&netlify, &data, screen).await,
            "rollback" => sites::rollback(&netlify, ctx, &data).await,
            "publish" | "lock" | "unlock" | "cancel-deploy" => sites::change_deploy(&netlify, ctx, verb, &data, screen).await,
            "save-hook" => sites::save_hook(&netlify, payload, screen).await,
            "delete-hook" => sites::delete_hook(&netlify, ctx, &data, screen).await,
            "run-hook" => sites::run_hook(&data).await,
            "save-env" => env::save(&netlify, ctx, payload, screen).await,
            "delete-env" => env::delete(&netlify, ctx, &data, screen).await,
            "stop-run" => runs::stop(&netlify, ctx, &data).await,
            "send-invites" => team::invite(&netlify, payload, screen).await,
            "buy" => domains::buy(&netlify, ctx, &data, screen).await,
            "save-record" => domains::save_record(&netlify, payload, screen).await,
            "delete-record" => domains::delete_record(&netlify, ctx, &data, screen).await,
            _ => Err("Unknown action".into()),
        }
    }
}

async fn copy(ctx: &ExtensionContext, text: &str, said: &str) -> Result<After, Fault> {
    tezbar_port_kit::ui::copy_text(ctx, text, said).await?;
    Ok(After::Said(said.into(), String::new()))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Command { name: command, prefs: &payload["preferences"] }, ctx, op, payload, state).await
}
