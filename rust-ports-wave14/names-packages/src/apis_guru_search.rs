//! APIs Guru Search: the public API directory of APIs.guru.
//!
//! The directory is one file of about 9 MB. What the lists need is kept in memory and in the
//! extension's store for a day, and an older copy is used when the service cannot be reached.
use crate::kit::{self, text, After, App, Fault, Meta, Page, Row, View};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const LIST: &str = "https://api.apis.guru/v2/list.json";
const LIMIT: usize = 48 * 1024 * 1024;
const DAY: i64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Api {
    id: String,
    name: String,
    description: String,
    version: String,
    categories: Vec<String>,
    added: String,
    updated: String,
    spec: String,
    logo: String,
    website: String,
    email: String,
    license: String,
}

impl Api {
    /// `google.com:drive` is provided by google.com.
    fn provider(&self) -> &str {
        self.id.split(':').next().unwrap_or_default()
    }

    fn parse(id: &str, entry: &Value) -> Self {
        let preferred = text(entry, "preferred");
        let versions = &entry["versions"];
        let version = versions.get(preferred).or_else(|| versions.as_object()?.values().next_back()).unwrap_or(&Value::Null);
        let info = &version["info"];
        let line = |value: &Value, key: &str| ui::clean_line(text(value, key), 300);
        let link = |value: &Value, key: &str| web::safe_link(text(value, key)).unwrap_or_default();
        let or = |value: String, other: &str| if value.is_empty() { other.to_owned() } else { value };
        Self {
            id: id.to_owned(),
            name: or(line(info, "title"), id),
            description: ui::bounded(text(info, "description"), 500),
            version: or(line(info, "version"), preferred),
            categories: kit::strings(&info["x-apisguru-categories"]),
            added: line(entry, "added"),
            updated: or(line(version, "updated"), text(entry, "added")),
            spec: link(version, "swaggerUrl"),
            logo: link(&info["x-logo"], "url"),
            website: link(&info["contact"], "url"),
            email: line(&info["contact"], "email"),
            license: line(&info["license"], "name"),
        }
    }

    fn matches(&self, words: &[String], category: &str) -> bool {
        if category != "all" && !self.categories.iter().any(|c| c == category) {
            return false;
        }
        let known = format!("{} {} {}", self.name, self.id, self.categories.join(" ")).to_lowercase().replace('_', " ");
        words.iter().all(|word| known.contains(word))
    }

    fn actions(&self, view: &mut View) -> Vec<String> {
        let mut ids = vec![];
        if !self.spec.is_empty() {
            ids.push(view.action("Open OpenAPI Spec", "open", self.spec.as_str()));
        }
        if !self.website.is_empty() {
            ids.push(view.action("Visit Website", "open", self.website.as_str()));
        }
        ids.push(kit::copy(view, "Copy API Name", &self.name, "Copied the name"));
        if !self.spec.is_empty() {
            ids.push(kit::copy(view, "Copy Swagger URL", &self.spec, "Copied the URL"));
        }
        ids
    }
}

struct Directory {
    apis: Vec<Api>,
    fetched: i64,
}

static DIRECTORY: Mutex<Option<Arc<Directory>>> = Mutex::new(None);

