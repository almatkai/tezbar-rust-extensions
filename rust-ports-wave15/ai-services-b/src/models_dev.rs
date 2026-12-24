//! models.dev: every model and provider in its public catalog.
//!
//! The catalog is one file of about 7 MB. It is kept on disk and in memory, so that a search never
//! waits for the network.
use crate::kit::{self, Panel};
use serde_json::{json, Value};
use std::{
    cmp::Reverse,
    path::Path,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant, SystemTime},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const URL: &str = "https://models.dev/api.json";
const SITE: &str = "https://models.dev/";
const MAX_CATALOG: usize = 32 * 1024 * 1024;
const FRESH: Duration = Duration::from_secs(3600);
/// How long an old catalog serves after a failure.
const RETRY: Duration = Duration::from_secs(300);
const PAGE: usize = 50;
/// A view may have 2 MB. Nobody scrolls further than this.
const MAX_ROWS: usize = 1000;
const CAPABILITIES: [(&str, &str); 10] = [
    ("reasoning", "Reasoning"),
    ("tool_call", "Tool Calls"),
    ("vision", "Vision"),
    ("audio", "Audio"),
    ("video", "Video"),
    ("pdf", "PDF"),
    ("structured_output", "Structured Output"),
    ("open_weights", "Open Weights"),
    ("attachment", "Attachments"),
    ("temperature", "Temperature"),
];

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => {
            *state = json!({"home": if command == "search-providers" { "providers" } else { "models" }, "search": ui::text(payload, "searchText")});
            ("start".to_owned(), Value::Null)
        }
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        "extension:search-text-changed" => {
            state["search"] = json!(ui::text(payload, "searchText"));
            state["shown"] = Value::Null;
            if state["search"] != state["held"] {
                state["held"] = Value::Null;
            }
            Default::default()
        }
        "extension:load-more" if state["open"].is_null() => {
            state["shown"] = json!((kit::size(&state["shown"], PAGE) + PAGE).min(MAX_ROWS));
            Default::default()
        }
        _ => return Ok(sdk::unchanged()),
    };
    match verb.as_str() {
        "settings" => return kit::settings(ctx).await,
        "open-url" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await,
        _ => {}
    }
    let (catalog, notice) = match load(ctx, verb == "refresh").await {
        Ok(found) => found,
        Err(reason) => return Ok(kit::trouble(state, "Models.dev", "Could not load the catalog", &reason, false)),
    };
    match verb.as_str() {
        "capability" => {
            let chosen = kit::field(payload, "value");
            if state["capability"] != chosen {
                state["capability"] = json!(chosen);
                state["shown"] = Value::Null;
            }
        }
        "json" => {
            let model = catalog.find(&data).ok_or("This model is no longer in the catalog")?;
            return ui::copy_text(ctx, &serde_json::to_string_pretty(&model.value()).unwrap_or_default(), "JSON copied").await;
        }
        "details" => state["open"] = data,
        "provider" => {
            state["provider"] = data;
            state["shown"] = Value::Null;
            // The search text was for the providers. It counts again when it changes.
            state["held"] = state["search"].clone();
        }
        "back" if !state["open"].is_null() => state["open"] = Value::Null,
        "back" => {
            state["provider"] = Value::Null;
            state["held"] = Value::Null;
            state["shown"] = Value::Null;
        }
        _ => {}
    }
    let open = if state["open"].is_null() { None } else { catalog.find(&state["open"]) };
    let reply = if let Some(model) = open {
        detail_view(state, &catalog, model)
    } else if state["home"] == "providers" && state["provider"].is_null() {
        providers_view(state, &catalog)
    } else {
        models_view(state, &catalog)
    };
    Ok(match notice {
        Some(text) => kit::with_notice(reply, &text, false),
        None if verb == "refresh" => kit::with_notice(reply, "Catalog updated", true),
        None => reply,
    })
}

