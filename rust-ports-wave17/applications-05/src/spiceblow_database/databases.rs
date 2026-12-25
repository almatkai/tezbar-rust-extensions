//! Saved databases: choosing, adding, updating and forgetting them.
use super::{address::Address, db, store, tables};
use crate::kit::{self, array, field, given, text, After, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;

pub fn manage() -> Value {
    kit::listing("databases", json!({}))
}

/// `id` is empty for a new database.
pub fn form(id: &str, name: &str) -> Value {
    kit::screen("database", json!({"id": id, "name": name}))
}

pub fn dropdown(screen: &Value, view: &mut View) -> Value {
    let shared = &screen["shared"];
    let options = array(&shared["databases"])
        .iter()
        .map(|one| (text(one, "id"), text(one, "name")))
        .chain([("add", "Add New Database"), ("manage", "Manage Databases")]);
    view.dropdown("Database", text(shared, "db"), "database", options)
}

pub async fn chosen(ctx: &ExtensionContext, payload: &Value) -> Result<After, Fault> {
    match given(payload, "value") {
        "add" => Ok(After::Push(form("", ""))),
        "manage" => Ok(After::Push(manage())),
        id => {
            store::choose_database(ctx, id.to_owned()).await?;
            Ok(After::Swap(tables()))
        }
    }
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let (rows, hidden) = kit::window(screen, array(&screen["shared"]["databases"]).iter(), |one| format!("{} {}", text(one, "name"), text(one, "shown")));
    let mut items = vec![];
    for one in rows {
        let (id, name) = (text(one, "id"), text(one, "name"));
        let update = view.action("Update Database", "push", form(id, name));
        let open = view.action("Use This Database", "use", id);
        let delete = kit::danger(view, "Delete Database", "delete", json!({"id": id, "name": name}));
        kit::key(view, "d");
        let current = screen["shared"]["db"] == id;
        items.push(
            kit::Row {
                id,
                title: name,
                subtitle: text(one, "shown"),
                icon: kit::icon("raycast-circle", &super::color(name, 0.5)),
                accessories: if current { vec![kit::tag("in use", "#34c759")] } else { vec![] },
                actions: vec![update, open, delete],
            }
            .build(),
        );
    }
    let add = view.action("Add Database", "push", form("", ""));
    items.push(kit::Row { id: "add", title: "Add Database", icon: json!("raycast-plus"), actions: vec![add], ..kit::Row::default() }.build());
    Page::new("Manage Databases", kit::searchable(screen, "Search databases...", hidden, items))
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: &Value) -> Result<After, Fault> {
    match verb {
        "use" => {
            store::choose_database(ctx, data.as_str().unwrap_or_default().to_owned()).await?;
            kit::done("Database Chosen", "")
        }
        "delete" => {
            let name = text(data, "name");
            let about = format!("Tezbar forgets the address of “{name}”, its saved queries and its waiting changes. The database itself stays as it is.");
            if !kit::confirm(ctx, "Delete this database from Tezbar?", &about, "Delete").await? {
                return Ok(After::Stay);
            }
            store::delete_database(ctx, text(data, "id").to_owned()).await?;
            kit::changed("Database Deleted", name)
        }
        _ => Ok(After::Redraw),
    }
}

pub fn draw_form(screen: &Value, view: &mut View) -> Page {
    let id = text(screen, "id");
    let title = if id.is_empty() { "Add Database" } else { "Update Database" };
    let submit = view.submit(title, "save", Value::Null);
    let saved = array(&screen["shared"]["databases"]).iter().find(|one| !id.is_empty() && one["id"] == id);
    let mut fields = vec![
        field("TextField", "name", "Database Name", screen, screen["name"].clone(), json!({"placeholder": "Shop"})),
        field(
            "PasswordField",
            "url_secret",
            "Connection String",
            screen,
            json!(""),
            json!({"placeholder": if saved.is_some() { "Leave empty to keep the saved one" } else { "postgresql://user:password@localhost:5432/database" }}),
        ),
    ];
    if let Some(saved) = saved {
        fields.push(kit::describe("Saved Address", text(saved, "shown")));
    }
    fields.push(kit::describe(
        "",
        "PostgreSQL and MySQL are supported. The address is checked first and then saved encrypted on this computer. Connections to other computers are encrypted when the server can do it, and its certificate has to be valid; sslmode=disable in the address turns that off.",
    ));
    Page::new(title, kit::form(fields, vec![submit]))
}

pub async fn save(ctx: &ExtensionContext, screen: &mut Value, payload: &Value) -> Result<After, Fault> {
    let (id, name, typed) = (text(screen, "id").to_owned(), given(payload, "name").to_owned(), given(payload, "url_secret"));
    let mut errors = vec![];
    if name.is_empty() {
        errors.push(("name".to_owned(), "Enter a name".to_owned()));
    }
    let address = if typed.is_empty() && !id.is_empty() {
        store::address_of(ctx, &id).await.map_err(|fault| fault.message)
    } else {
        Address::parse(typed)
    };
    let address = match (address, errors.is_empty()) {
        (Ok(address), true) => address,
        (address, _) => {
            errors.extend(address.err().map(|error| ("url_secret".to_owned(), error)));
            return Err(kit::invalid(screen, payload, &errors));
        }
    };
    kit::typed(screen, payload);
    let reader = db::quick(&address).await.map_err(|error| Fault::titled("Database Not Available", error))?;
    reader.finish().await;
    let dropped = store::save_database(ctx, id.clone(), name.clone(), address).await?;
    let title = if id.is_empty() { "Database Added" } else { "Database Updated" };
    let said = if dropped { format!("{name}. Its waiting changes were made for the old address and have been dropped.") } else { name };
    if screen["first"] == true {
        return Ok(After::Next(tables(), title.into(), said));
    }
    kit::done(title, said)
}
