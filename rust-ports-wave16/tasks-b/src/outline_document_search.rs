//! Search in one or more Outline wikis. Their addresses and API keys are kept in the vault.
use crate::kit::{self, text, After, App, Fault, Page, Row, Service, View};
use crate::vault;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "instances";
const KEYS: (&str, &str) = ("How to Get an API Key", "https://www.getoutline.com/developers#section/Authentication");

struct Outline<'a> {
    command: &'a str,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Outline { command }, ctx, op, payload, state).await
}

/// The saved instances with their keys. The keys must not get into a screen.
async fn instances(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    Ok(kit::array(&vault::load(ctx, STORE).await?["rows"]).to_vec())
}

async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Vec<Value>) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    vault::update(ctx, STORE, move |saved| {
        let mut rows = kit::array(&saved["rows"]).to_vec();
        edit(&mut rows)?;
        rows.sort_by_key(|row| text(row, "name").to_lowercase());
        *saved = json!({"rows": rows});
        Ok(())
    })
    .await
}

fn without_key(instance: &Value) -> Value {
    json!({"id": instance["id"], "name": instance["name"], "url": instance["url"]})
}

async fn ask(instance: &Value, method: &str, body: &Value) -> Result<Value, Fault> {
    let key = text(instance, "apiKey");
    let service = Service::new("Authorization", format!("Bearer {key}"), key).allow_http();
    let url = format!("{}/api/{method}", text(instance, "url"));
    service.ask(&url, body).await.map(|answer| answer["data"].clone()).map_err(|fault| {
        // This extension has no settings: the key is part of the instance.
        let message = match fault.status {
            401 | 403 => "Outline does not accept the API key. Edit the instance in Manage Instances and paste a new key.".to_owned(),
            _ => fault.message,
        };
        Fault { message, settings: false, ..fault }
    })
}

/// The address of a document, which Outline gives without the host.
fn address(site: &str, document: &Value) -> String {
    match text(document, "url") {
        path if path.starts_with('/') => format!("{site}{path}"),
        _ => format!("{site}/doc/{}", kit::part(&kit::id(&document["id"]))),
    }
}

fn found(instance: &Value, answer: &Value) -> Result<Vec<Value>, Fault> {
    let rows = kit::listed(answer, "")?;
    let site = text(instance, "url");
    Ok(rows
        .iter()
        .map(|row| &row["document"])
        .filter(|document| document["id"].is_string())
        .map(|d| {
            json!({
                "id": d["id"], "title": kit::short(text(d, "title")), "text": ui::bounded(text(d, "text"), 12_000), "url": address(site, d),
                "sign": d["emoji"].as_str().or(d["icon"].as_str()).filter(|s| !s.is_empty() && !s.is_ascii()),
                "collection": d["collectionId"], "author": text(&d["createdBy"], "name"),
                "people": kit::array(&d["collaboratorIds"]).len(), "created": d["createdAt"], "updated": d["updatedAt"],
            })
        })
        .collect())
}

async fn search(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let all = instances(ctx).await?;
    screen["instances"] = all.iter().map(without_key).collect();
    screen["groups"] = json!([]);
    let query = text(screen, "query").trim().to_owned();
    if query.is_empty() {
        return Ok(());
    }
    let only = text(screen, "only").to_owned();
    let chosen: Vec<Value> = all.iter().filter(|i| only.is_empty() || i["id"] == only.as_str()).cloned().collect();
    let jobs = chosen.iter().cloned().map(|instance| {
        let body = json!({"query": query, "limit": 50});
        async move { found(&instance, &ask(&instance, "documents.search", &body).await?) }
    });
    let answers = kit::all(jobs.collect()).await;
    if let (Some(Err(fault)), true) = (answers.first(), answers.iter().all(Result::is_err)) {
        return Err(Fault { title: format!("{}: No Answer", text(&chosen[0], "name")), ..fault.clone() });
    }
    let mut groups = vec![];
    for (instance, answer) in chosen.iter().zip(answers) {
        let mut group = without_key(instance);
        match answer {
            Ok(rows) => {
                name_collections(instance, &rows, screen).await;
                group["rows"] = json!(rows);
            }
            Err(fault) => group["fault"] = json!(fault.message),
        }
        groups.push(group);
    }
    screen["groups"] = json!(groups);
    Ok(())
}

/// Learns the names of collections that are not known yet. Without them only a label is missing.
async fn name_collections(instance: &Value, rows: &[Value], screen: &mut Value) {
    let mut unknown: Vec<String> = rows.iter().filter_map(|row| row["collection"].as_str()).filter(|id| screen["collections"][*id].is_null()).map(str::to_owned).collect();
    unknown.sort();
    unknown.dedup();
    let jobs = unknown.iter().cloned().map(|id| {
        let instance = instance.clone();
        async move { ask(&instance, "collections.info", &json!({"id": id})).await }
    });
    for (id, answer) in unknown.iter().zip(kit::all(jobs.collect()).await) {
        if screen["collections"].is_null() {
            screen["collections"] = json!({});
        }
        screen["collections"][id] = json!(answer.map(|c| kit::short(text(&c, "name"))).unwrap_or_default());
    }
}