// ---- The catalog

struct Provider {
    id: String,
    name: String,
    doc: String,
    models: usize,
}

struct Model {
    provider: usize,
    id: String,
    name: String,
    date: String,
    /// Bits in the order of `CAPABILITIES`.
    abilities: u16,
    deprecated: bool,
    /// Lower case: what the model is called, and everything else that can be searched.
    called: String,
    about: String,
    /// The entry as JSON text, which is much smaller than parsed.
    raw: String,
}

impl Model {
    fn value(&self) -> Value {
        serde_json::from_str(&self.raw).unwrap_or_default()
    }
}

struct Catalog {
    providers: Vec<Provider>,
    /// Newest first.
    models: Vec<Model>,
    loaded: SystemTime,
}

impl Catalog {
    fn find(&self, key: &Value) -> Option<&Model> {
        self.models.iter().find(|m| key["model"] == m.id.as_str() && key["provider"] == self.providers[m.provider].id.as_str())
    }

    fn key(&self, model: &Model) -> Value {
        json!({"provider": self.providers[model.provider].id, "model": model.id})
    }
}

fn abilities(model: &Value) -> u16 {
    let modality = |name: &str| ["input", "output"].iter().any(|side| kit::list(&model["modalities"][side]).iter().any(|m| m == name));
    let has = |name: &str| match name {
        "vision" => kit::list(&model["modalities"]["input"]).iter().any(|m| m == "image"),
        "audio" | "video" | "pdf" => modality(name),
        _ => model[name] == true,
    };
    CAPABILITIES.iter().enumerate().filter(|(_, (name, _))| has(name)).map(|(bit, _)| 1 << bit).sum()
}

fn titles(abilities: u16) -> Vec<&'static str> {
    CAPABILITIES.iter().enumerate().filter(|(bit, _)| abilities & (1 << bit) != 0).map(|(_, (_, title))| *title).collect()
}

fn parse(bytes: &[u8], loaded: SystemTime) -> Option<Catalog> {
    let all: Value = serde_json::from_slice(bytes).ok()?;
    let (mut providers, mut models) = (vec![], vec![]);
    for (id, entry) in all.as_object()? {
        let Some(entries) = entry["models"].as_object() else { continue };
        let name = ui::clean_line(ui::text(entry, "name"), 200);
        let name = if name.is_empty() { id.clone() } else { name };
        for (key, model) in entries {
            let id = if ui::text(model, "id").is_empty() { key } else { ui::text(model, "id") };
            let title = ui::clean_line(ui::text(model, "name"), 200);
            let title = if title.is_empty() { id.to_owned() } else { title };
            let abilities = abilities(model);
            let about = format!("{} {} {}", ui::text(model, "description"), ui::text(model, "family"), titles(abilities).join(" "));
            models.push(Model {
                provider: providers.len(),
                called: format!("{id} {title} {name}").to_lowercase(),
                about: about.to_lowercase(),
                id: id.to_owned(),
                name: title,
                date: ui::text(model, "release_date").to_owned(),
                abilities,
                deprecated: model["status"] == "deprecated",
                raw: model.to_string(),
            });
        }
        providers.push(Provider { id: id.clone(), name, doc: ui::text(entry, "doc").to_owned(), models: entries.len() });
    }
    models.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.called.cmp(&b.called)));
    (!models.is_empty()).then_some(Catalog { providers, models, loaded })
}

async fn parsed(bytes: Vec<u8>, loaded: SystemTime) -> Option<Arc<Catalog>> {
    tokio::task::spawn_blocking(move || parse(&bytes, loaded)).await.ok().flatten().map(Arc::new)
}

/// The catalog in memory, and until when it is used without asking for a new one.
type Memory = Option<(Arc<Catalog>, Instant)>;

fn memory() -> MutexGuard<'static, Memory> {
    static CATALOG: OnceLock<Mutex<Memory>> = OnceLock::new();
    CATALOG.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

