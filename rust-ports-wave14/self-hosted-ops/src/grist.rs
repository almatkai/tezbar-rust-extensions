//! Grist: from organizations down to the records of a table.
use crate::{
    api::{self, segment, Api},
    kit::{self, array, id, show, stamp, text, After, App, Fault, Page, Row, View},
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const NAME: &str = "Grist";
/// Records fetched from one table.
const RECORDS: usize = 500;
/// The longest text of one field that is kept for the view.
const CELL: usize = 1_000;

fn connect(preferences: &Value) -> Result<Api, Fault> {
    let base = api::address(text(preferences, "grist_url"), NAME)?;
    let key = api::key(preferences, "api_key", NAME, "API key")?;
    Ok(Api::new(NAME, base, "Authorization", key))
}

struct Grist {
    api: Result<Api, Fault>,
}

/// Reference and choice lists arrive as `["L", a, b]`, dates as `["D", seconds, zone]`.
fn cell(value: &Value) -> String {
    let Some(list) = value.as_array() else {
        return if value.is_object() { value.to_string() } else { show(value) };
    };
    match (list.first().and_then(Value::as_str), list.get(1).and_then(Value::as_f64)) {
        (Some("D" | "d"), Some(seconds)) => kit::moment(seconds),
        (Some(code), _) if code.len() == 1 => list.iter().skip(1).map(cell).filter(|c| !c.is_empty()).collect::<Vec<_>>().join(", "),
        _ => value.to_string(),
    }
}

/// Field names and values, cut to what a panel can show.
fn slim(row: &Value) -> Value {
    let fields: Vec<Value> = row["fields"]
        .as_object()
        .into_iter()
        .flatten()
        .take(200)
        .map(|(name, value)| json!([name, ui::clean_line(&cell(value), CELL)]))
        .collect();
    json!({"id": id(&row["id"]), "fields": fields})
}

/// The first field that says something, as a title for a record.
fn headline(record: &Value) -> &str {
    array(&record["fields"])
        .iter()
        .filter(|f| f[0].as_str().is_some_and(|name| name != "manualSort" && !name.starts_with("gristHelper_")))
        .filter_map(|f| f[1].as_str())
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}

fn may_edit(access: &str) -> bool {
    access != "viewers"
}

impl Grist {
    fn open(&self, view: &mut View, path: &str) -> String {
        let base = self.api.as_ref().map(|api| api.page(path)).unwrap_or_default();
        let action = view.action("Open in Grist", "open", base);
        kit::key(view, "o");
        action
    }

    fn row(&self, screen: &Value, row: &Value, view: &mut View) -> Value {
        let key = id(&row["id"]);
        let name = text(row, "name");
        let mut accessories = vec![];
        let mut actions = vec![];
        let mut subtitle = "";
        let mut title = name;
        let mut icon = "building-16";
        match text(screen, "kind") {
            "" => {
                accessories = vec![kit::tag(text(row, "access"), "secondaryText"), kit::note(stamp(text(row, "createdAt")))];
                actions.push(view.action("Workspaces", "push",
                    json!({"kind": "workspaces", "id": key, "name": name, "domain": row["domain"], "access": row["access"]})));
                if let Some(domain) = row["domain"].as_str() {
                    actions.push(self.open(view, &format!("o/{}", segment(domain))));
                }
            }
            "workspaces" => {
                icon = "app-window-16";
                subtitle = text(row, "orgDomain");
                let documents = array(&row["docs"]).len();
                accessories = vec![
                    kit::tag(text(row, "access"), "secondaryText"),
                    kit::note(format!("{documents} document{}", if documents == 1 { "" } else { "s" })),
                ];
                let domain = row["orgDomain"].as_str().or(screen["domain"].as_str());
                actions.push(view.action("Documents", "push", json!({"kind": "documents", "name": name, "all": row["docs"]})));
                if may_edit(text(row, "access")) {
                    actions.push(view.action("Create Workspace", "push", new_workspace(screen)));
                    actions.push(kit::danger(view, "Delete Workspace", "delete", json!({"id": key, "name": name})));
                }
                let path = domain.map_or_else(|| format!("ws/{}", segment(&key)), |d| format!("o/{}/ws/{}", segment(d), segment(&key)));
                actions.push(self.open(view, &path));
            }
            "documents" => {
                icon = "document-16";
                accessories.push(kit::note(stamp(text(row, "updatedAt"))));
                actions.push(view.action("Tables", "push", json!({"kind": "tables", "doc": key, "name": name})));
                actions.push(self.open(view, &format!("{}/{}", segment(&key), segment(name))));
            }
            "tables" => {
                icon = "app-window-list-16";
                title = &key;
                let doc = text(screen, "doc");
                actions.push(view.action("Records", "push",
                    json!({"kind": "records", "doc": doc, "table": key, "document": screen["name"]})));
                actions.push(self.open(view, &format!("{}/{}/p/data", segment(doc), segment(text(screen, "name")))));
            }
            _ => {
                icon = "text-16";
                title = headline(row);
                if title.is_empty() {
                    title = "Record";
                }
                accessories.push(kit::note(format!("#{key}")));
                let lines: Vec<String> = array(&row["fields"]).iter().map(|f| format!("{}: {}", show(&f[0]), show(&f[1]))).collect();
                actions.push(kit::copy(view, "Copy Record", &lines.join("\n"), "Record copied"));
            }
        }
        actions.push(kit::refresh(view));
        let mut item = Row { id: &key, title, subtitle, icon: kit::icon(icon, "primaryText"), accessories, actions, ..Row::default() }.build();
        if matches!(text(screen, "kind"), "tables" | "records") {
            let fields: Vec<(&str, String)> =
                array(&row["fields"]).iter().map(|f| (f[0].as_str().unwrap_or_default(), show(&f[1]))).collect();
            kit::aside(&mut item, "", &fields);
        }
        item
    }
}

fn new_workspace(screen: &Value) -> Value {
    json!({"kind": "new-workspace", "id": screen["id"], "name": screen["name"]})
}

fn words(row: &Value) -> String {
    let mut words = format!("{} {} {}", text(row, "name"), text(row, "orgDomain"), id(&row["id"]));
    for field in array(&row["fields"]) {
        words.push(' ');
        words.push_str(field[1].as_str().unwrap_or_default());
    }
    words
}

impl App for Grist {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": ""})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        let doc = format!("api/docs/{}/tables", segment(text(screen, "doc")));
        let (rows, slimmed) = match text(screen, "kind") {
            "" => (api.get("api/orgs").await?, false),
            "workspaces" => (api.get(&format!("api/orgs/{}/workspaces", segment(text(screen, "id")))).await?, false),
            "documents" => (screen["all"].clone(), false),
            "tables" => (list(api.get(&doc).await?, "tables"), true),
            "records" => {
                let path = format!("{doc}/{}/records?limit={RECORDS}", segment(text(screen, "table")));
                // Records can hold long texts, so the usual limit is too small for them.
                let request = api.request(Method::GET, &path).limit(32 * 1024 * 1024).timeout(18);
                (list(api.read(request).await?, "records"), true)
            }
            _ => return Ok(()),
        };
        if !rows.is_array() && !rows.is_null() {
            return Err(Fault::titled("Unexpected Answer", "Grist did not send a list. Check the address in the settings."));
        }
        screen["rows"] = if slimmed { array(&rows).iter().map(slim).collect() } else { rows };
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let kind = text(screen, "kind");
        if kind == "new-workspace" {
            let name = kit::field("TextField", "name", "Name", screen, json!(""), json!({"required": true, "placeholder": "Marketing"}));
            let submit = view.submit("Create Workspace", "create", screen["id"].clone());
            return Page::new("Create Workspace", kit::form(vec![name], vec![submit]));
        }
        let window = kit::window(screen, array(&screen["rows"]), words);
        let rows: Vec<Value> = window.rows.iter().map(|row| self.row(screen, row, view)).collect();
        let name = text(screen, "name");
        let (title, search, empty) = match kind {
            "" => ("Organizations".to_owned(), "Search organizations", "This key can see no organization."),
            "workspaces" => (format!("Workspaces of {name}"), "Search workspaces", "This organization has no workspace yet."),
            "documents" => (format!("Documents in {name}"), "Search documents", "This workspace has no document yet."),
            "tables" => (format!("Tables of {name}"), "Search tables", "This document has no table."),
            _ => (format!("{} in {}", text(screen, "table"), text(screen, "document")), "Search records", "This table has no record."),
        };
        let total = array(&screen["rows"]).len();
        let heading = if kind == "records" && total >= RECORDS { format!("First {RECORDS} Records") } else { title.clone() };
        if window.is_empty() {
            let mut ids = vec![kit::refresh(view)];
            if kind == "workspaces" && may_edit(text(screen, "access")) {
                ids.insert(0, view.action("Create Workspace", "push", new_workspace(screen)));
            }
            let nothing = window.nothing("Nothing Here", empty, &ids);
            return Page::new(title, window.list(search, vec![nothing], json!({})));
        }
        let extra = if matches!(kind, "tables" | "records") { json!({"isShowingDetail": true}) } else { json!({}) };
        Page::new(title, window.list(search, vec![kit::section(&heading, window.total, rows)], extra))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        match verb {
            "create" => {
                let name = text(&payload["formValues"], "name").trim();
                if name.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("name", "Enter a name".into())]));
                }
                kit::typed(screen, payload);
                api.write(Method::POST, &format!("api/orgs/{}/workspaces", segment(&id(&data))), Some(json!({"name": name}))).await?;
                Ok(After::Done(format!("Created {name}"), String::new()))
            }
            "delete" => {
                let name = text(&data, "name");
                if !kit::confirm(ctx, &format!("Delete {name} and all its documents?"), "Grist moves the workspace to the trash.", "Delete").await? {
                    return Ok(After::Stay);
                }
                api.write(Method::DELETE, &format!("api/workspaces/{}", segment(text(&data, "id"))), None).await?;
                Ok(After::Changed(format!("Deleted {name}"), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn list(mut answer: Value, name: &str) -> Value {
    answer.get_mut(name).map(Value::take).unwrap_or_else(|| json!(false))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Grist { api: connect(&payload["preferences"]) }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_read_like_in_grist() {
        assert_eq!(cell(&json!(["L", "Красный", "Blue"])), "Красный, Blue");
        assert_eq!(cell(&json!(["L", 3, null])), "3");
        assert!(!cell(&json!(["D", 1_704_945_919, "UTC"])).contains("1704945919"));
        assert_eq!((cell(&json!(true)), cell(&json!(2.5)), cell(&Value::Null)), ("Yes".into(), "2.5".into(), String::new()));
        assert_eq!(cell(&json!([])), "[]");
    }

    #[test]
    fn records_are_cut_and_named_by_their_first_text() {
        let row = slim(&json!({"id": 7, "fields": {"A": "", "B": "я".repeat(5000), "manualSort": 1}}));
        assert_eq!(text(&row, "id"), "7");
        assert!(headline(&row).starts_with('я') && headline(&row).len() <= CELL);
        assert_eq!(headline(&slim(&json!({"id": 1, "fields": {"manualSort": 4}}))), "");
        assert_eq!(headline(&slim(&json!("x"))), "");
        assert!(words(&row).contains("яя"));
    }

    #[test]
    fn a_missing_list_is_not_an_empty_one() {
        assert_eq!(list(json!({"tables": []}), "tables"), json!([]));
        assert!(!list(json!({"error": "x"}), "tables").is_array());
        assert!(!list(json!(["x"]), "tables").is_null());
    }
}
