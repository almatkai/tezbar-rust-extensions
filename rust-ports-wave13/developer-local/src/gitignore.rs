//! Gitignore: combine templates from github.com/github/gitignore into one file.
//! The collection is downloaded on first use and kept in the extension's data folder.
use crate::{code_block, with_notice};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Cursor, Read},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const ARCHIVE: &str = "https://codeload.github.com/github/gitignore/zip/refs/heads/main";
const ARCHIVE_LIMIT: usize = 16 * 1024 * 1024;
const FILE_LIMIT: u64 = 256 * 1024;
const TOTAL_LIMIT: usize = 4 * 1024 * 1024;
const PAGE: usize = 100;
const EXTENSION: &str = ".gitignore";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Template {
    /// The path in the repository without the extension, for example `Global/macOS`.
    id: String,
    body: String,
}

impl Template {
    fn name(&self) -> &str {
        self.id.rsplit_once('/').map_or(&self.id, |(_, name)| name)
    }

    fn folder(&self) -> &str {
        self.id.rsplit_once('/').map_or("", |(folder, _)| folder)
    }
}

/// Joins a link target to the folder of the link, staying inside the repository.
fn resolve(id: &str, target: &str) -> Option<String> {
    let mut parts: Vec<&str> = id.split('/').collect();
    parts.pop();
    for part in target.trim().split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    Some(parts.join("/").strip_suffix(EXTENSION)?.to_owned())
}