fn keep(catalog: &Arc<Catalog>, time: Duration) {
    *memory() = Some((catalog.clone(), Instant::now() + time));
}

/// The catalog from memory, from disk or from the network, and a remark when it is an old one.
async fn load(ctx: &ExtensionContext, refresh: bool) -> Result<(Arc<Catalog>, Option<String>), String> {
    let known = memory().clone();
    if let Some((catalog, _)) = known.as_ref().filter(|(_, until)| !refresh && Instant::now() < *until) {
        return Ok((catalog.clone(), None));
    }
    let file = ctx.paths.data_dir.join("catalog.json");
    let old = match known {
        Some((catalog, _)) => Some(catalog),
        None => from_disk(&file).await,
    };
    let left = |c: &Arc<Catalog>| c.loaded.elapsed().ok().and_then(|age| FRESH.checked_sub(age));
    if let Some((catalog, left)) = old.as_ref().filter(|_| !refresh).and_then(|c| Some((c, left(c)?))) {
        keep(catalog, left);
        return Ok((catalog.clone(), None));
    }
    match from_network(&file).await {
        Ok(catalog) => {
            keep(&catalog, FRESH);
            Ok((catalog, None))
        }
        Err(reason) => {
            let old = old.ok_or_else(|| reason.clone())?;
            // Do not try again on each key press.
            keep(&old, RETRY);
            let seconds = old.loaded.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs();
            let time = kit::local_time(&json!(seconds)).unwrap_or_default();
            Ok((old, Some(format!("Showing the catalog of {time}. {reason}"))))
        }
    }
}
async fn from_disk(file: &Path) -> Option<Arc<Catalog>> {
    let info = tokio::fs::metadata(file).await.ok().filter(|i| i.len() <= MAX_CATALOG as u64)?;
    parsed(tokio::fs::read(file).await.ok()?, info.modified().ok()?).await
}

async fn from_network(file: &Path) -> Result<Arc<Catalog>, String> {
    let reply = Request::get(URL).limit(MAX_CATALOG).timeout(90).send().await?.success()?;
    let catalog = parsed(reply.body.clone(), SystemTime::now()).await.ok_or("models.dev sent an answer Tezbar could not read")?;
    // Without the file, the next start loads the catalog again.
    let part = file.with_extension(format!("{}.part", std::process::id()));
    if let Some(folder) = file.parent() {
        let _ = tokio::fs::create_dir_all(folder).await;
    }
    if tokio::fs::write(&part, &reply.body).await.is_err() || tokio::fs::rename(&part, file).await.is_err() {
        let _ = tokio::fs::remove_file(&part).await;
    }
    Ok(catalog)
}

// ---- Searching

fn words(state: &Value) -> Vec<String> {
    if state["held"].is_string() {
        return vec![];
    }
    ui::clean_line(ui::text(state, "search"), 300).to_lowercase().split_whitespace().map(str::to_owned).collect()
}

/// Every word has to match. Models that are called just like that come first, those that are only
/// described so come last.
fn search<'a>(catalog: &'a Catalog, words: &[String], provider: Option<&str>, capability: &str) -> Vec<&'a Model> {
    let wanted = CAPABILITIES.iter().position(|(name, _)| *name == capability).map_or(0, |bit| 1 << bit);
    let mut found: Vec<&Model> = catalog
        .models
        .iter()
        .filter(|m| m.abilities & wanted == wanted)
        .filter(|m| provider.map_or(!m.deprecated, |id| catalog.providers[m.provider].id == id))
        .filter(|m| words.iter().all(|w| m.called.contains(w.as_str()) || m.about.contains(w.as_str())))
        .collect();
    if !words.is_empty() {
        let phrase = kit::flat(&words.concat());
        found.sort_by_cached_key(|m| {
            let whole = !phrase.is_empty() && kit::flat(&m.name).contains(&phrase);
            Reverse((whole, words.iter().all(|w| m.called.contains(w.as_str()))))
        });
    }
    found
}

