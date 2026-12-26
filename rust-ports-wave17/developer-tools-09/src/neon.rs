//! Neon: Postgres projects with their branches, roles, databases and computes, and API keys.
//! After <https://api-docs.neon.tech/reference/getting-started-with-neon-api>.
use crate::kit::{self, changed, done, fact, note, tag, text, After, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{encode_component as encode, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Request}};

const API: &str = "https://console.neon.tech/api/v2";
const SITE: &str = "https://console.neon.tech/app";
const KEYS: (&str, &str) = ("Get an API Key", "https://console.neon.tech/app/settings/api-keys");
/// Rows per request and at most this many requests, so that 5000 rows are the limit.
const PAGE: &str = "100";
const PAGES: usize = 50;
const VERSIONS: [(&str, &str); 5] = [("14", "14"), ("15", "15"), ("16", "16"), ("17", "17"), ("18", "18")];

/// Bytes in megabytes with two decimals, as Neon's console counts.
fn size(bytes: &Value) -> String {
    match bytes.as_u64() {
        None | Some(0) => String::new(),
        Some(bytes) => {
            let hundredths = bytes.saturating_add(5_000) / 10_000;
            format!("{}.{:02} MB", hundredths / 100, hundredths % 100)
        }
    }
}

fn when(raw: &Value) -> String {
    kit::moment(raw.as_str().unwrap_or_default(), kit::MINUTE)
}

/// The compute size: a number that may have a fraction.
fn units(raw: &Value) -> String {
    raw.as_f64().map(|units| format!("{units} CU")).unwrap_or_default()
}

/// `aws-eu-central-1` → `AWS`.
fn cloud(region: &str) -> String {
    match region.split('-').next().unwrap_or_default() {
        "aws" => "AWS".into(),
        "azure" => "Azure".into(),
        other => other.to_uppercase(),
    }
}

struct Neon {
    key: String,
}

impl Neon {
    async fn read(&self, address: &str) -> Result<Value, Fault> {
        if self.key.is_empty() {
            return Err(Fault::setup("API Key Needed", "Enter a Neon API key in the extension settings.", Some(KEYS)));
        }
        kit::judge_with_reason(kit::read(|| Request::get(address).bearer(&self.key).header("Accept", "application/json").limit(16 * 1024 * 1024).timeout(20)).await?, "Neon")
    }

    /// A change. It is sent once.
    async fn change(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let mut request = Request::new(method, format!("{API}{path}")).bearer(&self.key).header("Accept", "application/json").timeout(30);
        if let Some(body) = body {
            request = request.body(Body::Json(body));
        }
        kit::judge_with_reason(kit::write(request).await?, "Neon")
    }

    /// All entries of a list that comes in pages. `next` names the field with the next cursor.
    async fn all(&self, path: &str, name: &str, next: &str) -> Result<Vec<Value>, Fault> {
        let (mut rows, mut cursor, mut seen) = (vec![], String::new(), HashSet::new());
        for _ in 0..PAGES {
            let mut query = vec![("limit", PAGE)];
            if !cursor.is_empty() {
                query.push(("cursor", &cursor));
            }
            let mut answer = self.read(&kit::address(&format!("{API}{path}"), &query)).await?;
            let Value::Array(page) = answer[name].take() else {
                return Err(Fault::titled("Unreadable Answer", "Neon sent a list in a form that is not known. Try again later."));
            };
            let following = text(&answer["pagination"], next).to_owned();
            let last = page.is_empty();
            rows.extend(page);
            // The cursor of the last page is the same again, or missing.
            if last || following.is_empty() || !seen.insert(following.clone()) {
                break;
            }
            cursor = following;
        }
        Ok(rows)
    }

    async fn load_projects(&self, screen: &mut Value) -> Result<(), Fault> {
        let all = self.all("/projects", "projects", "cursor").await?;
        screen["rows"] = all
            .iter()
            .filter(|project| !text(project, "id").is_empty())
            .map(|p| json!({
                "id": p["id"], "name": ui::clean_line(text(p, "name"), 300), "region": p["region_id"], "size": size(&p["synthetic_storage_size"]),
                "version": kit::id(&p["pg_version"]), "replication": p["settings"]["enable_logical_replication"] == true,
            }))
            .collect();
        Ok(())
    }

