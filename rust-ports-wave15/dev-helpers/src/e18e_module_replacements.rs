//! e18e Module Replacements: what to use instead of an npm package. The lists come from the
//! `module-replacements` package, read from a public npm mirror at run time.
use crate::shared::{self, list};
use serde_json::{json, Map, Value};
use std::sync::{Arc, Mutex, PoisonError};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const MANIFESTS: &str = "https://cdn.jsdelivr.net/npm/module-replacements@3/manifests";
/// Later lists win where they name the same module.
const FILES: [&str; 3] = ["native", "micro-utilities", "preferred"];
const STORE: &str = "manifests";
const TITLE: &str = "Search Module Replacements";
/// Type, label, colour.
const KINDS: [(&str, &str, &str); 4] = [
    ("native", "Available natively", "green"),
    ("simple", "Simple or drop-in replacement", "blue"),
    ("documented", "Community choice", "yellow"),
    ("removal", "Can be removed", "red"),
];

struct Module {
    name: String,
    url: Value,
    replacements: Vec<Value>,
}

static LOADED: Mutex<Option<Arc<Vec<Module>>>> = Mutex::new(None);

fn kind(replacement: &Value) -> (&'static str, &'static str) {
    let own = ui::text(replacement, "type");
    KINDS.iter().find(|(kind, ..)| *kind == own).map_or(("Replacement", "blue"), |(_, label, colour)| (label, colour))
}

/// Joins the lists into modules sorted by name.
fn modules(files: &[Value]) -> Option<Vec<Module>> {
    let mut mappings: Map<String, Value> = Map::new();
    let mut known: Map<String, Value> = Map::new();
    for file in files {
        mappings.extend(file["mappings"].as_object()?.clone());
        known.extend(file["replacements"].as_object()?.clone());
    }
    let mut modules: Vec<Module> = mappings
        .iter()
        .map(|(key, mapping)| Module {
            name: mapping["moduleName"].as_str().unwrap_or(key).to_owned(),
            url: mapping["url"].clone(),
            replacements: list(&mapping["replacements"])
                .iter()
                .filter_map(|id| known.get(id.as_str()?))
                .map(slim)
                .collect(),
        })
        .filter(|module| !module.name.is_empty())
        .collect();
    modules.sort_by_key(|module| sort_key(&module.name));
    (!modules.is_empty()).then_some(modules)
}

fn slim(replacement: &Value) -> Value {
    let mut kept = json!({});
    for key in ["id", "type", "description", "example", "url", "preferred"] {
        if !replacement[key].is_null() {
            kept[key] = replacement[key].clone();
        }
    }
    kept
}

/// `@scope/name` is sorted under the letter of its scope.
fn sort_key(name: &str) -> String {
    name.trim_start_matches('@').to_lowercase()
}

async fn download() -> Result<Vec<Value>, String> {
    let get = |file: &str| web::Request::get(format!("{MANIFESTS}/{file}.json")).follow().json();
    let (a, b, c) = tokio::try_join!(get(FILES[0]), get(FILES[1]), get(FILES[2]))?;
    Ok(vec![a, b, c])
}

/// The modules, and a remark when they come from an older download.
async fn load(ctx: &ExtensionContext, fresh: bool) -> Result<(Arc<Vec<Module>>, Option<String>), String> {
    let known = LOADED.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(known) = known.filter(|_| !fresh) {
        return Ok((known, None));
    }
    let answer = download().await.and_then(|files| {
        let modules = modules(&files).ok_or("The replacement lists have a new format")?;
        Ok((files, modules))
    });
    let (modules, remark) = match answer {
        Ok((files, modules)) => {
            // Only a convenience for the next time without a network.
            let _ = sdk::update_store(ctx, STORE, move |store| {
                store["files"] = Value::Array(files);
                Ok(())
            })
            .await;
            (Arc::new(modules), None)
        }
        Err(reason) => {
            let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            let modules = modules(list(&saved["files"])).ok_or_else(|| reason.clone())?;
            (Arc::new(modules), Some(format!("Showing the saved lists. {reason}")))
        }
    };
    if remark.is_none() {
        *LOADED.lock().unwrap_or_else(PoisonError::into_inner) = Some(modules.clone());
    }
    Ok((modules, remark))
}

fn matching<'a>(modules: &'a [Module], query: &str, wanted: &str) -> Vec<&'a Module> {
    let query = query.trim().to_lowercase();
    modules
        .iter()
        .filter(|m| wanted == "all" || m.replacements.iter().any(|r| r["type"] == wanted))
        .filter(|m| {
            m.name.to_lowercase().contains(&query)
                || m.replacements.iter().any(|r| ui::text(r, "id").to_lowercase().contains(&query))
        })
        .collect()
}