fn tokens(count: f64) -> String {
    let short = |n: f64| format!("{n:.2}").trim_end_matches('0').trim_end_matches('.').to_owned();
    match count {
        n if n >= 1e6 => format!("{}M", short(n / 1e6)),
        n if n >= 1e3 => format!("{}K", short((n / 1e3).round())),
        n => short(n),
    }
}

fn price(cost: &Value) -> String {
    match (kit::number(&cost["input"]), kit::number(&cost["output"])) {
        (None, None) => String::new(),
        (input, output) if input.unwrap_or(0.0) == 0.0 && output.unwrap_or(0.0) == 0.0 => "Free".into(),
        (input, output) => format!("{} in · {} out", kit::money(input.unwrap_or(0.0)), kit::money(output.unwrap_or(0.0))),
    }
}

// ---- Screens

fn model_actions(view: &mut View, catalog: &Catalog, model: &Model) -> Vec<String> {
    let provider = &catalog.providers[model.provider];
    let mut actions = vec![
        view.act("Copy Model ID", "copy", model.id.as_str()),
        view.act("Copy Provider and Model ID", "copy", format!("{}/{}", provider.id, model.id)),
        view.act("Copy as JSON", "json", catalog.key(model)),
    ];
    if !provider.doc.is_empty() {
        actions.push(view.act("Open Provider Documentation", "open-url", provider.doc.as_str()));
    }
    actions.push(view.act("Open Models.dev", "open-url", SITE));
    actions.push(view.act("Refresh Catalog", "refresh", Value::Null));
    actions
}

fn models_view(state: &mut Value, catalog: &Catalog) -> Value {
    let mut view = View::default();
    let refresh = view.act("Refresh Catalog", "refresh", Value::Null);
    let capability = ui::text(state, "capability").to_owned();
    let provider = catalog.providers.iter().find(|p| state["provider"] == p.id.as_str());
    let found = search(catalog, &words(state), provider.map(|p| p.id.as_str()), &capability);
    let shown = kit::size(&state["shown"], PAGE);
    let mut rows = vec![];
    for model in found.iter().take(shown) {
        let value = model.value();
        let key = catalog.key(model);
        let mut actions = vec![view.act("View Details", "details", key)];
        actions.extend(model_actions(&mut view, catalog, model));
        let owner = &catalog.providers[model.provider];
        let id = format!("{}/{}", owner.id, model.id);
        let mut row = ui::list_item(&id, &model.name, if provider.is_some() { &model.id } else { &owner.name }, None, actions);
        let context = kit::number(&value["limit"]["context"]).filter(|n| *n > 0.0).map(|n| format!("{} context", tokens(n))).unwrap_or_default();
        kit::accessories(&mut row, &[&ui::clean_line(ui::text(&value, "status"), 40), &context, &price(&value["cost"])]);
        rows.push(row);
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No models found", "Try other words, or another capability.", std::slice::from_ref(&refresh)));
    }
    let options = CAPABILITIES.iter().map(|(name, title)| ((*name).to_owned(), (*title).to_owned())).collect();
    let picker = kit::dropdown(&mut view, "Capability", &capability, "capability", &[("Models", vec![(String::new(), "All Models".to_owned())]), ("Capability", options)]);
    let title = provider.map_or("Search Models", |p| p.name.as_str());
    let mut props = json!({
        "navigationTitle": title,
        "searchBarPlaceholder": "Search by name, provider or capability",
        "searchBarAccessory": picker,
        "__hasServerSearch": true,
        "filtering": false,
        "actionIds": [refresh],
        "pagination": {"hasMore": found.len() > shown && shown < MAX_ROWS, "pageSize": PAGE},
    });
    if state["home"] == "providers" {
        props["backActionId"] = json!(view.hook("back", Value::Null));
    }
    let section = if found.is_empty() { rows.remove(0) } else { ui::section(&kit::plural(found.len(), "model"), rows) };
    kit::show(view, state, title, ui::node("List", props, vec![section]))
}

