//! Phaseo: the catalogue of AI models. It changes rarely, so it is kept for an hour.
use crate::kit::{self, array, aside, copy, icon, note, show, text, After, App, Fault, Page, Row, View};
use chrono::Utc;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "catalogue";
const HOUR: i64 = 3600;
const PAGE: usize = 250;
const MAX_PAGES: usize = 8;

struct Phaseo {
    preferences: Value,
}

/// What the list needs of a model.
fn slim(model: &Value) -> Option<Value> {
    let id = kit::id(&model["id"]);
    if id.is_empty() {
        return None;
    }
    let owner = &model["organization"];
    let words = |list: &Value| array(list).iter().filter_map(Value::as_str).map(|s| ui::clean_line(s, 200)).take(40).collect::<Vec<_>>();
    let name = show(&model["name"]);
    let owner_id = kit::id(&owner["id"]);
    let owner_name = show(&owner["name"]);
    Some(json!({
        "name": if name.is_empty() { id.clone() } else { name },
        "id": id,
        "ownerName": if owner_name.is_empty() { owner_id.clone() } else { owner_name },
        "owner": owner_id,
        "color": show(&owner["color"]),
        "aliases": words(&model["aliases"]),
        "released": show(&model["lifecycle"]["released_at"]),
        "endpoints": words(&model["capabilities"]["endpoints"]),
    }))
}

fn matches(model: &Value, query: &str) -> bool {
    let has = |value: &Value| value.as_str().is_some_and(|s| s.to_lowercase().contains(query));
    query.is_empty()
        || ["name", "id", "owner", "ownerName"].iter().any(|key| has(&model[*key]))
        || ["aliases", "endpoints"].iter().any(|key| array(&model[*key]).iter().any(has))
}

fn arrange(models: &[Value], query: &str, sort: &str) -> Vec<Value> {
    let query = query.trim().to_lowercase();
    let mut rows: Vec<Value> = models.iter().filter(|m| matches(m, &query)).cloned().collect();
    let name = |m: &Value| text(m, "name").to_lowercase();
    match sort {
        "name" => rows.sort_by_cached_key(name),
        "organisation" => rows.sort_by_cached_key(|m| (text(m, "ownerName").to_lowercase(), name(m))),
        // Newest first; models without a date come last.
        _ => rows.sort_by_cached_key(|m| (std::cmp::Reverse(text(m, "released").to_owned()), name(m))),
    }
    rows
}

/// A colour the app can draw, or the plain one.
fn tint(color: &str) -> &str {
    let hex = color.strip_prefix('#').unwrap_or_default();
    if matches!(hex.len(), 3 | 6) && hex.chars().all(|c| c.is_ascii_hexdigit()) { color } else { "gray" }
}

fn day(raw: &str) -> String {
    raw.get(..10).unwrap_or(raw).to_owned()
}

impl Phaseo {
    fn base(&self) -> Result<String, Fault> {
        let url = text(&self.preferences, "apiUrl").trim().trim_end_matches('/');
        let url = if url.is_empty() { "https://api.phaseo.app/v1" } else { url };
        if web::safe_link(url).is_none() || !url.starts_with("https://") {
            return Err(Fault::setup("Check the API URL", "The API URL in the extension settings must be a full https:// address.", None));
        }
        Ok(url.into())
    }

    async fn download(&self) -> Result<Vec<Value>, Fault> {
        let (base, key) = (self.base()?, text(&self.preferences, "apiKey").trim());
        let mut models = vec![];
        for page in 0..MAX_PAGES {
            let url = format!("{base}/models?limit={PAGE}&offset={}", page * PAGE);
            let body = kit::fetch(|| web::Request::get(&url).bearer(key).limit(16 * 1024 * 1024).timeout(15)).await?;
            if body["ok"] == false {
                return Err(Fault::titled("Phaseo Refused the Request", show(&body["message"])));
            }
            let Some(rows) = body["models"].as_array() else {
                return Err("Phaseo sent an answer without models".into());
            };
            models.extend(rows.iter().filter_map(slim));
            let total = body["total"].as_u64().unwrap_or(0) as usize;
            if rows.len() < PAGE || (page + 1) * PAGE >= total {
                break;
            }
        }
        Ok(models)
    }
}