/// `(where it leads, what it is called)` for the ways the lists name a document.
fn document(url: &Value) -> Option<(String, String)> {
    if let Some(plain) = url.as_str() {
        return Some((web::safe_link(plain)?, "the website".into()));
    }
    let id = ui::text(url, "id");
    let (address, name) = match ui::text(url, "type") {
        "mdn" => (format!("https://developer.mozilla.org/en-US/docs/{id}"), "MDN"),
        "node" => (format!("https://nodejs.org/{id}"), "Node.js Docs"),
        "e18e" => (format!("https://e18e.dev/docs/replacements/{id}"), "e18e Docs"),
        _ => return None,
    };
    Some((web::safe_link(&address).filter(|_| !id.is_empty())?, name.into()))
}

/// Outside text with its `code` spans kept and everything else escaped.
fn prose(text: &str) -> String {
    let parts: Vec<&str> = text.split('`').collect();
    if parts.len().is_multiple_of(2) {
        return ui::escape_markdown(text);
    }
    parts
        .iter()
        .enumerate()
        .map(|(index, part)| match index % 2 {
            1 if !part.trim().is_empty() && !part.contains('\n') => format!("`{part}`"),
            _ => ui::escape_markdown(part),
        })
        .collect()
}

fn page(module: &Module) -> String {
    let mut out = format!("# {}\n", ui::escape_markdown(&module.name));
    if module.replacements.is_empty() {
        out.push_str("\nNo replacement is listed for this module.\n");
    }
    for replacement in &module.replacements {
        out.push_str(&format!("\n---\n\n## {}\n\n", ui::escape_markdown(ui::text(replacement, "id"))));
        out.push_str(match ui::text(replacement, "type") {
            "native" => "Built into the platform, so no package is needed.",
            "documented" => "A package that does the same job and is lighter or better maintained.",
            "removal" => "The package is not needed any more.",
            "simple" => "A few lines of your own code can replace it.",
            _ => "",
        });
        let about = ui::text(replacement, "description");
        if !about.is_empty() {
            out.push_str(&format!("\n\n{}", prose(about)));
        }
        let example = ui::text(replacement, "example");
        if !example.is_empty() {
            out.push_str(&format!("\n\n{}", shared::fenced("js", example)));
        }
        out.push('\n');
    }
    out
}

fn facts(module: &Module) -> Value {
    let mut rows = vec![];
    if let Some((address, name)) = document(&module.url) {
        rows.push(shared::link("Documentation", &name, &address));
    }
    for replacement in &module.replacements {
        if !rows.is_empty() {
            rows.push(shared::separator());
        }
        let id = ui::text(replacement, "id");
        rows.push(shared::label("Name", id));
        let (label, colour) = kind(replacement);
        let mut tags = vec![tag(label, colour)];
        if replacement["preferred"] == true {
            tags.push(tag("Preferred", "green"));
        }
        rows.push(ui::node("Detail.Metadata.TagList", json!({"title": "Type"}), tags));
        if let Some((address, name)) = document(&replacement["url"]) {
            rows.push(shared::link("Documentation", &name, &address));
        }
        if replacement["type"] == "documented" {
            rows.push(shared::link("npmx", id, &package_page(id)));
        }
    }
    shared::metadata(rows)
}

fn tag(text: &str, colour: &str) -> Value {
    ui::node("Detail.Metadata.TagList.Item", json!({"text": text, "color": colour}), vec![])
}

fn package_page(id: &str) -> String {
    format!("https://npmx.dev/package/{id}")
}

fn detail(state: &mut Value, module: &Module) -> Value {
    let mut view = ui::View::default();
    let mut actions = vec![];
    if let Some((address, name)) = document(&module.url) {
        actions.push(view.action(&format!("Open on {name}"), "open", address));
    }
    for replacement in &module.replacements {
        let id = ui::text(replacement, "id");
        if let Some((address, name)) = document(&replacement["url"]) {
            actions.push(view.action(&format!("{id}: Open on {name}"), "open", address));
        }
        if replacement["type"] == "documented" {
            actions.push(view.action(&format!("{id}: Open on npmx"), "open", package_page(id)));
            actions.push(view.action(&format!("{id}: Copy Package Name"), "copy", id));
        }
        let example = ui::text(replacement, "example");
        if !example.is_empty() {
            actions.push(view.action(&format!("{id}: Copy Snippet"), "copy", example));
        }
    }
    let back = view.callback("back", Value::Null);
    let mut root = ui::node("Detail", json!({"markdown": page(module), "actionIds": actions, "backActionId": back}), vec![]);
    root["metadata"] = facts(module);
    shared::finish(view, state, &module.name, root)
}

fn row(view: &mut ui::View, module: &Module) -> Value {
    let tags: Vec<Value> = module
        .replacements
        .iter()
        .take(3)
        .map(|r| json!({"text": shared::cut(ui::text(r, "id"), 32), "tooltip": kind(r).0}))
        .collect();
    let mut row = ui::list_item(&module.name, &module.name, "", None, vec![view.action("View Full Details", "module", module.name.as_str())]);
    row["props"]["accessories"] = json!(tags);
    row
}