impl App for Outline<'_> {
    fn home(&self, _: &Value) -> Value {
        match self.command {
            "search-outline-documents" => json!({"kind": "search", "server": true}),
            _ => json!({"kind": "manage"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "search" => search(ctx, screen).await?,
            "manage" => {
                let all = instances(ctx).await?;
                let jobs = all.iter().cloned().map(|instance| async move { ask(&instance, "auth.info", &json!({})).await });
                let mut rows = vec![];
                for (instance, answer) in all.iter().zip(kit::all(jobs.collect()).await) {
                    let mut row = without_key(instance);
                    match answer {
                        Ok(info) => row["user"] = json!(kit::short(text(&info["user"], "name"))),
                        Err(fault) => row["fault"] = json!(fault.message),
                    }
                    rows.push(row);
                }
                screen["rows"] = json!(rows);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "manage" => manage(screen, view),
            "form" => form(screen, view),
            _ => results(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "save" => save(ctx, payload, screen).await,
            "remove" => {
                let title = format!("Remove “{}”?", ui::clean_line(text(&data, "name"), 100));
                if !kit::confirm(ctx, &title, "Its address and API key are deleted from this computer.", "Remove").await? {
                    return Ok(After::Stay);
                }
                let id = text(&data, "id").to_owned();
                change(ctx, move |rows| {
                    rows.retain(|row| row["id"] != id.as_str());
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Instance Removed".into(), String::new()))
            }
            "remove-all" => {
                if !kit::confirm(ctx, "Remove all instances?", "Their addresses and API keys are deleted from this computer.", "Remove All").await? {
                    return Ok(After::Stay);
                }
                vault::clear(ctx, STORE).await?;
                Ok(After::Changed("All Instances Removed".into(), String::new()))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

async fn save(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let known = instances(ctx).await?;
    let id = text(&screen["item"], "id").to_owned();
    let old = kit::found(&known, &id);
    let (name, key) = (ui::clean_line(kit::entry(payload, "name"), 100), kit::entry(payload, "apiKey"));
    let url = kit::base_url(kit::entry(payload, "url"));
    let mut wrong = vec![];
    if name.is_empty() {
        wrong.push(("name", "Enter a name"));
    } else if known.iter().any(|i| i["id"] != id.as_str() && text(i, "name").to_lowercase() == name.to_lowercase()) {
        wrong.push(("name", "Another instance has this name"));
    }
    if url.is_none() {
        wrong.push(("url", "Enter an address such as https://app.getoutline.com"));
    }
    // The saved key only goes to the server it was given for.
    let kept = old.filter(|old| url.as_deref() == old["url"].as_str()).map(|old| text(old, "apiKey"));
    let key = if key.is_empty() { kept.unwrap_or_default() } else { key };
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic()) {
        wrong.push(("apiKey", "Paste the API key"));
    }
    let Some(url) = url.filter(|_| wrong.is_empty()) else {
        let wrong: Vec<(&str, String)> = wrong.into_iter().map(|(field, error)| (field, error.to_owned())).collect();
        return Err(kit::invalid(screen, payload, &wrong));
    };
    let id = if id.is_empty() { kit::new_id()? } else { id };
    let instance = json!({"id": id, "name": name, "url": url, "apiKey": key});
    match ask(&instance, "auth.info", &json!({})).await {
        Ok(info) if info["user"].is_object() => {}
        Ok(_) => return Err(kit::invalid(screen, payload, &[("url", "There is no Outline at this address".into())])),
        Err(Fault { status: 401 | 403, .. }) => return Err(kit::invalid(screen, payload, &[("apiKey", "Outline does not accept this key".into())])),
        Err(fault) => return Err(kit::invalid(screen, payload, &[("url", fault.message)])),
    }
    change(ctx, move |rows| {
        rows.retain(|row| row["id"] != instance["id"]);
        rows.push(instance);
        Ok(())
    })
    .await?;
    Ok(After::Done("Instance Saved".into(), name))
}

fn results(screen: &Value, view: &mut View) -> Page {
    let manage = view.action("Manage Instances", "push", json!({"kind": "manage"}));
    let instances = kit::array(&screen["instances"]);
    let mut sections = vec![];
    for group in kit::array(&screen["groups"]) {
        let mut rows = vec![];
        if let Some(fault) = group["fault"].as_str() {
            let refresh = kit::refresh(view);
            let id = format!("fault-{}", text(group, "id"));
            let mut item = Row { id: &id, title: "Could not be searched", icon: kit::icon("warning", "orange"), actions: vec![refresh, manage.clone()], ..Row::default() }.build();
            kit::aside(&mut item, &ui::escape_markdown(fault), &[]);
            rows.push(item);
        }
        for document in kit::array(&group["rows"]) {
            let url = text(document, "url");
            let id = format!("{}-{}", text(group, "id"), text(document, "id"));
            let mut item = Row {
                id: &id,
                title: text(document, "title"),
                icon: document["sign"].as_str().map_or_else(|| kit::icon("document", "secondarytext"), |sign| json!({"source": sign})),
                accessories: vec![kit::note(kit::count(document["people"].as_u64().unwrap_or_default() as usize, "author"))],
                actions: vec![view.action("Open Document", "open", url), kit::copy(view, "Copy Link", url, "Link copied"), manage.clone()],
                ..Row::default()
            }
            .build();
            let collection = document["collection"].as_str().map(|id| text(&screen["collections"], id)).unwrap_or_default();
            let facts = [
                ("Collection", collection.to_owned()),
                ("Author", text(document, "author").to_owned()),
                ("Created", kit::stamp(text(document, "created"))),
                ("Changed", kit::stamp(text(document, "updated"))),
            ];
            kit::aside(&mut item, text(document, "text"), &facts);
            rows.push(item);
        }
        if !rows.is_empty() {
            sections.push(ui::section(text(group, "name"), rows));
        }
    }
    let shown = !sections.is_empty();
    let (title, message) = match (instances.is_empty(), text(screen, "query").trim().is_empty()) {
        (true, _) => ("No Outline Instance", "Add the address of your Outline and an API key first."),
        (_, true) => ("Search Outline", "Type what you look for."),
        _ => ("No Documents Found", "Try other words."),
    };
    let first = if instances.is_empty() { view.action("Add Instance", "push", json!({"kind": "form"})) } else { manage };
    let mut props = kit::searched("Search documents", &Value::Null);
    props["isShowingDetail"] = json!(shown);
    let mut root = kit::list(kit::rows_or(sections, title, message, &[first]), props);
    if instances.len() > 1 {
        let mut options = vec![("", "All Instances")];
        options.extend(instances.iter().map(|i| (text(i, "id"), text(i, "name"))));
        root["props"]["searchBarAccessory"] = kit::choice(view, "Instance", "only", text(screen, "only"), true, &options);
    }
    Page::new("Search Outline", root)
}

fn manage(screen: &Value, view: &mut View) -> Page {
    let add = view.action("Add Instance", "push", json!({"kind": "form"}));
    kit::key(view, "n");
    let mut rows = vec![];
    for instance in kit::array(&screen["rows"]) {
        let (id, name, url, fault) = (text(instance, "id"), text(instance, "name"), text(instance, "url"), text(instance, "fault"));
        let actions = vec![
            view.action("Edit Instance", "push", json!({"kind": "form", "item": without_key(instance)})),
            view.action("Open Outline", "open", url),
            add.clone(),
            kit::refresh(view),
            kit::danger(view, "Remove Instance", "remove", json!({"id": id, "name": name})),
            kit::danger(view, "Remove All Instances", "remove-all", Value::Null),
        ];
        let subtitle = if fault.is_empty() { url } else { fault };
        let state = if fault.is_empty() { kit::note(text(instance, "user")) } else { kit::tag("Not working", "red") };
        rows.push(Row { id, title: name, subtitle, icon: kit::icon("book", "secondarytext"), accessories: vec![state], actions, ..Row::default() }.build());
    }
    let rows = kit::rows_or(rows, "No Outline Instance", "Add the address of your Outline and an API key.", &[add]);
    Page::new("Outline Instances", kit::list(rows, json!({"searchBarPlaceholder": "Search instances"})))
}

fn form(screen: &Value, view: &mut View) -> Page {
    let item = &screen["item"];
    let new = item["id"].is_null();
    let actions = vec![view.submit("Save Instance", "save", Value::Null), view.action(KEYS.0, "open", KEYS.1)];
    let site = if new { "https://app.getoutline.com" } else { text(item, "url") };
    let hint = if new { "ol_api_…" } else { "Empty: keep the saved key" };
    let fields = vec![
        kit::field("TextField", "name", "Name", screen, json!(text(item, "name")), json!({"required": true, "placeholder": "Work"})),
        kit::field("TextField", "url", "Address", screen, json!(site), json!({"required": true, "placeholder": "https://app.getoutline.com"})),
        kit::field("PasswordField", "apiKey", "API Key", screen, json!(""), json!({"placeholder": hint, "required": new})),
    ];
    Page::new(if new { "Add Instance" } else { "Edit Instance" }, kit::form(fields, actions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_link_to_their_instance() {
        let instance = json!({"id": "i", "name": "Дом", "url": "https://wiki.example/x", "apiKey": "s3"});
        let answer = json!([{"document": {"id": "a", "title": "Кофе ☕", "url": "/doc/coffee-1", "emoji": "☕"}}, {"document": {"id": "b/c", "icon": "beaker"}}, {"odd": 1}]);
        let rows = found(&instance, &answer).unwrap();
        assert_eq!((text(&rows[0], "url"), text(&rows[0], "sign")), ("https://wiki.example/x/doc/coffee-1", "☕"));
        assert_eq!((text(&rows[1], "url"), &rows[1]["sign"]), ("https://wiki.example/x/doc/b%2Fc", &Value::Null));
        assert_eq!(rows.len(), 2);
        assert!(found(&instance, &json!({"x": 1})).is_err());
        assert!(!without_key(&instance).to_string().contains("s3"));
    }
}