fn unpack(archive: Vec<u8>) -> Result<Vec<Template>, String> {
    let broken = |_| "The downloaded template archive could not be read".to_owned();
    let mut archive = zip::ZipArchive::new(Cursor::new(archive)).map_err(broken)?;
    let mut bodies = BTreeMap::new();
    let mut links = Vec::new();
    let mut total = 0;
    for index in 0..archive.len() {
        let file = archive.by_index(index).map_err(broken)?;
        // Every path starts with a folder named after the branch.
        let Some(id) = file.name().split_once('/').and_then(|(_, path)| path.strip_suffix(EXTENSION)) else {
            continue;
        };
        if id.is_empty() || id.ends_with('/') || file.size() > FILE_LIMIT {
            continue;
        }
        let id = id.to_owned();
        let link = file.unix_mode().is_some_and(|mode| mode & 0o170_000 == 0o120_000);
        let mut bytes = Vec::new();
        file.take(FILE_LIMIT)
            .read_to_end(&mut bytes)
            .map_err(|_| "The downloaded template archive is damaged".to_owned())?;
        total += bytes.len();
        if total > TOTAL_LIMIT {
            return Err("The template archive is larger than expected".into());
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if link {
            links.push((id, text));
        } else {
            bodies.insert(id, text);
        }
    }
    for (id, target) in links {
        if let Some(body) = resolve(&id, &target).and_then(|target| bodies.get(&target).cloned()) {
            bodies.insert(id, body);
        }
    }
    if bodies.is_empty() {
        return Err("The downloaded archive holds no templates".into());
    }
    let mut templates: Vec<_> = bodies.into_iter().map(|(id, body)| Template { id, body }).collect();
    templates.sort_by_key(|t| (t.name().to_lowercase(), t.id.clone()));
    Ok(templates)
}

/// The merged file: each template under a line with its name.
fn combine(templates: &[&Template]) -> String {
    templates
        .iter()
        .map(|t| format!("# === {} ===\n{}\n", t.name(), t.body.trim_end()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn preview(templates: &[&Template], limit: usize) -> String {
    let names: Vec<_> = templates.iter().map(|t| ui::escape_markdown(t.name())).collect();
    let text = combine(templates);
    let note = if text.len() > limit { "\n\nThe preview is shortened. Copy gives the whole file." } else { "" };
    format!("### {}\n\n{}{note}", names.join(", "), code_block(&text, limit))
}

struct Library {
    templates: Vec<Template>,
    updated: Option<i64>,
}

async fn load(ctx: &ExtensionContext) -> Library {
    let mut store = sdk::read_store(ctx, "templates").await.unwrap_or_default();
    Library {
        templates: serde_json::from_value(store["templates"].take()).unwrap_or_default(),
        updated: store["updated"].as_i64(),
    }
}

async fn download(ctx: &ExtensionContext) -> Result<Library, String> {
    let reply = web::Request::get(ARCHIVE).limit(ARCHIVE_LIMIT).timeout(40).follow().send().await?.success()?;
    let templates = tokio::task::spawn_blocking(move || unpack(reply.body))
        .await
        .map_err(|_| "The template archive could not be read".to_owned())??;
    let updated = Utc::now().timestamp_millis();
    let saved = json!({"templates": templates, "updated": updated});
    sdk::update_store(ctx, "templates", move |store| {
        *store = saved;
        Ok(())
    })
    .await
    .map_err(|_| "The templates could not be saved on this computer".to_owned())?;
    Ok(Library { templates, updated: Some(updated) })
}

fn strings(value: &Value) -> BTreeSet<String> {
    value.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

async fn favourites(ctx: &ExtensionContext) -> BTreeSet<String> {
    strings(&sdk::read_store(ctx, "favorites").await.unwrap_or_default()["ids"])
}

fn enabled(payload: &Value, preference: &str) -> bool {
    payload["preferences"][preference].as_bool().unwrap_or(true)
}

fn age(updated: Option<i64>) -> String {
    updated.and_then(DateTime::from_timestamp_millis).map_or_else(String::new, |time| {
        format!("Last updated {}", time.with_timezone(&Local).format("%b %-d, %Y, %H:%M"))
    })
}

struct Screen<'a> {
    view: ui::View,
    detail: bool,
    selected: BTreeSet<String>,
    favourites: &'a BTreeSet<String>,
}

impl Screen<'_> {
    /// Copy, paste and preview for a set of templates.
    fn outputs(&mut self, templates: &[&Template]) -> Vec<String> {
        let ids: Vec<_> = templates.iter().map(|t| t.id.as_str()).collect();
        [("Copy to Clipboard", "copy"), ("Paste to App", "paste"), ("Preview", "preview")]
            .map(|(title, verb)| self.view.action(title, verb, json!(ids)))
            .to_vec()
    }

    fn row(&mut self, template: &Template) -> Value {
        let id = template.id.as_str();
        let (selected, favourite) = (self.selected.contains(id), self.favourites.contains(id));
        let mut actions = vec![
            self.view.action(if selected { "Deselect" } else { "Select" }, "toggle", id),
            self.view.action(
                if favourite { "Remove from Favourites" } else { "Add to Favourites" },
                "favourite",
                id,
            ),
        ];
        actions.extend(self.outputs(&[template]));
        let mut row = ui::list_item(id, template.name(), "", Some(template.folder()), actions);
        row["props"]["icon"] = match (selected, favourite) {
            (true, _) => json!({"source": "Checkmark", "tintColor": "green"}),
            (_, true) => json!("Star"),
            _ => json!("Circle"),
        };
        self.with_detail(row, preview(&[template], 12_000))
    }

    fn with_detail(&self, mut row: Value, markdown: String) -> Value {
        if self.detail {
            row["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![])]);
        }
        row
    }
}

fn matches(template: &Template, query: &str) -> bool {
    let text = template.id.to_lowercase();
    query.split_whitespace().all(|word| text.contains(word))
}

fn list(state: &mut Value, payload: &Value, library: &Library, favourites: &BTreeSet<String>) -> Value {
    let mut screen = Screen {
        view: ui::View::default(),
        detail: enabled(payload, "listdetail"),
        selected: strings(&state["selected"]),
        favourites,
    };
    let query = ui::text(state, "query").trim().to_lowercase();
    let limit = state["limit"].as_u64().map_or(PAGE, |n| n as usize);
    let mut sections = Vec::new();
    let chosen: Vec<_> = library.templates.iter().filter(|t| screen.selected.contains(&t.id)).collect();
    let mut first = Vec::new();
    if !chosen.is_empty() {
        if "create .gitignore".contains(&query) {
            let actions = screen.outputs(&chosen);
            let count = format!("{} selected", chosen.len());
            let mut row = ui::list_item("create", "Create .gitignore", "", Some(&count), actions);
            row["props"]["icon"] = json!("Document");
            first.push(screen.with_detail(row, preview(&chosen, 100_000)));
        }
    } else if "refresh".contains(&query) {
        let action = screen.view.action("Refresh", "refresh", Value::Null);
        let updated = age(library.updated);
        let subtitle = if screen.detail { "" } else { updated.as_str() };
        let mut row = ui::list_item("refresh", "Refresh", subtitle, None, vec![action]);
        row["props"]["icon"] = json!("Download");
        first.push(screen.with_detail(row, format!("### {updated}")));
    }
    if !first.is_empty() {
        sections.push(ui::section("", first));
    }
    let mut groups: [(&str, Vec<&Template>); 3] =
        [("Favourites", vec![]), ("Selected", vec![]), ("Available", vec![])];
    for template in library.templates.iter().filter(|t| matches(t, &query)) {
        let group = if favourites.contains(&template.id) {
            0
        } else if screen.selected.contains(&template.id) {
            1
        } else {
            2
        };
        groups[group].1.push(template);
    }
    let total: usize = groups.iter().map(|(_, rows)| rows.len()).sum();
    let mut room = limit;
    for (title, templates) in groups {
        let rows: Vec<_> = templates.into_iter().take(room).map(|t| screen.row(t)).collect();
        room -= rows.len();
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    if total == 0 {
        let refresh = screen.view.action("Refresh", "refresh", Value::Null);
        sections.push(ui::empty("List.EmptyView", "No matching templates", "Try another name.", &[refresh]));
    }
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "Search templates",
            "isShowingDetail": screen.detail,
            "__hasServerSearch": true,
            "filtering": false,
            "pagination": {"hasMore": total > limit, "pageSize": PAGE},
        }),
        sections,
    );
    screen.view.finish(state, "Gitignore", root)
}

fn unavailable(state: &mut Value, reason: &str) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let root = ui::node(
        "List",
        json!({"__hasServerSearch": true, "filtering": false}),
        vec![ui::empty("List.EmptyView", "Could not download the templates", reason, &[refresh])],
    );
    view.finish(state, "Gitignore", root)
}

fn pick<'a>(library: &'a Library, ids: &BTreeSet<String>) -> Vec<&'a Template> {
    library.templates.iter().filter(|t| ids.contains(&t.id)).collect()
}

