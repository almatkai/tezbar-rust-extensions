//! App Store Connect: app status, TestFlight builds, beta groups, testers and the team.
mod api;
mod apps;
mod builds;
mod info;
mod keys;
mod team;
mod testers;

use crate::kit::{self, listing, text, After, App, Fault, Page, View};
use api::Apple;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

struct Connect<'a> {
    command: &'a str,
}

async fn signed_in(ctx: &ExtensionContext) -> Result<Apple, Fault> {
    keys::current(ctx).await?.ok_or_else(|| Fault::titled("No API Key", "Add an API key first. Press Refresh to see the form."))
}

impl App for Connect<'_> {
    fn home(&self) -> Value {
        match self.command {
            "appStatus" => listing("status", json!({})),
            "testFlightBuilds" => listing("apps", json!({"next": "builds"})),
            "testInformation" => listing("apps", json!({"next": "info"})),
            "showGroups" => listing("apps", json!({"next": "groups"})),
            "teamMembers" => listing("team", json!({})),
            _ => listing("keys", json!({})),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if matches!(text(screen, "kind"), "add-key" | "rename-key" | "app" | "new-group") {
            return Ok(());
        }
        let apple = keys::current(ctx).await;
        // Until there is a key, every command begins with the form for one.
        screen["locked"] = json!(matches!(apple, Ok(None)));
        if screen["locked"] == true {
            return Ok(());
        }
        // The list of keys also opens when the one in use is damaged.
        if screen["kind"] == "keys" {
            return keys::load(ctx, screen).await;
        }
        let Some(apple) = apple? else { return Ok(()) };
        match text(screen, "kind").to_owned().as_str() {
            "status" | "apps" => apps::load(&apple, screen).await,
            "builds" => builds::load(&apple, screen).await,
            "build-groups" => builds::load_groups(&apple, screen).await,
            "group-builds" => builds::load_of_group(&apple, screen).await,
            "groups" => testers::load_groups(&apple, screen).await,
            "testers" => testers::load_testers(&apple, screen).await,
            "add-testers" => testers::load_add(&apple, screen).await,
            "info" => info::load(&apple, screen).await,
            "team" => team::load(&apple, screen).await,
            "member" | "invite" => team::load_form(&apple, screen).await,
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["locked"] == true {
            return keys::draw_form(screen, view);
        }
        match text(screen, "kind") {
            "status" => apps::draw_status(screen, view),
            "apps" => apps::draw_choice(screen, view),
            "app" => apps::draw_app(screen, view),
            "builds" => builds::draw(screen, view),
            "build-groups" => builds::draw_groups(screen, view),
            "group-builds" => builds::draw_of_group(screen, view),
            "groups" => testers::draw_groups(screen, view),
            "new-group" => testers::draw_new_group(screen, view),
            "testers" => testers::draw_testers(screen, view),
            "add-testers" => testers::draw_add(screen, view),
            "info" => info::draw(screen, view),
            "team" => team::draw(screen, view),
            "member" | "invite" => team::draw_form(screen, view),
            "add-key" => keys::draw_form(screen, view),
            "rename-key" => keys::draw_rename(screen, view),
            _ => keys::draw(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if let Some(done) = keys::act(ctx, verb, &data, payload, screen).await {
            return done;
        }
        let value = &payload["formValues"]["value"];
        // Choices that only change what is shown.
        match verb {
            "platform" | "status-filter" => {
                let key = if verb == "platform" { "platform" } else { "state" };
                screen[key] = if verb == "platform" { value.clone() } else { data };
                screen["shown"] = Value::Null;
                return Ok(After::Redraw);
            }
            "version" | "group-version" => {
                screen["version"] = value.clone();
                kit::next_round(screen);
                return Ok(After::Reload);
            }
            "group-kind" => {
                screen["external"] = json!(value == "external");
                return Ok(After::Redraw);
            }
            "sign-in" => {
                screen["sign_in"] = json!(value == true);
                return Ok(After::Redraw);
            }
            "all-apps" => {
                screen["all_apps"] = json!(value == true);
                return Ok(After::Redraw);
            }
            _ => {}
        }
        let apple = signed_in(ctx).await?;
        match verb {
            "release" => apps::release(&apple, ctx, &data, screen).await,
            "compliance" => builds::compliance(&apple, ctx, &data).await,
            "expire" => builds::expire(&apple, ctx, &data).await,
            "save-build-groups" => builds::save_groups(&apple, ctx, payload, screen).await,
            "save-group-builds" => builds::save_of_group(&apple, ctx, payload, screen).await,
            "save-group" => testers::save_group(&apple, payload, screen).await,
            "delete-group" => testers::delete_group(&apple, ctx, &data).await,
            "remove-tester" => testers::remove_tester(&apple, ctx, &data, screen).await,
            "save-testers" => testers::save_add(&apple, payload, screen).await,
            "save-info" => info::save(&apple, payload, screen).await,
            "save-member" => team::save(&apple, payload, screen).await,
            "remove-member" => team::remove(&apple, ctx, &data).await,
            _ => Err("Unknown action".into()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Connect { command }, ctx, op, payload, state).await
}