impl App for Phaseo {
    fn home(&self, _payload: &Value) -> Value {
        json!({"server": true, "query": "", "sort": "release_date", "seen": false})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(&self.preferences, "apiKey").trim().is_empty() {
            return Err(Fault::setup("Add Your Phaseo API Key", "Enter the key in the extension settings to browse the model catalogue.", None));
        }
        let base = self.base()?;
        let saved = sdk::read_store(ctx, STORE).await?;
        let age = Utc::now().timestamp() - saved["at"].as_i64().unwrap_or(0);
        let fresh = saved["base"] == base.as_str() && (0..HOUR).contains(&age);
        if screen["again"] == true || !fresh {
            let models = self.download().await?;
            screen["again"] = Value::Null;
            let entry = json!({"base": base, "at": Utc::now().timestamp(), "models": models});
            screen["all"] = entry["models"].clone();
            sdk::update_store(ctx, STORE, move |store| {
                *store = entry;
                Ok(())
            })
            .await?;
        } else {
            screen["all"] = saved["models"].clone();
        }
        let shown = if screen["appending"] == true { screen["shown"].as_u64().unwrap_or(0) as usize + kit::ROWS } else { kit::ROWS };
        let mut rows = arrange(array(&screen["all"]), text(screen, "query"), text(screen, "sort"));
        screen["found"] = json!(rows.len());
        screen["more"] = json!(rows.len() > shown);
        rows.truncate(shown);
        screen["shown"] = json!(shown);
        screen["rows"] = json!(rows);
        // The list is in the store; no need to keep it in the session as well.
        screen["all"] = Value::Null;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        // The shared Refresh would show the saved copy again.
        let again = view.action("Refresh Models", "again", Value::Null);
        kit::key(view, "r");
        let mut children = vec![];
        for model in array(&screen["rows"]) {
            let (id, owner) = (text(model, "id"), text(model, "owner"));
            let mut actions = vec![
                view.action("Open Model Page", "open", format!("https://phaseo.app/models/{}", path(id))),
                copy(view, "Copy Model ID", id, "Model ID copied"),
            ];
            if !owner.is_empty() {
                actions.push(view.action("Open Organisation Page", "open", format!("https://phaseo.app/organisations/{}", enc(owner))));
            }
            actions.push(again.clone());
            let released = day(text(model, "released"));
            let mut item = Row {
                id,
                title: text(model, "name"),
                subtitle: text(model, "ownerName"),
                icon: icon("building", tint(text(model, "color"))),
                accessories: vec![note(released.clone())],
                actions,
                ..Row::default()
            }
            .build();
            let joined = |key: &str| array(&model[key]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
            aside(&mut item, "", &[
                ("Model ID", id.into()),
                ("Organisation", show(&model["ownerName"])),
                ("Released", released),
                ("Endpoints", joined("endpoints")),
                ("Also known as", joined("aliases")),
            ]);
            children.push(item);
        }
        let any = !children.is_empty();
        if !any {
            children.push(ui::empty("List.EmptyView", "No Models Found", "Try another name, organisation or endpoint.", &[again]));
        }
        let sort = kit::choice(view, "Sort by", "sort", text(screen, "sort"), true, &[
            ("release_date", "Release Date (Newest First)"),
            ("organisation", "Organisation"),
            ("name", "Name"),
        ]);
        let props = json!({
            "__hasServerSearch": true, "filtering": false, "isShowingDetail": any, "searchBarAccessory": sort,
            "searchBarPlaceholder": "Name, organisation or endpoint",
            "pagination": {"hasMore": screen["more"] == true},
        });
        Page::new(format!("{} Models", screen["found"]), kit::list(children, props))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "again" {
            screen["again"] = json!(true);
            return Ok(After::Reload);
        }
        Ok(After::Redraw)
    }
}

/// Model ids contain slashes that belong to the address.
fn path(id: &str) -> String {
    id.split('/').map(enc).collect::<Vec<_>>().join("/")
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Phaseo { preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models() -> Vec<Value> {
        [
            json!({"id": "acme/one", "name": "One", "organization": {"id": "acme", "name": "Acme", "color": "#ff0000"},
                "aliases": ["uno"], "lifecycle": {"released_at": "2026-02-01T00:00:00Z"}, "capabilities": {"endpoints": ["chat"]}}),
            json!({"id": "beta/два", "name": "Два 🛒", "organization": null, "lifecycle": {"released_at": null}}),
            json!({"id": "beta/three", "organization": {"id": "beta"}, "lifecycle": {"released_at": "2026-03-01"}}),
            json!({"name": "no id"}),
        ]
        .iter()
        .filter_map(slim)
        .collect()
    }

    fn ids(rows: &[Value]) -> Vec<&str> {
        rows.iter().map(|r| text(r, "id")).collect()
    }

    #[test]
    fn models_are_sorted_and_found() {
        let all = models();
        assert_eq!(ids(&arrange(&all, "", "release_date")), ["beta/three", "acme/one", "beta/два"]);
        assert_eq!(ids(&arrange(&all, "", "name")), ["beta/three", "acme/one", "beta/два"]);
        assert_eq!(ids(&arrange(&all, "", "organisation")), ["beta/два", "acme/one", "beta/three"]);
        assert_eq!(ids(&arrange(&all, " CHAT ", "name")), ["acme/one"]);
        assert_eq!(ids(&arrange(&all, "uno", "name")), ["acme/one"]);
        assert_eq!(ids(&arrange(&all, "ДВА", "name")), ["beta/два"]);
        assert!(arrange(&all, &"я🛒".repeat(1000), "name").is_empty());
    }

    #[test]
    fn odd_values_are_harmless() {
        assert_eq!(tint("#ff0000"), "#ff0000");
        assert_eq!(tint("url(x)"), "gray");
        assert_eq!(tint("#ябв"), "gray");
        assert_eq!(day("2026-03-01T10:00:00Z"), "2026-03-01");
        assert_eq!(day("скоро"), "скоро");
        assert_eq!(path("a b/c"), "a%20b/c");
    }
}