fn detail(state: &mut Value, library: &Library) -> Value {
    let ids = strings(&state["preview"]);
    let templates = pick(library, &ids);
    let mut view = ui::View::default();
    let copy = view.action("Copy to Clipboard", "copy", json!(ids));
    let paste = view.action("Paste to App", "paste", json!(ids));
    let root = ui::node(
        "Detail",
        json!({
            "markdown": preview(&templates, 200_000),
            "navigationTitle": "Gitignore Preview",
            "actionIds": [copy, paste],
            "backActionId": view.callback("back", Value::Null),
        }),
        vec![],
    );
    view.finish(state, "Gitignore Preview", root)
}

/// Selects every favourite that still exists, when the setting asks for it.
fn select_favourites(state: &mut Value, payload: &Value, library: &Library, favourites: &BTreeSet<String>) {
    if enabled(payload, "autoselect") {
        let mut selected = strings(&state["selected"]);
        selected.extend(pick(library, favourites).iter().map(|t| t.id.clone()));
        state["selected"] = json!(selected);
    }
}

async fn render(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    let library = load(ctx).await;
    let mut reply = if library.templates.is_empty() {
        unavailable(state, "Choose Refresh to download them.")
    } else if state["preview"].is_array() {
        detail(state, &library)
    } else {
        list(state, payload, &library, &favourites(ctx).await)
    };
    reply["refreshMs"] = Value::Null;
    reply
}

/// Downloads the collection. The selection starts again, and an older copy stays on failure.
async fn refresh(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    match download(ctx).await {
        Ok(library) => {
            state["selected"] = json!([]);
            select_favourites(state, payload, &library, &favourites(ctx).await);
            with_notice(render(ctx, payload, state).await, "Downloaded the latest templates", true)
        }
        Err(reason) if load(ctx).await.templates.is_empty() => {
            let mut reply = unavailable(state, &reason);
            reply["refreshMs"] = Value::Null;
            reply
        }
        Err(reason) => {
            let text = format!("Could not refresh. {reason}");
            with_notice(render(ctx, payload, state).await, &text, false)
        }
    }
}