    async fn delete_project(&self, ctx: &ExtensionContext, project: &Value) -> Result<After, Fault> {
        let (id, name) = (text(project, "id"), text(project, "name"));
        let message = format!("“{name}” is deleted with all its branches, databases and data. This cannot be undone.\n\nID: {id}\nRegion: {}\nStorage: {}", text(project, "region"), text(project, "size"));
        if !kit::confirm(ctx, "Permanently Delete This Neon Project?", &message, "Delete Project").await? {
            return Ok(After::Stay);
        }
        self.change(Method::DELETE, &format!("/projects/{}", encode(id)), None).await?;
        changed("Project Deleted", name)
    }

    async fn create_key(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let name = kit::given(payload, "key_name").to_owned();
        if name.is_empty() {
            return Err(kit::invalid(screen, payload, &[("key_name", "The item is required".into())]));
        }
        kit::typed(screen, payload);
        let answer = self.change(Method::POST, "/api_keys", Some(json!({"key_name": name}))).await?;
        let key = text(&answer, "key");
        if key.is_empty() {
            return Err(Fault::titled("Unreadable Answer", "Neon may have created the key, but sent none back. Look at the list; revoke the new key if it is there."));
        }
        // The key is on the clipboard and in no view, store or message. Neon shows it only this once.
        let copied = ctx.host("host.clipboard.write", json!({"text": key})).await.and_then(|reply| ui::checked(reply, "not copied"));
        if copied.is_err() {
            return Err(Fault::titled("Key Created but Not Copied", format!("The clipboard could not be written, and Neon shows a key only once. Revoke “{name}” in the list and create another one.")));
        }
        done("API Key Created", format!("“{name}” is on the clipboard. Neon shows it only this once, so save it now."))
    }

    async fn update_project(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let name = kit::given(payload, "name").to_owned();
        if name.is_empty() {
            return Err(kit::invalid(screen, payload, &[("name", "The item is required".into())]));
        }
        kit::typed(screen, payload);
        let project = &screen["project"];
        let (before, wanted) = (project["replication"] == true, kit::ticked(payload, "enable_logical_replication"));
        let mut body = json!({"name": name});
        if wanted != before {
            if wanted {
                let message = format!("In the project “{}” this restarts all computes, which drops their open connections, and sets wal_level to logical. It cannot be turned off again.\n\nID: {}", text(project, "name"), text(project, "id"));
                if !kit::confirm(ctx, "Enable Logical Replication?", &message, "Enable").await? {
                    return Ok(After::Stay);
                }
            }
            body = json!({"name": name, "settings": {"enable_logical_replication": wanted}});
        }
        self.change(Method::PATCH, &format!("/projects/{}", encode(text(project, "id"))), Some(json!({"project": body}))).await?;
        done("Project Updated", name)
    }

    async fn create_project(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let version = kit::given(payload, "pg_version").parse::<u32>().map_err(|_| "Choose a Postgres version")?;
        let (name, region) = (kit::given(payload, "name"), kit::given(payload, "region_id"));
        let mut project = vec![("pg_version", json!(version)), ("name", json!(name)), ("region_id", json!(region))];
        // Neon chooses a name or region that is not given.
        project.retain(|(_, value)| value != "");
        let project: serde_json::Map<String, Value> = project.into_iter().map(|(name, value)| (name.to_owned(), value)).collect();
        // The answer also holds the password of the new database. It is not kept.
        let answer = self.change(Method::POST, "/projects", Some(json!({"project": project}))).await?;
        done("Project Created", ui::clean_line(text(&answer["project"], "name"), 200))
    }

    async fn update_database(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let fields = ["name", "owner_name"];
        let missing: Vec<(&str, String)> = fields.into_iter().filter(|id| kit::given(payload, id).is_empty()).map(|id| (id, "The item is required".to_owned())).collect();
        if !missing.is_empty() {
            return Err(kit::invalid(screen, payload, &missing));
        }
        kit::typed(screen, payload);
        let (name, owner) = (kit::given(payload, "name").to_owned(), kit::given(payload, "owner_name"));
        let path = format!("{}/databases/{}", branch_path(screen), encode(text(&screen["database"], "name")));
        self.change(Method::PATCH, &path, Some(json!({"database": {"name": name, "owner_name": owner}}))).await?;
        done("Database Updated", name)
    }
}

