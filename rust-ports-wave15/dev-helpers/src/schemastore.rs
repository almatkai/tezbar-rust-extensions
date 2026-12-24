//! JSON Schema Store: search the public catalog of JSON schemas by name or file.
use crate::shared::{self, list};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, PoisonError};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const CATALOG: &str = "https://www.schemastore.org/api/json/catalog.json";
const TITLE: &str = "Search Schema Store";

struct Schema {
    name: String,
    about: String,
    url: String,
    files: Vec<String>,
    /// Everything a search looks at, in lower case.
    words: String,
}

/// The catalog stays in memory while the extension runs.
static LOADED: Mutex<Option<Arc<Vec<Schema>>>> = Mutex::new(None);

fn read(reply: &Value) -> Option<Vec<Schema>> {
    let schemas = reply["schemas"].as_array()?.iter().filter_map(|entry| {
        let url = web::safe_link(ui::text(entry, "url"))?;
        let name = ui::clean_line(ui::text(entry, "name"), 300);
        let about = ui::clean_line(ui::text(entry, "description"), 600);
        let files: Vec<String> =
            list(&entry["fileMatch"]).iter().filter_map(Value::as_str).map(|f| ui::clean_line(f, 300)).collect();
        let words = format!("{name}\n{about}\n{}", files.join("\n")).to_lowercase();
        (!name.is_empty()).then_some(Schema { name, about, url, files, words })
    });
    let schemas: Vec<Schema> = schemas.collect();
    (!schemas.is_empty()).then_some(schemas)
}

async fn catalog(fresh: bool) -> Result<Arc<Vec<Schema>>, String> {
    let known = LOADED.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(known) = known.filter(|_| !fresh) {
        return Ok(known);
    }
    let reply = web::Request::get(CATALOG).limit(16 * 1024 * 1024).json().await?;
    let schemas = Arc::new(read(&reply).ok_or("The SchemaStore catalog has a new format")?);
    *LOADED.lock().unwrap_or_else(PoisonError::into_inner) = Some(schemas.clone());
    Ok(schemas)
}

/// Whether a file name fits a pattern such as `tsconfig*.json`. Both are in lower case.
fn fits(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let Some(mut rest) = name.strip_prefix(parts.next().unwrap_or_default()) else { return false };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else { return rest.is_empty() };
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// Best matches first: the name, then a file pattern, then the description.
fn matching<'a>(schemas: &'a [Schema], query: &str) -> Vec<&'a Schema> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return schemas.iter().collect();
    }
    let words: Vec<&str> = query.split_whitespace().collect();
    let rank = |schema: &Schema| {
        let name = schema.name.to_lowercase();
        let file = |f: &String| {
            let pattern = f.to_lowercase();
            // A pattern of wildcards alone would match any file.
            let own = pattern.rsplit('/').next().unwrap_or_default();
            own.starts_with(|c| c != '*') && own.contains('*') && fits(own, &query)
        };
        if name == query {
            Some(0)
        } else if schema.files.iter().any(|f| f.to_lowercase() == query) {
            Some(1)
        } else if name.starts_with(&query) {
            Some(2)
        } else if name.contains(&query) {
            Some(3)
        } else if schema.files.iter().any(file) {
            Some(4)
        } else {
            words.iter().all(|w| schema.words.contains(w)).then_some(5)
        }
    };
    let mut found: Vec<(u8, &Schema)> = schemas.iter().filter_map(|s| Some((rank(s)?, s))).collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, schema)| schema).collect()
}

async fn show(state: &mut Value, fresh: bool) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let query = ui::text(state, "query").to_owned();
    let mut more = false;
    let children = match catalog(fresh).await {
        Err(reason) => vec![shared::nothing("Could not load the schemas", &reason, std::slice::from_ref(&refresh))],
        Ok(schemas) => {
            let found = matching(&schemas, &query);
            more = shared::has_more(state, found.len());
            let rows: Vec<Value> = found
                .iter()
                .take(shared::shown(state))
                .enumerate()
                .map(|(index, schema)| {
                    let actions = vec![
                        view.action("Copy Schema URL", "copy", schema.url.as_str()),
                        view.action("Open in Browser", "open", schema.url.as_str()),
                        view.action("Paste Schema URL", "paste", schema.url.as_str()),
                    ];
                    let mut row = ui::list_item(&format!("{index} {}", schema.url), &schema.name, &schema.about, None, actions);
                    let tags: Vec<Value> = schema.files.iter().take(2).map(|f| json!({"text": shared::cut(f, 40)})).collect();
                    row["props"]["accessories"] = json!(tags);
                    row
                })
                .collect();
            if rows.is_empty() {
                let text = "Try another name or file, such as tsconfig.json";
                vec![shared::nothing("No schemas found", text, std::slice::from_ref(&refresh))]
            } else {
                vec![ui::section(&shared::counted(state, found.len(), "schemas"), rows)]
            }
        }
    };
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Filter schemas by name, description or file", "__hasServerSearch": true,
               "filtering": false, "__hasMore": more, "actionIds": [refresh]}),
        children,
    );
    shared::finish(view, state, TITLE, root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        shared::RUN | shared::SEARCH => {
            state["query"] = json!(shared::cut(ui::text(payload, "searchText"), 200));
            state["shown"] = json!(shared::PAGE);
            Ok(show(state, false).await)
        }
        shared::MORE => {
            shared::show_more(state);
            Ok(show(state, false).await)
        }
        shared::ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(show(state, false).await) };
            let url = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "copy" => ui::copy_text(ctx, url, "Copied the schema URL").await,
                "open" => ui::open_url(ctx, url).await,
                "paste" => {
                    shared::paste(ctx, url).await?;
                    Ok(ui::hud("Pasted the schema URL"))
                }
                _ => Ok(show(state, true).await),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Schema> {
        let entry = |name: &str, about: &str, files: &[&str]| {
            json!({"name": name, "description": about, "url": "https://example.com/s.json", "fileMatch": files})
        };
        read(&json!({"schemas": [
            entry("Appsettings", "Mentions a tsconfig file", &[]),
            entry("TypeScript", "Compiler options", &["tsconfig*.json"]),
            entry("tsconfig base", "", &[]),
            entry("Anything", "", &["*.json"]),
            {"name": "bad", "url": "javascript:x"}, {"url": "https://example.com"}
        ]}))
        .unwrap()
    }

    #[test]
    fn names_come_before_files_and_descriptions() {
        let schemas = sample();
        let names = |query: &str| matching(&schemas, query).iter().map(|s| s.name.clone()).collect::<Vec<_>>();
        assert_eq!(names("tsconfig"), ["tsconfig base", "Appsettings", "TypeScript"]);
        assert_eq!(names("tsconfig.app.json"), ["TypeScript"]);
        assert_eq!(names("compiler TYPE"), ["TypeScript"]);
        assert_eq!(names("тип 🙂"), Vec::<String>::new());
        assert_eq!(names("").len(), 4);
    }

    #[test]
    fn patterns_match_whole_names() {
        for (pattern, name, wanted) in [
            ("a*.json", "a.json", true),
            ("a*b*c", "axxbyyc", true),
            ("a*b*c", "axxbyy", false),
            ("a.json", "a.jsonc", false),
            ("a*", "a", true),
        ] {
            assert_eq!(fits(pattern, name), wanted, "{pattern} {name}");
        }
    }

    #[test]
    fn a_changed_catalog_is_noticed() {
        assert!(read(&json!({"schemas": []})).is_none());
        assert!(read(&json!([])).is_none());
    }
}