fn providers_view(state: &mut Value, catalog: &Catalog) -> Value {
    let mut view = View::default();
    let refresh = view.act("Refresh Catalog", "refresh", Value::Null);
    let words = words(state);
    let mut found: Vec<&Provider> = catalog
        .providers
        .iter()
        .filter(|p| {
            let text = format!("{} {}", p.id, p.name).to_lowercase();
            words.iter().all(|w| text.contains(w.as_str()))
        })
        .collect();
    found.sort_by_key(|p| p.name.to_lowercase());
    let mut rows = vec![];
    for provider in found {
        let mut actions = vec![view.act("View Models", "provider", provider.id.as_str())];
        if !provider.doc.is_empty() {
            actions.push(view.act("Open Documentation", "open-url", provider.doc.as_str()));
        }
        actions.push(view.act("Copy Provider ID", "copy", provider.id.as_str()));
        actions.push(view.act("Open Models.dev", "open-url", SITE));
        actions.push(refresh.clone());
        rows.push(ui::list_item(&provider.id, &provider.name, &provider.id, Some(&kit::plural(provider.models, "model")), actions));
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No providers found", "Try another name.", std::slice::from_ref(&refresh)));
    }
    let props = json!({"searchBarPlaceholder": "Search providers", "__hasServerSearch": true, "filtering": false, "actionIds": [refresh]});
    kit::show(view, state, "Search Providers", ui::node("List", props, rows))
}

