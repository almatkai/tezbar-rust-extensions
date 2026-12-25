//! A client for PostgreSQL and MySQL: tables and their rows, saved queries and graphs.
//!
//! No screen holds an address. Screens carry the id of a database; `store` turns it into an
//! address where a connection is made.
mod address;
mod catalog;
mod changes;
mod databases;
mod db;
mod edits;
mod questions;
mod rows;
mod service;
mod sql;
mod store;

use crate::kit::{self, array, index, text, After, App, Fault, Page, View};
use address::Kind;
use catalog::Info;
use edits::Row;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

struct Spiceblow;

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Spiceblow, ctx, op, payload, state).await
}

fn kind(screen: &Value) -> Kind {
    Kind::from_word(text(&screen["shared"], "kind"))
}

fn info(screen: &Value) -> Info {
    serde_json::from_value(screen["info"].clone()).unwrap_or_default()
}

fn row_at(screen: &Value, at: &Value) -> Result<Row, Fault> {
    let row = index(at).and_then(|at| screen["rows"].get(at)).cloned();
    let row = row.and_then(|row| serde_json::from_value(row).ok());
    row.ok_or_else(|| Fault::titled("Row Not Found", "The list has changed. Try again."))
}

/// A colour that always belongs to the same name.
fn color(name: &str, saturation: f64) -> String {
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));
    let hue = f64::from(u16::try_from((hash >> 16) % 360).unwrap_or(0)) / 60.0;
    let (light, spread) = (0.6, saturation * 0.4);
    let channel = |shift: f64| {
        let place = (hue + shift) % 6.0;
        let share = if place < 1.0 { place } else if place < 3.0 { 1.0 } else if place < 4.0 { 4.0 - place } else { 0.0 };
        format!("{:02x}", ((light - spread + 2.0 * spread * share) * 255.0).round().clamp(0.0, 255.0) as u8)
    };
    format!("#{}{}{}", channel(2.0), channel(0.0), channel(4.0))
}

/// What can be done with queued changes, wherever a list of the database is shown.
fn queue_actions(view: &mut View, screen: &Value) -> Vec<String> {
    let count = index(&screen["shared"]["pending"]).unwrap_or(0);
    if count == 0 {
        return vec![];
    }
    let run = if count == 1 { "Run 1 Transaction Query".to_owned() } else { format!("Run {count} Transaction Queries") };
    vec![view.action(&run, "run-queue", Value::Null), view.action("Empty Transaction State", "empty-queue", Value::Null)]
}

/// A connection that failed, with a way to another database.
fn unreachable(error: String) -> Fault {
    Fault::titled("Database Not Available", error).with_screen("Manage Databases", databases::manage())
}

// --- Tables -----------------------------------------------------------------------------------

fn tables() -> Value {
    kit::listing("tables", json!({}))
}

/// The most text of column names that the list keeps for its search.
const NAMES: usize = 1_000_000;

async fn load_tables(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    store::share(ctx, screen).await?;
    if array(&screen["shared"]["databases"]).is_empty() {
        let shared = screen["shared"].clone();
        *screen = databases::form("", "");
        screen["first"] = json!(true);
        screen["shared"] = shared;
        return Ok(());
    }
    let address = store::address(ctx, screen).await.map_err(|fault| fault.with_screen("Manage Databases", databases::manage()))?;
    let found = catalog::tables(&address).await.map_err(unreachable)?;
    let order = store::order(ctx, screen).await;
    let mut rows: Vec<Value> = store::queries(ctx, screen)
        .await?
        .iter()
        .map(|query| json!({"id": query["id"], "query": query["query"], "title": query["prompt"], "type": query["type"]}))
        .collect();
    let mut room = NAMES;
    rows.extend(found.into_iter().map(|[schema, name, columns]| {
        let columns = if columns.len() <= room { columns } else { String::new() };
        room -= columns.len();
        json!({"id": format!("{schema}.{name}"), "schema": schema, "title": name, "columns": columns})
    }));
    let place = |row: &Value| order.iter().position(|id| row["id"] == **id).unwrap_or(usize::MAX);
    rows.sort_by_cached_key(place);
    let mut all = vec![
        json!({"id": "new-list", "new": "list", "title": "Add New Query", "about": "A list of rows, described in plain words"}),
        json!({"id": "new-graph", "new": "time-series", "title": "Add New Graph", "about": "A bar chart over time, described in plain words"}),
    ];
    all.extend(rows);
    screen["rows"] = json!(all);
    Ok(())
}