async fn show(ctx: &ExtensionContext, state: &mut Value, fresh: bool) -> Value {
    let loaded = load(ctx, fresh).await;
    if let (Some(name), Ok((modules, _))) = (state["module"].as_str(), &loaded) {
        if let Some(module) = modules.iter().find(|m| m.name == name) {
            return detail(state, module);
        }
    }
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let wanted = state["type"].as_str().unwrap_or("all").to_owned();
    let (mut more, mut remark) = (false, None);
    let children = match loaded {
        Err(reason) => vec![shared::nothing("Could not load the replacements", &reason, std::slice::from_ref(&refresh))],
        Ok((modules, note)) => {
            remark = note;
            let found = matching(&modules, ui::text(state, "query"), &wanted);
            more = shared::has_more(state, found.len());
            let mut sections: Vec<(String, Vec<Value>)> = vec![];
            for module in found.iter().take(shared::shown(state)) {
                let letter: String = sort_key(&module.name).chars().take(1).flat_map(char::to_uppercase).collect();
                let row = row(&mut view, module);
                match sections.last_mut().filter(|(title, _)| *title == letter) {
                    Some((_, rows)) => rows.push(row),
                    None => sections.push((letter, vec![row])),
                }
            }
            if sections.is_empty() {
                let text = "Try another package name or type";
                vec![shared::nothing("No modules found", text, std::slice::from_ref(&refresh))]
            } else {
                sections.into_iter().map(|(title, rows)| ui::section(&title, rows)).collect()
            }
        }
    };
    let options = std::iter::once(("all", "All")).chain(KINDS.iter().map(|(kind, label, _)| (*kind, *label)));
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search by module or replacement", "__hasServerSearch": true,
               "filtering": false, "__hasMore": more, "searchText": ui::text(state, "query"),
               "searchBarAccessory": view.dropdown("Replacement type", &wanted, "type", options), "actionIds": [refresh]}),
        children,
    );
    let reply = shared::finish(view, state, TITLE, root);
    match remark {
        Some(remark) => shared::with_toast(reply, &remark, false),
        None => reply,
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        shared::RUN | shared::SEARCH => {
            state["query"] = json!(shared::cut(ui::text(payload, "searchText"), 200));
            state["shown"] = json!(shared::PAGE);
            state["module"] = Value::Null;
            Ok(show(ctx, state, false).await)
        }
        shared::MORE => {
            shared::show_more(state);
            Ok(show(ctx, state, false).await)
        }
        shared::ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(show(ctx, state, false).await) };
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "copy" => return ui::copy_text(ctx, text, "Copied").await,
                "open" => return ui::open_url(ctx, text).await,
                "module" => state["module"] = data,
                "back" => state["module"] = Value::Null,
                "type" => {
                    let chosen = ui::text(&payload["formValues"], "value");
                    state["type"] = json!(KINDS.iter().find(|(kind, ..)| *kind == chosen).map_or("all", |(kind, ..)| kind));
                    state["shown"] = json!(shared::PAGE);
                }
                _ => {}
            }
            Ok(show(ctx, state, verb == "refresh").await)
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> Vec<Value> {
        let native = json!({"mappings": {
                "is-nan": {"moduleName": "is-nan", "replacements": ["Number.isNaN", "gone"]},
                "@b/x": {"moduleName": "@b/x", "replacements": ["Number.isNaN"]}},
            "replacements": {"Number.isNaN": {"id": "Number.isNaN", "type": "native", "url": {"type": "mdn", "id": "Web/N"}, "engines": [1]}}});
        let preferred = json!({"mappings": {"is-nan": {"replacements": ["tiny"]}},
            "replacements": {"tiny": {"id": "tiny", "type": "documented"}}});
        vec![native, preferred]
    }

    #[test]
    fn later_lists_win_and_unknown_replacements_are_dropped() {
        let modules = modules(&files()).unwrap();
        assert_eq!(modules.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["@b/x", "is-nan"]);
        assert_eq!(modules[1].replacements, [json!({"id": "tiny", "type": "documented"})]);
        assert_eq!(matching(&modules, "TINY", "all").len(), 1);
        assert_eq!(matching(&modules, "", "native").len(), 1);
        assert!(super::modules(&[json!({"moved": 1})]).is_none());
        assert!(super::modules(&[]).is_none());
    }

    #[test]
    fn documents_are_resolved() {
        assert_eq!(document(&json!({"type": "node", "id": "api/fs.html"})).unwrap().0, "https://nodejs.org/api/fs.html");
        assert_eq!(document(&json!("https://example.com/a")).unwrap().0, "https://example.com/a");
        for bad in [json!(null), json!("javascript:x"), json!({"type": "new", "id": "x"}), json!({"type": "mdn"})] {
            assert_eq!(document(&bad), None, "{bad}");
        }
    }

    #[test]
    fn code_spans_survive_and_markup_does_not() {
        assert_eq!(prose("Use `a*b` <now>"), "Use `a*b` \\<now\\>");
        assert_eq!(prose("odd ` tick"), "odd \\` tick");
    }
}
