use crate::{ui, web, ACTION, REFRESH, RUN};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{HashSet, VecDeque},
    fs::File,
    io::Read,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tokio::sync::Mutex;

const STORE: &str = "devdocs";
const CATALOG_TTL: Duration = Duration::from_secs(3600);
const MAX_PREFERRED: usize = 1200;
const MAX_ENTRY_RESULTS: usize = 500;
const DOCSET_TITLE: &str = "Search Documentations";
const IMPORT_TITLE: &str = "Import Documentation Settings";

#[derive(Deserialize)]
struct Docset {
    slug: String,
    name: String,
    version: Option<String>,
    alias: Option<String>,
    links: Option<Links>,
}

#[derive(Deserialize)]
struct Links {
    home: Option<String>,
    code: Option<String>,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    path: String,
    #[serde(rename = "type")]
    kind: String,
}

type Cached<T> = (Instant, Arc<Vec<T>>);

#[derive(Default)]
pub struct Catalogs {
    docsets: Mutex<Option<Cached<Docset>>>,
    entries: Mutex<VecDeque<(String, Cached<Entry>)>>,
}

fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 100
        && slug
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte))
        && slug.as_bytes()[0].is_ascii_alphanumeric()
        && !slug.contains("..")
}

fn invalid_controls(text: &str) -> bool {
    text.chars().any(char::is_control)
}

fn entry_url(slug: &str, path: &str) -> Option<String> {
    if path.contains('\\') || path.starts_with('/') {
        return None;
    }
    let prefix = format!("/{slug}/");
    let url = ui::safe_url(&format!("https://devdocs.io{prefix}{path}"))?;
    (url.path().starts_with(&prefix) && url.query().is_none()).then(|| url.into())
}

impl Catalogs {
    async fn get_docsets(&self, refresh: bool) -> Result<Arc<Vec<Docset>>, String> {
        let mut cache = self.docsets.lock().await;
        if let Some((time, docs)) = &*cache {
            if !refresh && time.elapsed() < CATALOG_TTL {
                return Ok(docs.clone());
            }
        }
        let url = web::endpoint("https://devdocs.io", "/docs/docs.json")?;
        let data = web::get(url, 2 * 1024 * 1024).await?;
        let docs = data.as_array().ok_or("Invalid DevDocs catalog")?;
        let mut seen = HashSet::new();
        let docs: Vec<_> = docs
            .iter()
            .take(2_000)
            .filter_map(|record| {
                let doc: Docset = serde_json::from_value(record.clone()).ok()?;
                (valid_slug(&doc.slug)
                    && !doc.name.is_empty()
                    && !invalid_controls(&doc.name)
                    && seen.insert(doc.slug.clone()))
                .then_some(doc)
            })
            .collect();
        let docs = Arc::new(docs);
        *cache = Some((Instant::now(), docs.clone()));
        Ok(docs)
    }

    async fn get_entries(&self, slug: &str, refresh: bool) -> Result<Arc<Vec<Entry>>, String> {
        if !valid_slug(slug) {
            return Err("Enter a valid DevDocs documentation slug".into());
        }
        let mut cache = self.entries.lock().await;
        if let Some(position) = cache.iter().position(|(key, _)| key == slug) {
            let cached = cache.remove(position).unwrap();
            if !refresh && cached.1 .0.elapsed() < CATALOG_TTL {
                let entries = cached.1 .1.clone();
                cache.push_front(cached);
                return Ok(entries);
            }
        }
        let url = web::endpoint(
            "https://documents.devdocs.io",
            &format!("/{slug}/index.json"),
        )?;
        let data = web::get(url, 8 * 1024 * 1024).await.map_err(|reason| match reason.as_str() {
            "Service returned HTTP 403" | "Service returned HTTP 404" => format!("DevDocs has no documentation called {slug}"),
            _ => reason,
        })?;
        let entries = data["entries"]
            .as_array()
            .ok_or("Invalid DevDocs entry index")?;
        let mut seen = HashSet::new();
        let entries: Vec<_> = entries
            .iter()
            .take(60_000)
            .filter_map(|record| {
                let entry: Entry = serde_json::from_value(record.clone()).ok()?;
                (!entry.name.is_empty()
                    && entry.name.len() <= 512
                    && entry.kind.len() <= 256
                    && !invalid_controls(&entry.name)
                    && !invalid_controls(&entry.kind)
                    && entry_url(slug, &entry.path).is_some()
                    && seen.insert((entry.name.clone(), entry.path.clone(), entry.kind.clone())))
                .then_some(entry)
            })
            .collect();
        let entries = Arc::new(entries);
        cache.push_front((slug.into(), (Instant::now(), entries.clone())));
        cache.truncate(4);
        Ok(entries)
    }