fn draw_tables(screen: &Value, view: &mut View) -> Page {
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |row| {
        let word = match (text(row, "type"), text(row, "query")) {
            (_, "") => "",
            ("time-series", _) => "graph",
            _ => "custom query",
        };
        format!("{} {} {} {} {word}", text(row, "title"), text(row, "schema"), text(row, "columns"), text(row, "about"))
    });
    let mut common = queue_actions(view, screen);
    common.push(kit::refresh(view));
    let mut items = vec![];
    for row in rows {
        let (id, title) = (text(row, "id"), text(row, "title"));
        let mut item = kit::Row { id, title, ..kit::Row::default() };
        if row["new"].is_string() {
            item.subtitle = text(row, "about");
            item.icon = json!("raycast-plus");
            item.actions.push(view.action("Add", "push", questions::form(text(row, "new"), None)));
        } else if row["query"].is_string() {
            let graph = row["type"] == "time-series";
            item.icon = kit::icon(if graph { "▁▅▃" } else { "raycast-code" }, &color(title, 0.5));
            item.accessories.push(kit::tag(if graph { "graph" } else { "custom query" }, "#8e8e93"));
            item.actions.push(view.action("Run Query", "run", id));
            item.actions.push(kit::copy(view, "Copy Query", text(row, "query"), "Query copied"));
            item.actions.push(view.action("Update Query", "update-query", id));
            kit::key(view, "u");
            item.actions.push(kit::danger(view, "Delete Query", "delete-query", json!({"id": id, "title": title})));
            kit::key(view, "d");
        } else {
            let schema = text(row, "schema");
            item.icon = kit::icon("raycast-document", &color(id, 0.5));
            item.accessories.push(kit::tag(schema, &color(schema, 0.4)));
            item.actions.push(view.action("View Rows", "table", json!({"schema": schema, "name": title})));
        }
        item.actions.extend(common.iter().cloned());
        items.push(item.build());
    }
    if items.is_empty() {
        items.push(kit::nothing(screen, "No Tables", "This database has no tables that this user may see.", &common));
    }
    let mut root = kit::searchable(screen, "Search tables, columns and queries...", hidden, items);
    root["props"]["searchBarAccessory"] = databases::dropdown(screen, view);
    let name = text(&screen["shared"], "name");
    Page::new(if name.is_empty() { "Database" } else { name }, root)
}

async fn act_tables(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "table" => {
            let (schema, name) = (text(data, "schema"), text(data, "name"));
            store::used(ctx, screen, &format!("{schema}.{name}")).await?;
            screen["shown"] = Value::Null;
            Ok(After::Push(rows::table(schema, name, vec![])))
        }
        "run" => {
            let id = data.as_str().unwrap_or_default();
            let query = store::query(ctx, screen, id).await?;
            store::used(ctx, screen, id).await?;
            Ok(After::Push(questions::opened(&query)))
        }
        "update-query" => {
            let query = store::query(ctx, screen, data.as_str().unwrap_or_default()).await?;
            Ok(After::Push(questions::form(text(&query, "type"), Some(&query))))
        }
        "delete-query" => {
            let title = text(data, "title");
            if !kit::confirm(ctx, "Delete this query?", &format!("“{title}” will be removed from Tezbar. The database stays as it is."), "Delete").await? {
                return Ok(After::Stay);
            }
            store::delete_query(ctx, text(data, "id").to_owned()).await?;
            kit::changed("Query Deleted", title)
        }
        "database" => databases::chosen(ctx, payload).await,
        _ => queue_act(ctx, verb, screen).await,
    }
}

async fn queue_act(ctx: &ExtensionContext, verb: &str, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "run-queue" => {
            let statements = store::queued(ctx, screen).await?;
            if statements.is_empty() {
                screen["shared"]["pending"] = json!(0);
                return Err(Fault::titled("Nothing to Run", "No changes are waiting."));
            }
            Ok(After::Push(changes::preview("Run Transaction", "Run Transaction", &statements, true)))
        }
        "empty-queue" => {
            if !kit::confirm(ctx, "Empty the transaction?", "The waiting changes will be forgotten. The database stays as it is.", "Empty").await? {
                return Ok(After::Stay);
            }
            store::clear_queue(ctx, screen).await?;
            screen["shared"]["pending"] = json!(0);
            kit::said("Transaction Emptied", "")
        }
        _ => Ok(After::Redraw),
    }
}

// --- The extension ----------------------------------------------------------------------------

impl App for Spiceblow {
    fn home(&self) -> Value {
        tables()
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "tables" => load_tables(ctx, screen).await,
            "databases" => store::share(ctx, screen).await,
            "rows" => rows::load(ctx, screen).await,
            "edit" | "details" | "value" => changes::load_row(ctx, screen).await,
            "preview" => changes::check(ctx, screen).await,
            "question" => questions::load(ctx, screen).await,
            "graph" => questions::load_graph(ctx, screen).await,
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "tables" => draw_tables(screen, view),
            "databases" => databases::draw(screen, view),
            "rows" => rows::draw(screen, view),
            "edit" => changes::draw_form(screen, view),
            "details" => changes::draw_details(screen, view),
            "value" => changes::draw_value(screen, view),
            "preview" => changes::draw_preview(screen, view),
            "question" => questions::draw(screen, view),
            "graph" => questions::draw_graph(screen, view),
            _ => databases::draw_form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match text(screen, "kind") {
            "tables" => act_tables(ctx, verb, &data, payload, screen).await,
            "databases" => databases::act(ctx, verb, &data).await,
            "rows" => rows::act(ctx, verb, &data, payload, screen).await,
            "edit" => changes::submit(screen, payload),
            "details" => changes::act_details(ctx, verb, &data, screen).await,
            "preview" => changes::act(ctx, verb, screen).await,
            "question" => questions::act(ctx, verb, payload, screen).await,
            "graph" => questions::act_graph(ctx, verb, screen).await,
            _ => databases::save(ctx, screen, payload).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_keeps_its_color() {
        assert_eq!(color("users", 0.5), color("users", 0.5));
        assert_ne!(color("users", 0.5), color("orders", 0.5));
        for name in ["", "Таблица", "a", "b", "c", "d"] {
            let made = color(name, 0.5);
            assert!(made.len() == 7 && made[1..].chars().all(|c| c.is_ascii_hexdigit()), "{made}");
        }
        assert!(row_at(&json!({"rows": [5]}), &json!(0)).is_err() && row_at(&json!({}), &json!("x")).is_err());
    }
}
