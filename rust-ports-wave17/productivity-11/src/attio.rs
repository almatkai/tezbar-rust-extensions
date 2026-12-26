//! Attio: records, tasks, notes, lists, objects, members and webhooks of a workspace.
//!
//! Every command starts with one kind of screen; the modules draw the screens and do their work.
mod api;
mod export;
mod form;
mod places;
mod records;
mod tasks;
mod value;
mod webhooks;

use crate::kit::{self, text, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

struct Attio;

impl App for Attio {
    fn home(&self, payload: &Value) -> Value {
        let records = |slug: &str| json!({"kind": "records", "server": true, "slug": slug});
        let form = |slug: &str| json!({"kind": "form", "slug": slug});
        match text(payload, "command") {
            "people" => records("people"),
            "companies" => records("companies"),
            "deals" => records("deals"),
            "create-person" => form("people"),
            "create-company" => form("companies"),
            "create-deal" => form("deals"),
            "tasks" => json!({"kind": "tasks", "local": true}),
            "my-tasks" => json!({"kind": "tasks", "local": true, "filter": "mine", "own": true}),
            "members-and-teams" => json!({"kind": "members", "local": true}),
            "notes" => json!({"kind": "notes", "local": true}),
            "objects" => json!({"kind": "objects", "local": true}),
            "webhooks" => json!({"kind": "webhooks", "local": true}),
            _ => json!({"kind": "lists", "local": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "records" | "record" => records::load(ctx, payload, screen).await,
            "form" => form::load(payload, screen).await,
            "pick" => form::load_pick(payload, screen).await,
            "tasks" | "task" => tasks::load(ctx, payload, screen).await,
            "webhooks" | "webhook" | "secret" => webhooks::load(ctx, payload, screen).await,
            _ => places::load(ctx, payload, screen).await,
        }
    }

    async fn more(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "records" => records::more(payload, screen).await,
            "tasks" => tasks::more(payload, screen).await,
            "notes" => places::more(payload, screen).await,
            _ => Ok(()),
        }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        records::menu(screen, view).or_else(|| tasks::menu(screen, view))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "records" | "record" => records::draw(screen, view),
            "form" | "pick" => form::draw(screen, view),
            "tasks" | "task" => tasks::draw(screen, view),
            "webhooks" | "webhook" | "secret" => webhooks::draw(screen, view),
            _ => places::draw(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "reveal" {
            ui::checked(ctx.host("host.shell.reveal", json!({"path": data})).await?, "The folder could not be opened")?;
            return Ok(After::Stay);
        }
        match text(screen, "kind") {
            "records" | "record" => records::act(ctx, verb, data, payload, screen).await,
            "form" | "pick" => form::act(ctx, verb, data, payload, screen).await,
            "tasks" | "task" => tasks::act(ctx, verb, data, payload, screen).await,
            "webhooks" | "webhook" | "secret" => webhooks::act(ctx, verb, data, payload, screen).await,
            _ => places::act(ctx, verb, data, payload, screen).await,
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Attio, ctx, command, op, payload, state).await
}