    pub async fn handle(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        operation: &str,
        payload: &Value,
        state: &mut Value,
        action: &str,
        data: &Value,
    ) -> CoreResult {
        if command == "import-docs" {
            return import_docs(ctx, operation, payload, state, action).await;
        }
        if command == "search-entries" && operation == RUN {
            let slug = ui::text(&payload["argumentValues"], "slug").trim();
            if !valid_slug(slug) {
                return Err("Enter a valid DevDocs documentation slug".into());
            }
            state["slug"] = json!(slug);
        }
        match action {
            "open" | "copy" => return ui::link_effect(ctx, action, data).await,
            "open-app" => return open_app(ctx, data.as_str().ok_or("Missing entry URL")?).await,
            "quicklink" => {
                ctx.host("host.quicklinks.create", data.clone()).await?;
                return Ok(sdk::unchanged());
            }
            "entries" => {
                state["parentQuery"] = state["query"].clone();
                state["slug"] = data.clone();
                state["query"] = json!("");
                state["limit"] = Value::Null;
            }
            "back" => {
                state["slug"] = Value::Null;
                state["query"] = state["parentQuery"].clone();
                state["limit"] = Value::Null;
            }
            "" => {}
            _ => return Err("Unknown DevDocs action".into()),
        }
        let limit = ui::limit(state, operation, 60, MAX_ENTRY_RESULTS);
        let refresh = operation == REFRESH;
        let slug = ui::text(state, "slug").to_owned();
        if !slug.is_empty() {
            let index = self.get_entries(&slug, refresh).await;
            return Ok(render_entries(
                state,
                &slug,
                command == "search-docsets",
                limit,
                index,
            ));
        }
        let preferred = sdk::read_store(ctx, STORE).await?;
        let preferred = preferred["preferred"]
            .as_array()
            .map(|slugs| {
                slugs
                    .iter()
                    .take(MAX_PREFERRED)
                    .filter_map(Value::as_str)
                    .collect::<HashSet<_>>()
            })
            .unwrap_or_else(|| HashSet::from(["css", "html", "http", "javascript", "dom"]));
        let docs = self.get_docsets(refresh).await;
        Ok(render_docsets(state, &preferred, limit, docs))
    }
}

async fn open_app(ctx: &ExtensionContext, target: &str) -> CoreResult {
    if !cfg!(target_os = "macos") {
        let mut reply = sdk::unchanged();
        ui::toast(
            &mut reply,
            "failure",
            "DevDocs App Unavailable",
            "Use Open in Browser on Windows.",
        );
        return Ok(reply);
    }
    let reply = ctx
        .host(
            "host.shell.openWithApp",
            json!({"path":target,"appPath":"DevDocs"}),
        )
        .await?;
    ui::checked(reply, "Could not open the DevDocs app")?;
    Ok(sdk::unchanged())
}

fn normalized(text: &str) -> String {
    text.to_lowercase()
}

fn fuzzy_score(field: &str, query: &str) -> Option<usize> {
    if let Some(offset) = field.find(query) {
        return Some(if offset == 0 {
            usize::from(field != query)
        } else {
            2 + offset
        });
    }
    let mut offset = 0;
    let mut start = None;
    for ch in query.chars() {
        let position = offset + field[offset..].find(ch)?;
        start.get_or_insert(position);
        offset = position + ch.len_utf8();
    }
    Some(500 + offset - start.unwrap_or(0))
}