async fn output(ctx: &ExtensionContext, verb: &str, ids: &BTreeSet<String>) -> CoreResult {
    let library = load(ctx).await;
    let templates = pick(&library, ids);
    if templates.is_empty() {
        return Ok(sdk::no_view("That template is no longer in the collection"));
    }
    let text = combine(&templates);
    if verb == "copy" {
        ui::checked(sdk::copy(ctx, &text).await?, "Tezbar could not write to the clipboard")?;
        Ok(sdk::no_view("Copied to the clipboard"))
    } else {
        let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
        ui::checked(reply, "Tezbar could not paste into the app")?;
        Ok(sdk::no_view("Pasted into the app"))
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"selected": [], "query": ui::text(payload, "searchText"), "limit": PAGE});
            let library = load(ctx).await;
            if library.templates.is_empty() {
                return Ok(refresh(ctx, payload, state).await);
            }
            select_favourites(state, payload, &library, &favourites(ctx).await);
        }
        "extension:search-text-changed" => {
            state["query"] = json!(ui::text(payload, "searchText"));
            state["limit"] = json!(PAGE);
        }
        "extension:load-more" => {
            state["limit"] = json!(state["limit"].as_u64().unwrap_or(0) + PAGE as u64);
        }
        "extension:refresh-session" => {}
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            match verb.as_str() {
                "copy" | "paste" => return output(ctx, &verb, &strings(&data)).await,
                "refresh" => return Ok(refresh(ctx, payload, state).await),
                "preview" => state["preview"] = data,
                "back" => state["preview"] = Value::Null,
                "toggle" => {
                    let mut selected = strings(&state["selected"]);
                    let id = data.as_str().unwrap_or_default();
                    if !selected.remove(id) {
                        selected.insert(id.to_owned());
                    }
                    state["selected"] = json!(selected);
                }
                "favourite" => {
                    let id = data.as_str().unwrap_or_default().to_owned();
                    let added = id.clone();
                    let store = sdk::update_store(ctx, "favorites", move |store| {
                        let mut ids = strings(&store["ids"]);
                        if !ids.remove(&id) {
                            ids.insert(id);
                        }
                        store["ids"] = json!(ids);
                        Ok(())
                    })
                    .await?;
                    if enabled(payload, "autoselect") && strings(&store["ids"]).contains(&added) {
                        let mut selected = strings(&state["selected"]);
                        selected.insert(added);
                        state["selected"] = json!(selected);
                    }
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(render(ctx, payload, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn archive(files: &[(&str, &str)], links: &[(&str, &str)]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(vec![]));
        for (name, body) in files {
            writer.start_file(*name, SimpleFileOptions::default()).unwrap();
            writer.write_all(body.as_bytes()).unwrap();
        }
        for (name, target) in links {
            writer.add_symlink(*name, *target, SimpleFileOptions::default()).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn only_templates_are_unpacked_and_links_are_followed() {
        let templates = unpack(archive(
            &[
                ("gitignore-main/README.md", "read"),
                ("gitignore-main/.gitignore", "own"),
                ("gitignore-main/Rust.gitignore", "target/\n"),
                ("gitignore-main/Global/macOS.gitignore", ".DS_Store"),
                ("gitignore-main/community/Привет.gitignore", "данные 😀"),
                ("top.gitignore", "outside"),
            ],
            &[
                ("gitignore-main/Alias.gitignore", "Rust.gitignore"),
                ("gitignore-main/community/Mac.gitignore", "../Global/macOS.gitignore"),
                ("gitignore-main/Bad.gitignore", "../../../etc/passwd"),
            ],
        ))
        .unwrap();
        let found: Vec<_> = templates.iter().map(|t| (t.name(), t.folder(), t.body.as_str())).collect();
        assert_eq!(
            found,
            [
                ("Alias", "", "target/\n"),
                ("Mac", "community", ".DS_Store"),
                ("macOS", "Global", ".DS_Store"),
                ("Rust", "", "target/\n"),
                ("Привет", "community", "данные 😀"),
            ]
        );
    }

    #[test]
    fn a_broken_or_empty_archive_is_an_error() {
        assert!(unpack(b"not a zip".to_vec()).is_err());
        assert!(unpack(archive(&[("main/readme.txt", "x")], &[])).is_err());
    }

    #[test]
    fn templates_are_joined_under_their_names() {
        let make = |id: &str, body: &str| Template { id: id.into(), body: body.into() };
        let (rust, mac) = (make("Rust", "target/\n\n"), make("Global/macOS", ".DS_Store"));
        assert_eq!(combine(&[&rust, &mac]), "# === Rust ===\ntarget/\n\n# === macOS ===\n.DS_Store\n");
        assert!(matches(&mac, "global mac"));
        assert!(!matches(&rust, "global"));
        assert!(preview(&[&make("A*b", &"x".repeat(500))], 100).contains("shortened"));
    }
}