fn detail_view(state: &mut Value, catalog: &Catalog, model: &Model) -> Value {
    let value = model.value();
    let provider = &catalog.providers[model.provider];
    let mut text = format!("# {}\n", ui::escape_markdown(&model.name));
    let status = ui::clean_line(ui::text(&value, "status"), 40);
    if !status.is_empty() {
        text += &format!("\n**Status: {}**\n", ui::escape_markdown(&status));
    }
    let about = ui::text(&value, "description").trim();
    if !about.is_empty() {
        text += &format!("\n{}\n", ui::escape_markdown(&kit::clip(about, 4000)));
    }
    let able = titles(model.abilities);
    text += &format!("\n## Capabilities\n\n{}\n", if able.is_empty() { "None listed".to_owned() } else { able.join(" · ") });

    let cost = &value["cost"];
    text += "\n## Pricing\n\n";
    match price(cost).as_str() {
        "" => text += "No price listed\n",
        "Free" => text += "Free\n",
        _ => {
            text += "| Per 1M tokens | Price |\n|---|---|\n";
            for (name, title) in [
                ("input", "Input"),
                ("output", "Output"),
                ("reasoning", "Reasoning"),
                ("cache_read", "Cache read"),
                ("cache_write", "Cache write"),
                ("input_audio", "Audio input"),
                ("output_audio", "Audio output"),
            ] {
                if let Some(amount) = kit::number(&cost[name]) {
                    text += &format!("| {title} | {} |\n", kit::money(amount));
                }
            }
            for (name, title) in [("input", "Input above 200K"), ("output", "Output above 200K")] {
                if let Some(amount) = kit::number(&cost["context_over_200k"][name]) {
                    text += &format!("| {title} | {} |\n", kit::money(amount));
                }
            }
        }
    }
    let limits: Vec<String> = [("context", "Context"), ("input", "Input"), ("output", "Output")]
        .iter()
        .filter_map(|(name, title)| Some(format!("| {title} | {} |\n", tokens(kit::number(&value["limit"][name]).filter(|n| *n > 0.0)?))))
        .collect();
    if !limits.is_empty() {
        text += &format!("\n## Token Limits\n\n| Limit | Tokens |\n|---|---|\n{}", limits.concat());
    }

    let modalities = |side: &str| kit::list(&value["modalities"][side]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
    let facts = [
        ("Provider", provider.name.clone()),
        ("Model ID", model.id.clone()),
        ("Family", ui::text(&value, "family").to_owned()),
        ("Input", modalities("input")),
        ("Output", modalities("output")),
        ("Knowledge until", ui::text(&value, "knowledge").to_owned()),
        ("Released", model.date.clone()),
        ("Updated", ui::text(&value, "last_updated").to_owned()),
    ];
    let rows = facts.iter().filter(|(_, v)| !v.is_empty()).map(|(title, v)| kit::label("Detail", title, &ui::clean_line(v, 300))).collect();
    let mut view = View::default();
    let actions = model_actions(&mut view, catalog, model);
    let back = view.hook("back", Value::Null);
    let mut root = ui::node("Detail", json!({"markdown": text, "navigationTitle": model.name, "actionIds": actions, "backActionId": back}), vec![]);
    root["metadata"] = kit::metadata("Detail", rows);
    kit::show(view, state, &model.name, root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        let raw = json!({
            "acme": {"id": "acme", "name": "Acme", "doc": "https://acme.test/docs", "models": {
                "one": {"id": "one", "name": "One-5 👋", "description": "Fast small model", "reasoning": true, "release_date": "2025-01-01",
                        "modalities": {"input": ["text", "image"], "output": ["text"]}},
                "old": {"id": "old", "name": "Old", "status": "deprecated", "release_date": "2020-01-01"},
            }},
            "zeta": {"name": "", "models": {"small": {"release_date": "2026-01-01"}}},
            "broken": 7,
        });
        parse(raw.to_string().as_bytes(), SystemTime::now()).unwrap()
    }

    fn ids(found: &[&Model]) -> Vec<String> {
        found.iter().map(|m| m.id.clone()).collect()
    }

    #[test]
    fn search_covers_names_descriptions_and_capabilities() {
        let catalog = catalog();
        let find = |text: &str, provider: Option<&str>, capability: &str| {
            let words: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
            ids(&search(&catalog, &words, provider, capability))
        };
        assert_eq!(find("", None, ""), ["small", "one"], "newest first, without deprecated ones");
        assert_eq!(find("", Some("acme"), ""), ["one", "old"]);
        assert_eq!(find("small", None, ""), ["small", "one"], "names before descriptions");
        assert_eq!(find("one 5", None, ""), ["one"]);
        assert_eq!(find("acme reasoning", None, ""), ["one"]);
        assert_eq!(find("", None, "vision"), ["one"]);
        assert!(find("acme zeta", None, "").is_empty() && find("", None, "video").is_empty());
    }

    #[test]
    fn a_damaged_catalog_is_refused_and_gaps_are_filled() {
        for bad in ["", "[]", "{}", "{\"a\":{\"models\":{}}}", "<html>"] {
            assert!(parse(bad.as_bytes(), SystemTime::now()).is_none(), "{bad}");
        }
        let catalog = catalog();
        assert_eq!(catalog.providers[1].name, "zeta");
        assert_eq!(catalog.find(&json!({"provider": "zeta", "model": "small"})).unwrap().name, "small");
        assert!(catalog.find(&json!({"provider": "acme", "model": "small"})).is_none());
    }

    #[test]
    fn numbers_are_short() {
        for (count, text) in [(500.0, "500"), (8192.0, "8K"), (200_000.0, "200K"), (1_000_000.0, "1M"), (1_048_576.0, "1.05M")] {
            assert_eq!(tokens(count), text);
        }
        assert_eq!(price(&json!({"input": 0, "output": 0})), "Free");
        assert_eq!(price(&Value::Null), "");
        assert_eq!(price(&json!({"input": 0.15, "output": 5})), "$0.15 in · $5.00 out");
    }
}