fn render_docsets(
    state: &mut Value,
    preferred: &HashSet<&str>,
    limit: usize,
    data: Result<Arc<Vec<Docset>>, String>,
) -> Value {
    let mut view = ui::View::default();
    let mut props = ui::search_props("Search documentation sets…", &state["query"]);
    let query = normalized(ui::text(state, "query").trim());
    let children = match data {
        Ok(docs) => {
            let alias_only =
                !query.is_empty() && docs.iter().any(|doc| doc.alias.as_deref() == Some(&query));
            let mut matches = docs
                .iter()
                .filter_map(|doc| {
                    let score = if query.is_empty() || doc.alias.as_deref() == Some(&query) {
                        0
                    } else if alias_only {
                        return None;
                    } else {
                        let label = normalized(&format!(
                            "{} {} {}",
                            doc.name,
                            doc.version.as_deref().unwrap_or(""),
                            doc.slug
                        ));
                        fuzzy_score(&label, &query)?
                    };
                    Some((!preferred.contains(doc.slug.as_str()), score, doc))
                })
                .collect::<Vec<_>>();
            matches.sort_by_key(|(available, score, _)| (*available, *score));
            props["__hasMore"] = json!(limit < MAX_ENTRY_RESULTS && matches.len() > limit);
            let mut preferred_rows = Vec::new();
            let mut available_rows = Vec::new();
            for (available, _, doc) in matches.into_iter().take(limit) {
                if available {
                    available_rows.push(docset_row(&mut view, doc));
                } else {
                    preferred_rows.push(docset_row(&mut view, doc));
                }
            }
            let sections: Vec<_> = [("Preferred", preferred_rows), ("Available", available_rows)]
                .into_iter()
                .filter(|(_, rows)| !rows.is_empty())
                .map(|(title, rows)| ui::section(title, rows))
                .collect();
            if sections.is_empty() {
                vec![ui::empty(
                    "No Documentation Found",
                    "Try a documentation name or alias.",
                )]
            } else {
                sections
            }
        }
        Err(error) => vec![ui::empty("Could Not Load Documentation", &error)],
    };
    view.finish(state, DOCSET_TITLE, ui::node("List", props, children))
}

fn docset_row(view: &mut ui::View, doc: &Docset) -> Value {
    let title = ui::truncate(&doc.name, 160);
    let version = ui::truncate(doc.version.as_deref().unwrap_or_default(), 45);
    let mut actions = vec![
        view.action("Search Entries", "entries", doc.slug.as_str()),
        view.action(
            "Save as Quick Link",
            "quicklink",
            json!({
                "name":format!("DevDocs {title} {version}").trim(),
                "link":format!("https://devdocs.io/{}/",doc.slug)
            }),
        ),
        view.action("Copy Documentation Slug", "copy", doc.slug.as_str()),
    ];
    if let Some(links) = &doc.links {
        for (raw, title) in [
            (&links.home, "Open Project Home"),
            (&links.code, "Open Project Repository"),
        ] {
            if let Some(url) = raw.as_deref().and_then(ui::safe_url) {
                actions.push(view.action(title, "open", url.as_str()));
            }
        }
    }
    ui::row(&doc.slug, title, version, actions)
}

fn render_entries(
    state: &mut Value,
    slug: &str,
    nested: bool,
    limit: usize,
    data: Result<Arc<Vec<Entry>>, String>,
) -> Value {
    let label = slug.replace('~', " ");
    let title = format!("Search Entries: {label}");
    let mut props = ui::search_props(&format!("Search {label} entries…"), &state["query"]);
    let mut view = ui::View::default();
    let back = nested.then(|| view.action("Back to Documentations", "back", Value::Null));
    let app_primary = state["preferences"]["primaryOpenInAction"] == "app";
    let children = match data {
        Ok(entries) => {
            let query = normalized(ui::text(state, "query").trim());
            let mut matches: Vec<_> = if query.is_empty() {
                entries
                    .iter()
                    .take(MAX_ENTRY_RESULTS)
                    .enumerate()
                    .map(|(index, entry)| (index, index, entry))
                    .collect()
            } else {
                let mut matches = entries
                    .iter()
                    .enumerate()
                    .filter_map(|(index, entry)| {
                        let name = fuzzy_score(&normalized(&entry.name), &query);
                        let kind =
                            fuzzy_score(&normalized(&entry.kind), &query).map(|score| score + 12);
                        name.into_iter()
                            .chain(kind)
                            .min()
                            .map(|score| (score, index, entry))
                    })
                    .collect::<Vec<_>>();
                matches.sort_unstable_by_key(|(score, index, _)| (*score, *index));
                matches
            };
            matches.truncate(MAX_ENTRY_RESULTS);
            props["__hasMore"] = json!(matches.len() > limit);
            let mut rows = Vec::new();
            for (_, index, entry) in matches.into_iter().take(limit) {
                let Some(url) = entry_url(slug, &entry.path) else {
                    continue;
                };
                let actions = if app_primary {
                    vec![
                        view.action("Open in DevDocs", "open-app", url.as_str()),
                        view.action("Open in Browser", "open", url.as_str()),
                    ]
                } else {
                    vec![
                        view.action("Open in Browser", "open", url.as_str()),
                        view.action("Open in DevDocs", "open-app", url.as_str()),
                    ]
                };
                let id = format!("entry-{index}");
                if props["selectedItemId"].is_null() {
                    props["selectedItemId"] = json!(id);
                }
                let mut row = ui::row(&id, ui::truncate(&entry.name, 180), "", actions);
                row["props"]["accessories"] = json!([{"text":ui::truncate(&entry.kind, 100)}]);
                rows.push(row);
            }
            if rows.is_empty() {
                vec![ui::empty(
                    "No Entries Found",
                    "Try a different name or entry type.",
                )]
            } else {
                rows
            }
        }
        Err(error) => vec![ui::empty("Could Not Load Entries", &error)],
    };
    let mut children = children;
    if let Some(back) = back {
        props["backActionId"] = json!(back);
        children.push(ui::row(
            "back-docsets",
            "Back to Documentations",
            "",
            vec![back],
        ));
    }
    view.finish(state, &title, ui::node("List", props, children))
}