fn known() -> Option<Arc<Directory>> {
    DIRECTORY.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn remember(directory: Directory) -> Arc<Directory> {
    let directory = Arc::new(directory);
    *DIRECTORY.lock().unwrap_or_else(|e| e.into_inner()) = Some(directory.clone());
    directory
}

fn parse(body: &[u8]) -> Result<Vec<Api>, String> {
    let entries: BTreeMap<String, Value> =
        serde_json::from_slice(body).map_err(|_| "APIs.guru sent an answer that cannot be read")?;
    if entries.is_empty() {
        return Err("APIs.guru sent an empty directory".into());
    }
    Ok(entries.iter().map(|(id, entry)| Api::parse(id, entry)).collect())
}

async fn download(ctx: &ExtensionContext) -> Result<Arc<Directory>, String> {
    let reply = web::Request::get(LIST).limit(LIMIT).timeout(60).follow().send().await?.success()?;
    let apis = tokio::task::spawn_blocking(move || parse(&reply.body))
        .await
        .map_err(|_| "The directory could not be read")??;
    let directory = remember(Directory { apis, fetched: Utc::now().timestamp_millis() });
    let saved = json!({"fetched": directory.fetched, "apis": directory.apis});
    // The copy on disk only saves time, so the list works without it.
    let _ = sdk::update_store(ctx, "directory", move |store| {
        *store = saved;
        Ok(())
    })
    .await;
    Ok(directory)
}

async fn saved(ctx: &ExtensionContext) -> Option<Arc<Directory>> {
    let mut store = sdk::read_store(ctx, "directory").await.ok()?;
    let apis: Vec<Api> = serde_json::from_value(store["apis"].take()).ok()?;
    let fetched = store["fetched"].as_i64()?;
    (!apis.is_empty()).then(|| remember(Directory { apis, fetched }))
}

fn readable(category: &str) -> String {
    category.replace('_', " ")
}

struct Guru;

impl App for Guru {
    fn home(&self, payload: &Value) -> Value {
        json!({"server": true, "query": ui::clean_line(text(payload, "searchText"), 300), "category": "all"})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["api"].is_object() {
            return Ok(());
        }
        let why = text(screen, "why").to_owned();
        let shown = if why == "more" { screen["shown"].as_u64().unwrap_or(0) + kit::PAGE } else { kit::PAGE };
        screen["shown"] = json!(shown);
        let mut copy = known();
        if copy.is_none() {
            copy = saved(ctx).await;
        }
        let fresh = copy.as_ref().is_some_and(|d| (0..DAY).contains(&(Utc::now().timestamp_millis() - d.fetched)));
        let filter = matches!(why.as_str(), "search" | "choice" | "more") && copy.is_some();
        if why == "refresh" || !(fresh || filter) {
            screen["note"] = Value::Null;
            match (download(ctx).await, copy) {
                (Ok(_), _) => {}
                (Err(reason), Some(old)) => {
                    let time = DateTime::from_timestamp_millis(old.fetched).unwrap_or_default().with_timezone(&Local);
                    screen["note"] = json!(format!("Saved copy from {}. {reason}", time.format("%b %-d, %H:%M")));
                }
                (Err(reason), None) => return Err(Fault::titled("Could Not Load the API Directory", reason)),
            }
        }
        let total = known().map_or(0, |d| filtered(&d, screen).count() as u64);
        screen["more"] = json!(total > shown);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if let Ok(api) = Api::deserialize(&screen["api"]) {
            return details(&api, view);
        }
        let directory = known();
        let apis: &[Api] = directory.as_ref().map_or(&[], |d| &d.apis);
        let shown = screen["shown"].as_u64().unwrap_or(kit::PAGE) as usize;
        let matching: Vec<&Api> = directory.iter().flat_map(|d| filtered(d, screen)).collect();
        let rows: Vec<Value> = matching.iter().take(shown).map(|api| row(api, view)).collect();
        let count = format!("{} APIs", kit::thousands(matching.len() as u64));
        let title = match text(screen, "note") {
            "" => count,
            note => format!("{count}. {note}"),
        };
        let children = if rows.is_empty() {
            let refresh = kit::refresh(view);
            vec![ui::empty("List.EmptyView", "No Matching APIs", "Try another name, provider or category.", &[refresh])]
        } else {
            vec![ui::section(&title, rows)]
        };
        let categories: BTreeSet<&String> = apis.iter().flat_map(|api| &api.categories).collect();
        let names: Vec<(&str, String)> = categories.into_iter().map(|c| (c.as_str(), readable(c))).collect();
        let mut options = vec![("all", "All Categories")];
        options.extend(names.iter().map(|(value, name)| (*value, name.as_str())));
        let dropdown = kit::choice(view, "Category", "category", text(screen, "category"), false, &options);
        let props = json!({
            "searchBarPlaceholder": "Search APIs",
            "searchBarAccessory": dropdown,
            "pagination": {"hasMore": screen["more"], "pageSize": kit::PAGE},
        });
        Page::new("APIs Guru", kit::search_list(children, props))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

fn filtered<'a>(directory: &'a Directory, screen: &'a Value) -> impl Iterator<Item = &'a Api> {
    let words: Vec<String> = text(screen, "query").to_lowercase().split_whitespace().map(str::to_owned).collect();
    let category = text(screen, "category");
    directory.apis.iter().filter(move |api| api.matches(&words, category))
}

fn row(api: &Api, view: &mut View) -> Value {
    let mut actions = vec![view.action("Show Details", "push", json!({"api": api}))];
    actions.extend(api.actions(view));
    actions.push(kit::refresh(view));
    let category = api.categories.first().map(|c| readable(c)).unwrap_or_default();
    Row {
        id: &api.id,
        title: &api.name,
        subtitle: api.provider(),
        icon: if api.logo.starts_with("https://") { json!({"source": api.logo}) } else { kit::icon("Globe", "blue") },
        accessories: vec![kit::note(category), kit::note(api.version.as_str())],
        actions,
        ..Default::default()
    }
    .build()
}

fn details(api: &Api, view: &mut View) -> Page {
    let description = if api.description.trim().is_empty() {
        "No description available.".into()
    } else {
        ui::escape_markdown(api.description.trim())
    };
    let label = |title, value: &str| Meta::Label(title, value.to_owned());
    let mut rows = vec![
        label("Version", &api.version),
        label("Provider", api.provider()),
        Meta::Tags("Categories", api.categories.iter().map(|c| readable(c)).collect()),
        label("License", &api.license),
        label("Contact", &api.email),
        label("Added", &kit::day(&api.added)),
        label("Updated", &kit::day(&api.updated)),
    ];
    if !api.website.is_empty() {
        rows.push(Meta::Link("Website", api.website.clone(), api.website.clone()));
    }
    if !api.spec.is_empty() {
        rows.push(Meta::Link("OpenAPI Spec", "View Spec".into(), api.spec.clone()));
    }
    let actions = api.actions(view);
    let markdown = format!("# {}\n\n{description}", ui::escape_markdown(&api.name));
    Page::new(api.name.clone(), kit::detail(&markdown, &rows, actions))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Guru, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Api {
        let entry = json!({
            "added": "2020-01-01T00:00:00Z", "preferred": "2",
            "versions": {"1": {"info": {"title": "Old"}}, "2": {
                "swaggerUrl": "https://api.apis.guru/x.json",
                "info": {"title": "Погода", "x-apisguru-categories": ["open_data"], "contact": {"url": "javascript:x"},
                    "description": "д".repeat(2000)},
            }},
        });
        Api::parse("example.com:weather", &entry)
    }

    #[test]
    fn the_preferred_version_is_used() {
        let api = sample();
        assert_eq!((api.name.as_str(), api.version.as_str(), api.provider()), ("Погода", "2", "example.com"));
        assert_eq!((api.website.as_str(), api.updated.as_str()), ("", "2020-01-01T00:00:00Z"));
        assert_eq!(api.description.chars().count(), 250);
    }

    #[test]
    fn search_covers_name_provider_and_category() {
        let api = sample();
        let find = |query: &str, category: &str| {
            let words: Vec<String> = query.split_whitespace().map(str::to_owned).collect();
            api.matches(&words, category)
        };
        assert!(find("погода", "all") && find("example weather", "all") && find("open data", "open_data"));
        assert!(!find("погода", "media") && !find("nothing", "all"));
    }

    #[test]
    fn broken_entries_do_not_lose_the_rest() {
        let apis = parse(br#"{"a": null, "b": {"versions": {"1": {}}}, "c": {"preferred": 5, "versions": []}}"#).unwrap();
        assert_eq!(apis.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
        assert!(parse(b"{}").is_err() && parse(b"<html>").is_err());
    }
}