fn branch_path(screen: &Value) -> String {
    format!("/projects/{}/branches/{}", encode(text(screen, "project")), encode(text(screen, "branch")))
}

fn branch_site(screen: &Value, page: &str) -> String {
    format!("{SITE}/projects/{}/branches/{}/{page}", encode(text(screen, "project")), encode(text(screen, "branch")))
}

fn draw_keys(screen: &Value, view: &mut View) -> Page {
    let (found, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |key| format!("{} {}", text(key, "name"), text(key, "by")));
    let mut rows = vec![];
    for key in found {
        let mut actions = vec![];
        kit::link(view, &mut actions, "Open in Neon", KEYS.1);
        actions.push(view.action("Create API Key", "push", json!({"kind": "new-key"})));
        kit::key(view, &["cmd"], "n");
        actions.push(kit::refresh(view));
        actions.push(kit::danger(view, "Revoke API Key", "revoke", key.clone()));
        let made = match (text(key, "by"), text(key, "created")) {
            ("", created) => created.to_owned(),
            (by, created) => format!("By {by} on {created}"),
        };
        let used = if text(key, "used").is_empty() { "never" } else { text(key, "used") };
        let accessories = vec![note(made), note(format!("Last used: {used}"))];
        rows.push(Row { id: &key["id"].to_string(), title: text(key, "name"), icon: kit::icon("⚿", "yellow"), accessories, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let ids = [view.action("Create API Key", "push", json!({"kind": "new-key"})), kit::refresh(view)];
        rows.push(kit::nothing(screen, "No API Keys", "Press Enter to create one.", &ids));
    }
    Page::new("Neon API Keys", kit::searchable(screen, "Search API keys", hidden, rows))
}

fn draw_projects(screen: &Value, view: &mut View) -> Page {
    let (found, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |p| format!("{} {} {}", text(p, "name"), text(p, "region"), text(p, "id")));
    let mut rows = vec![];
    for project in found {
        let id = text(project, "id");
        let mut actions = vec![
            view.action("View Project Branches", "push", kit::listing("branches", json!({"project": id}))),
            view.action("Monitoring", "push", kit::listing("operations", json!({"project": id}))),
            view.action("Update Project", "push", json!({"kind": "edit-project", "project": project})),
        ];
        kit::key(view, &["cmd"], "e");
        actions.push(view.action("Create Project", "push", json!({"kind": "new-project"})));
        kit::key(view, &["cmd"], "n");
        kit::link(view, &mut actions, "Open in Neon", &format!("{SITE}/projects/{}", encode(id)));
        actions.push(kit::refresh(view));
        actions.push(kit::danger(view, "Delete Project", "delete-project", project.clone()));
        let accessories = vec![note(text(project, "size")), note(format!("Postgres {}", text(project, "version")))];
        rows.push(Row { id, title: text(project, "name"), subtitle: text(project, "region"), icon: kit::icon("❏", "green"), accessories, actions }.build());
    }
    if rows.is_empty() {
        let ids = [view.action("Create Project", "push", json!({"kind": "new-project"})), kit::refresh(view)];
        rows.push(kit::nothing(screen, "No Projects", "Press Enter to create one. If your projects belong to an organization, use an API key of that organization.", &ids));
    }
    Page::new("Neon Projects", kit::searchable(screen, "Search projects", hidden, rows))
}

fn draw_branches(screen: &Value, view: &mut View) -> Page {
    let (found, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |b| text(b, "name").to_owned());
    let mut rows = vec![];
    for branch in found {
        let of = json!({"project": screen["project"], "branch": branch["id"]});
        let actions = vec![
            view.action("View Roles & Databases", "push", kit::listing("roles", of.clone())),
            view.action("View Compute Endpoints", "push", kit::listing("computes", of)),
            kit::refresh(view),
        ];
        let mut accessories = vec![note(size(&branch["logical_size"]))];
        if branch["current_state"] == "ready" {
            accessories.insert(0, tag("IDLE", "secondary-text"));
        }
        let subtitle = if branch["default"] == true { "DEFAULT" } else { "" };
        rows.push(Row { id: text(branch, "id"), title: text(branch, "name"), subtitle, icon: kit::icon("⑂", "green"), accessories, actions }.build());
    }
    if rows.is_empty() {
        let ids = [kit::refresh(view)];
        rows.push(kit::nothing(screen, "No Branches", "This project has no branches.", &ids));
    }
    Page::new("Branches", kit::searchable(screen, "Search branches", hidden, rows))
}

fn draw_operations(screen: &Value, view: &mut View) -> Page {
    let (found, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |o| format!("{} {} {}", text(o, "action"), text(o, "endpoint_id"), text(o, "status")));
    let mut rows = vec![];
    for operation in found {
        let actions = vec![kit::refresh(view)];
        let accessories = vec![note(format!("Duration: {} ms", operation["total_duration_ms"].as_u64().unwrap_or(0))), note(when(&operation["updated_at"]))];
        rows.push(Row { id: text(operation, "id"), title: text(operation, "action"), subtitle: text(operation, "endpoint_id"), accessories, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let ids = [kit::refresh(view)];
        rows.push(kit::nothing(screen, "No Operations", "Neon has not done anything in this project lately.", &ids));
    }
    Page::new("Monitoring", kit::searchable(screen, "Search operations", hidden, rows))
}

fn draw_roles(screen: &Value, view: &mut View) -> Page {
    let everything = kit::array(&screen["roles"]).iter().map(|role| ("Roles", role)).chain(kit::array(&screen["databases"]).iter().map(|database| ("Databases", database)));
    let (found, hidden) = kit::window(screen, everything, |(_, entry)| text(entry, "name").to_owned());
    let site = branch_site(screen, "roles_and_databases");
    let mut rows = vec![];
    for (heading, entry) in found {
        let name = text(entry, "name");
        let role = heading == "Roles";
        let mut actions = vec![];
        if !role {
            let of = |kind: &str| json!({"kind": kind, "project": screen["project"], "branch": screen["branch"], "database": entry});
            actions.push(view.action("View Schema", "push", of("schema")));
            actions.push(view.action("Update Database", "push", of("edit-database")));
        }
        kit::link(view, &mut actions, "Open in Neon", &site);
        actions.push(kit::refresh(view));
        let accessories = match (role, entry["protected"] == true) {
            (false, _) => vec![note(format!("Owner: {}", text(entry, "owner_name")))],
            (true, true) => vec![tag("Protected", "green")],
            (true, false) => vec![tag("Unprotected", "secondary-text")],
        };
        let icon = if role { kit::icon("●", "blue") } else { kit::icon("▤", "green") };
        rows.push((heading.to_owned(), Row { id: &format!("{heading}-{name}"), title: name, icon, accessories, actions, ..Row::default() }.build()));
    }
    let mut children = kit::sections(rows);
    if children.is_empty() {
        let ids = [kit::refresh(view)];
        children.push(kit::nothing(screen, "No Roles or Databases", "This branch has none.", &ids));
    }
    Page::new("Roles & Databases", kit::searchable(screen, "Search roles and databases", hidden, children))
}

fn draw_computes(screen: &Value, view: &mut View) -> Page {
    let (found, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |e| text(e, "id").to_owned());
    let mut rows = vec![];
    for endpoint in found {
        let actions = vec![kit::copy(view, "Copy ID", text(endpoint, "id"), "Copied ID"), kit::refresh(view)];
        let active = when(&endpoint["last_active"]);
        let accessories = vec![note(units(&endpoint["autoscaling_limit_max_cu"])), note(format!("Last active: {}", if active.is_empty() { "never" } else { &active }))];
        rows.push(Row { id: text(endpoint, "id"), title: text(endpoint, "id"), icon: kit::icon("▦", "blue"), accessories, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let ids = [kit::refresh(view)];
        rows.push(kit::nothing(screen, "No Compute Endpoints", "This branch has none.", &ids));
    }
    Page::new("Compute Endpoints", kit::searchable(screen, "Search compute endpoints", hidden, rows))
}

fn draw_schema(screen: &Value, view: &mut View) -> Page {
    let (name, sql) = (text(&screen["database"], "name"), text(screen, "sql"));
    let shown = ui::bounded(sql, 300_000);
    let mut markdown = if sql.trim().is_empty() { "This database has no tables or other objects.".into() } else { kit::fenced("sql", &shown) };
    if shown.len() < sql.len() {
        markdown.push_str("\n\nThe schema is longer than can be shown. Copy it to see all of it.");
    }
    let mut actions = vec![];
    kit::link(view, &mut actions, "Open in Neon", &branch_site(screen, "tables"));
    if !sql.is_empty() {
        actions.push(kit::copy(view, "Copy Schema", sql, "Copied Schema"));
    }
    actions.push(kit::refresh(view));
    Page::new(format!("Schema of {name}"), kit::detail(&markdown, vec![fact("Database", name), fact("Owner", text(&screen["database"], "owner_name"))], actions))
}

fn draw_form(screen: &Value, view: &mut View) -> Page {
    let input = |id: &str, title: &str, value: &Value, hint: &str| kit::field("TextField", id, title, screen, json!(value.as_str().unwrap_or_default()), json!({"placeholder": hint}));
    match text(screen, "kind") {
        "new-key" => {
            let fields = vec![input("key_name", "Key Name", &Value::Null, "mykey"), kit::describe("", "Neon shows a new key only once. It is copied to the clipboard and kept nowhere else.")];
            Page::new("Create API Key", kit::form(fields, vec![view.submit("Create", "create-key", Value::Null)]))
        }
        "edit-project" => {
            let project = &screen["project"];
            let replication = json!({"label": "Logical Replication", "info": "Sends data changes from Neon to other services."});
            let fields = vec![
                kit::describe("Project ID", text(project, "id")),
                input("name", "Project Name", &project["name"], text(project, "name")),
                kit::field("Checkbox", "enable_logical_replication", "", screen, project["replication"].clone(), replication),
                kit::describe("", "Turning logical replication on restarts all computes, drops open connections, sets wal_level to logical and cannot be undone."),
            ];
            Page::new("Update Project", kit::form(fields, vec![view.submit("Update Project", "update-project", Value::Null)]))
        }
        "new-project" => {
            let regions = kit::array(&screen["regions"]);
            let options: Vec<Value> = regions.iter().map(|r| json!([r["region_id"], format!("{} · {}", cloud(text(r, "region_id")), text(r, "name"))])).collect();
            let usual = regions.iter().find(|r| r["default"] == true).map_or(Value::Null, |r| r["region_id"].clone());
            let fields = vec![
                input("name", "Project Name", &Value::Null, "Name of the app or customer"),
                kit::field("Dropdown", "pg_version", "Postgres Version", screen, json!("17"), json!({"options": VERSIONS})),
                kit::field("Dropdown", "region_id", "Region", screen, usual, json!({"options": options, "info": "Choose the one closest to your application."})),
            ];
            Page::new("Create Project", kit::form(fields, vec![view.submit("Create Project", "create-project", Value::Null)]))
        }
        _ => {
            let database = &screen["database"];
            let fields = vec![
                kit::describe("Database ID", &kit::id(&database["id"])),
                input("name", "Name", &database["name"], text(database, "name")),
                input("owner_name", "Owner Name", &database["owner_name"], text(database, "owner_name")),
            ];
            Page::new("Update Database", kit::form(fields, vec![view.submit("Update Database", "update-database", Value::Null)]))
        }
    }
}

impl App for Neon {
    fn home(&self, payload: &Value) -> Value {
        kit::listing(text(payload, "home"), Value::Null)
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let project = format!("/projects/{}", encode(text(screen, "project")));
        let clean = |mut entries: Value| match entries.take() {
            Value::Array(rows) => Ok(Value::Array(rows)),
            _ => Err(Fault::titled("Unreadable Answer", "Neon sent a list in a form that is not known. Try again later.")),
        };
        match text(screen, "kind") {
            "keys" => {
                let all = clean(self.read(&format!("{API}/api_keys")).await?)?;
                screen["rows"] = kit::array(&all)
                    .iter()
                    .filter(|key| key["id"].is_u64())
                    .map(|key| json!({"id": key["id"], "name": ui::clean_line(text(key, "name"), 300), "by": ui::clean_line(text(&key["created_by"], "name"), 200), "created": when(&key["created_at"]), "used": when(&key["last_used_at"])}))
                    .collect();
            }
            "projects" => self.load_projects(screen).await?,
            "branches" => screen["rows"] = json!(self.all(&format!("{project}/branches"), "branches", "next").await?),
            "operations" => screen["rows"] = json!(self.all(&format!("{project}/operations"), "operations", "cursor").await?),
            "roles" => {
                let path = format!("{API}{}", branch_path(screen));
                let (roles, databases) = (format!("{path}/roles"), format!("{path}/databases"));
                let (roles, databases) = tokio::try_join!(self.read(&roles), self.read(&databases))?;
                // A role can carry its password, which is not needed here.
                let roles = clean(roles["roles"].clone())?;
                screen["roles"] = kit::array(&roles).iter().map(|role| json!({"name": role["name"], "protected": role["protected"]})).collect();
                screen["databases"] = clean(databases["databases"].clone())?;
            }
            "computes" => screen["rows"] = clean(self.read(&format!("{API}{}/endpoints", branch_path(screen))).await?["endpoints"].clone())?,
            "schema" => {
                let address = kit::address(&format!("{API}{}/schema", branch_path(screen)), &[("db_name", text(&screen["database"], "name"))]);
                screen["sql"] = json!(ui::bounded(text(&self.read(&address).await?, "sql"), 1024 * 1024));
            }
            "new-project" => screen["regions"] = clean(self.read(&format!("{API}/regions")).await?["regions"].clone())?,
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "keys" => draw_keys(screen, view),
            "projects" => draw_projects(screen, view),
            "branches" => draw_branches(screen, view),
            "operations" => draw_operations(screen, view),
            "roles" => draw_roles(screen, view),
            "computes" => draw_computes(screen, view),
            "schema" => draw_schema(screen, view),
            _ => draw_form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "revoke" => {
                let name = text(&data, "name");
                let message = format!("Every request that uses the key “{name}” is refused from then on. This cannot be undone.\n\nID: {}\nCreated: {}", data["id"], text(&data, "created"));
                if !kit::confirm(ctx, "Revoke This API Key?", &message, "Revoke").await? {
                    return Ok(After::Stay);
                }
                self.change(Method::DELETE, &format!("/api_keys/{}", data["id"].as_u64().ok_or("This key has no usable ID")?), None).await?;
                changed("API Key Revoked", name)
            }
            "create-key" => self.create_key(ctx, payload, screen).await,
            "delete-project" => self.delete_project(ctx, &data).await,
            "update-project" => self.update_project(ctx, payload, screen).await,
            "create-project" => self.create_project(payload, screen).await,
            "update-database" => self.update_database(payload, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Neon { key: text(&payload["preferences"], "api_key").trim().to_owned() };
    let home = if command == "list-api-keys" { "keys" } else { "projects" };
    kit::serve(&app, ctx, op, &kit::with(payload.clone(), json!({"home": home})), state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_have_two_decimals() {
        let of = |bytes: u64| size(&json!(bytes));
        assert_eq!([of(0), of(1), of(29_630_000), of(1_005_000), of(u64::MAX)], ["", "0.00 MB", "29.63 MB", "1.01 MB", "18446744073709.55 MB"]);
        assert_eq!((size(&Value::Null), units(&json!(0.25)), units(&json!(2)), cloud("azure-eastus2"), cloud("aws-eu-central-1")), (String::new(), "0.25 CU".into(), "2 CU".into(), "Azure".into(), "AWS".into()));
    }

    #[test]
    fn names_from_the_service_cannot_change_an_address() {
        let screen = json!({"project": "a/../b?", "branch": "br 1"});
        assert_eq!(branch_path(&screen), "/projects/a%2F..%2Fb%3F/branches/br%201");
    }
}