fn parse_export(path: PathBuf) -> Result<Vec<String>, String> {
    const MAX_BYTES: u64 = 256 * 1024;
    if !path.is_absolute()
        || !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        return Err("Choose a JSON settings export".into());
    }
    if !path.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err("Could not read the selected JSON file".into());
    }
    let file = File::open(path).map_err(|_| "Could not open the selected JSON file")?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read the settings export")?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Settings export exceeds 256 KiB".into());
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    let export: Value =
        serde_json::from_slice(bytes).map_err(|_| "Settings export contains invalid JSON")?;
    let docs = export["docs"]
        .as_str()
        .ok_or("The export must have a top-level 'docs' string")?;
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    if !docs.trim().is_empty() {
        for slug in docs.split('/') {
            if result.len() >= MAX_PREFERRED || !valid_slug(slug) {
                return Err(
                    "The export contains an invalid or oversized documentation list".into(),
                );
            }
            if seen.insert(slug) {
                result.push(slug.to_owned());
            }
        }
    }
    Ok(result)
}

async fn import_docs(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    action: &str,
) -> CoreResult {
    let mut feedback = None;
    if operation == ACTION {
        if action != "import" {
            return Err("Unknown import action".into());
        }
        let selection = &payload["formValues"]["file"];
        let path = selection
            .as_array()
            .filter(|paths| paths.len() == 1)
            .and_then(|paths| paths[0].as_str())
            .filter(|path| path.len() <= 4096);
        let result = match path {
            Some(path) => {
                let path = PathBuf::from(path);
                tokio::task::spawn_blocking(move || parse_export(path))
                    .await
                    .map_err(|_| "Could not process the settings export")?
            }
            None => Err("Choose one DevDocs JSON export".into()),
        };
        match result {
            Ok(preferred) => {
                let count = preferred.len();
                sdk::update_store(ctx, STORE, move |store| {
                    store["preferred"] = json!(preferred);
                    Ok(())
                })
                .await?;
                let mut response = sdk::unchanged();
                ui::toast(
                    &mut response,
                    "success",
                    "Successfully Imported Documentation",
                    &format!("Saved {count} preferred documentation sets."),
                );
                return Ok(response);
            }
            Err(error) => feedback = Some(error),
        }
    }
    let mut view = ui::View::default();
    view.action_kind("submit-form", "Import", "import", Value::Null);
    let field = ui::node(
        "Form.FilePicker",
        json!({
            "id":"file", "title":"Settings Export", "defaultValue":[],
            "canChooseFiles":true,"canChooseDirectories":false,"allowMultipleSelection":false,
            "info":"Choose the JSON export from the DevDocs Settings page."
        }),
        vec![],
    );
    let mut reply = view.finish(
        state,
        IMPORT_TITLE,
        ui::node("Form", json!({"navigationTitle":IMPORT_TITLE}), vec![field]),
    );
    if let Some(error) = feedback {
        ui::toast(
            &mut reply,
            "failure",
            "Could Not Import Documentation",
            &error,
        );
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_urls_are_scoped_and_preserve_fragments() {
        assert_eq!(
            entry_url("python~3.14", "library/pathlib#pathlib.Path").unwrap(),
            "https://devdocs.io/python~3.14/library/pathlib#pathlib.Path"
        );
        assert!(entry_url("python", "%2e%2e/outside").is_none());
        assert!(entry_url("python", "//example.com/other").is_none());
        assert!(!valid_slug("../python"));
    }

    #[test]
    fn scoring_prefers_exact_and_prefix_matches() {
        assert!(fuzzy_score("array", "array") < fuzzy_score("arraybuffer", "array"));
        assert!(fuzzy_score("arraybuffer", "array") < fuzzy_score("arraybuffer", "abf"));
        assert_eq!(fuzzy_score("array", "xyz"), None);
    }
}
