mod cursor;
mod docker;
mod net;
mod product;

use reqwest::{Client, Url};
use serde_json::{json, Map, Value};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicU64, Ordering},
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const MAX_ROWS: usize = 200;
const PAGE: usize = 30;
const BODY_LIMIT: usize = 24_000;
const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";
const MORE: &str = "extension:load-more";
const DISPOSE: &str = "extension:dispose-session";

#[derive(Clone, Copy)]
pub enum Port {
    ProductHunt,
    DockerHub,
    CursorDirectory,
}

struct Adapter(Port, Client);

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        match self.0 {
            Port::ProductHunt => "com.tezbar.native.producthunt",
            Port::DockerHub => "com.tezbar.native.dockerhub",
            Port::CursorDirectory => "com.tezbar.native.cursor-directory",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self.0 {
            Port::ProductHunt => &["frontpage"],
            Port::DockerHub => &[
                "search-image",
                "search-repository",
                "search-extension",
                "search-plugin",
                "manage-access-token",
            ],
            Port::CursorDirectory => &["index", "youtube", "projects"],
        }
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        op: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move { self.dispatch(ctx, command, op, payload, state).await })
    }
}

impl Adapter {
    async fn dispatch(
        &self,
        ctx: &ExtensionContext,
        command: &str,
        op: &str,
        payload: &Value,
        state: &mut Value,
    ) -> CoreResult {
        match op {
            DISPOSE => {
                *state = Value::Null;
                return Ok(sdk::unchanged());
            }
            RUN => *state = json!({"query":"","limit":PAGE}),
            SEARCH if text(payload, "searchText").len() > 512 => {
                return Ok(list(
                    state,
                    title(command),
                    vec![],
                    self.0,
                    command,
                    Some("Search text is too long"),
                ));
            }
            SEARCH => {
                state["query"] = json!(text(payload, "searchText"));
                state["limit"] = json!(PAGE);
            }
            REFRESH => {
                state["catalog"] = Value::Null;
                state["hubSession"] = Value::Null;
            }
            MORE => {
                let limit = state["limit"].as_u64().unwrap_or(PAGE as u64) as usize;
                state["limit"] = json!((limit + PAGE).min(MAX_ROWS));
            }
            ACTION => {
                let route = state["actions"]
                    .get(text(payload, "actionId"))
                    .cloned()
                    .ok_or("Action is no longer available")?;
                let target = text(&route, "target");
                match text(&route, "verb") {
                    "open" => return effect(sdk::open(ctx, target).await),
                    "copy" => return effect(sdk::copy(ctx, target).await),
                    "project" => return cursor::open_project(ctx, state, target).await,
                    "detail" => {
                        let mut selected = route["target"].clone();
                        if matches!(self.0, Port::ProductHunt) {
                            product::enrich(&self.1, state, &mut selected).await;
                        } else if command == "search-extension" {
                            docker::enrich_extension(&self.1, &mut selected).await;
                        }
                        return Ok(detail(state, &selected));
                    }
                    "tags" => {
                        state["previousQuery"] = state["query"].clone();
                        state["tags"] = route["target"].clone();
                        state["query"] = json!("");
                        state["limit"] = json!(PAGE);
                    }
                    "back" => {
                        if state["tags"].is_object() {
                            state["query"] = state["previousQuery"].take();
                        }
                        state["tags"] = Value::Null;
                    }
                    "detail-back" => {}
                    "retry" => {
                        state["catalog"] = Value::Null;
                        state["hubSession"] = Value::Null;
                    }
                    _ => return Err("Unknown action".into()),
                }
            }
            _ => return Err("Unsupported operation".into()),
        }

        // Every rendered view replaces its action table. Provider errors get a new empty view.
        state["actions"] = Value::Null;
        let prefs = &payload["preferences"];
        if prefs.is_object() && state["preferences"] != *prefs {
            state["preferences"] = prefs.clone();
            state["catalog"] = Value::Null;
            state["hubSession"] = Value::Null;
            if op != RUN {
                state["tags"] = Value::Null;
            }
        }
        let result = match self.0 {
            Port::ProductHunt => product::load(&self.1, state).await,
            Port::DockerHub => docker::load(&self.1, command, state).await,
            Port::CursorDirectory => cursor::load(&self.1, command, state).await,
        };
        match result {
            Ok((title, rows)) => Ok(list(state, title, rows, self.0, command, None)),
            Err(message) => Ok(list(
                state,
                title(command),
                vec![],
                self.0,
                command,
                Some(&message),
            )),
        }
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(Adapter(port, net::client()?)).await
}

pub(crate) type Catalog = Result<(&'static str, Vec<Value>), String>;

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

pub(crate) fn bounded(text: &str, max: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .scan(0, |size, c| {
            *size += c.len_utf8();
            (*size <= max).then_some(c)
        })
        .collect()
}

pub(crate) fn identifier(v: &str, limit: usize, valid: impl Fn(u8) -> bool) -> bool {
    !v.is_empty() && v.len() <= limit && v != "." && v != ".." && v.bytes().all(valid)
}

pub(crate) fn web_url(raw: &str) -> Option<String> {
    if raw.len() > 2048 || raw.chars().any(char::is_control) {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none())
    .then(|| url.into())
}

pub(crate) fn entry(id: &str, title: &str, subtitle: &str, body: &str, link: &str) -> Value {
    json!({"id":id,"title":bounded(title,200),"subtitle":bounded(subtitle,400),
        "body":bounded(body,BODY_LIMIT),"url":link})
}

pub(crate) fn array(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

pub(crate) fn title(command: &str) -> &'static str {
    match command {
        "frontpage" => "Product Hunt",
        "index" => "Cursor Rules",
        "youtube" => "Cursor Videos",
        "projects" => "Cursor Projects",
        "search-image" => "Docker Hub Images",
        "search-extension" => "Docker Hub Extensions",
        "search-plugin" => "Docker Hub Plugins",
        "search-repository" => "Docker Hub Repositories",
        _ => "Docker Hub Access Tokens",
    }
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn action(&mut self, title: &str, verb: &str, target: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb":verb,"target":target}));
        self.actions
            .push(json!({"id":id,"title":title,"kind":"Action"}));
        id
    }

    fn links(&mut self, row: &Value, ids: &mut Vec<String>) {
        if !text(row, "url").is_empty() {
            ids.push(self.action("Open in Browser", "open", row["url"].clone()));
            ids.push(self.action("Copy URL", "copy", row["url"].clone()));
        }
        if !text(row, "website").is_empty() {
            ids.push(self.action("Open Product Website", "open", row["website"].clone()));
        }
        if !text(row, "copy").is_empty() {
            ids.push(self.action(text(row, "copyLabel"), "copy", row["copy"].clone()));
        }
        if let Some(image) = row["image"].as_str() {
            ids.push(self.action(
                "Copy Pull Command",
                "copy",
                json!(format!("docker pull {image}")),
            ));
            ids.push(self.action("Copy Image Name", "copy", json!(image)));
        }
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }
}

fn effect(result: CoreResult) -> CoreResult {
    let reply = result?;
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not complete the action".into());
    }
    Ok(sdk::unchanged())
}

fn detail(state: &mut Value, row: &Value) -> Value {
    let mut view = View::default();
    let mut ids = Vec::new();
    view.links(row, &mut ids);
    let back = view.action("Back to Results", "detail-back", Value::Null);
    // Display provider text as a code block so embedded image links and HTML never load.
    let plain = text(row, "body");
    let fence = "~".repeat(
        plain
            .split(|c| c != '~')
            .map(str::len)
            .max()
            .unwrap_or(0)
            .min(64)
            + 3,
    );
    let plain = if plain.contains(&fence) {
        plain.replace('~', "∼")
    } else {
        plain.to_owned()
    };
    let markdown = format!("{fence}text\n{plain}\n{fence}");
    view.finish(
        state,
        text(row, "title"),
        node(
            "Detail",
            json!({"markdown":markdown,"backActionId":back}),
            vec![],
        ),
    )
}

fn list(
    state: &mut Value,
    title: &str,
    rows: Vec<Value>,
    port: Port,
    command: &str,
    error: Option<&str>,
) -> Value {
    let mut view = View::default();
    let query = text(state, "query");
    let limit = state["limit"].as_u64().unwrap_or(PAGE as u64) as usize;
    let mut seen = HashSet::new();
    let in_tags = state["tags"].is_object();
    let manage_tokens = matches!(port, Port::DockerHub) && command == "manage-access-token";
    let mut unique = rows
        .into_iter()
        .filter(|r| seen.insert(text(r, "id").to_owned()));
    let mut children: Vec<_> = unique.by_ref().take(limit).map(|row| {
        let mut ids = Vec::new();
        if let Some(project) = row["project"].as_str() {
            ids.push(view.action("Open Project", "project", json!(project)));
        } else if !text(&row, "body").is_empty() {
            ids.push(view.action("Show Details", "detail", row.clone()));
        }
        view.links(&row, &mut ids);
        if row["repository"].is_object() {
            ids.push(view.action("Show Tags", "tags", row["repository"].clone()));
        }
        if in_tags {
            ids.push(view.action("Back to Results", "back", Value::Null));
        }
        if manage_tokens {
            ids.push(view.action("Manage Tokens in Docker Hub", "open", json!("https://app.docker.com/settings/personal-access-tokens")));
        }
        node("List.Item", json!({"id":row["id"],"title":row["title"],"subtitle":row["subtitle"],"actionIds":ids}), vec![])
    }).collect();
    if children.is_empty() {
        children.push(node(
            "List.EmptyView",
            json!({"title":error.unwrap_or("No results")}),
            vec![],
        ));
        if in_tags {
            view.action("Back to Results", "back", Value::Null);
        }
    }
    if error.is_some() {
        view.action("Retry", "retry", Value::Null);
    }
    if (manage_tokens && !children.iter().any(|node| node["type"] == "List.Item"))
        || (matches!(port, Port::CursorDirectory) && command == "index" && error.is_some())
    {
        let (label, url) = if command == "manage-access-token" {
            (
                "Manage Tokens in Docker Hub",
                "https://app.docker.com/settings/personal-access-tokens",
            )
        } else {
            ("Open Cursor Directory", "https://cursor.directory/rules")
        };
        view.action(label, "open", json!(url));
    }
    let mut props = json!({"searchBarPlaceholder":"Search…","searchText":query,"filtering":false,"__hasServerSearch":true});
    if in_tags {
        props["backActionId"] = json!(view.action("Back to Results", "back", Value::Null));
    }
    let has_more = unique.next().is_some();
    props["__hasMore"] = json!(has_more);
    props["pagination"] = json!({"hasMore":has_more});
    view.finish(state, title, node("List", props, children))
}

pub(crate) fn filtered(catalog: &Value, query: &str) -> Vec<Value> {
    let query = query.trim().to_lowercase();
    array(catalog)
        .filter(|row| {
            let haystack = ["title", "subtitle", "id", "keywords"]
                .map(|k| text(row, k))
                .join(" ")
                .to_lowercase();
            query.split_whitespace().all(|part| haystack.contains(part))
        })
        .take(MAX_ROWS)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_links_and_control_characters_are_rejected() {
        for value in [
            "javascript:alert(1)",
            "https://secret@host.test",
            "https://host.test:99/",
            "https://host.test/\n",
        ] {
            assert!(web_url(value).is_none());
        }
        assert_eq!(bounded("α\u{0000}βγ", 4), "αβ");
    }

    #[test]
    fn only_current_actions_are_kept() {
        let mut state = json!({"query":""});
        let row = entry("one", "One", "", "Detail", "https://example.com/");
        let first = list(
            &mut state,
            "Test",
            vec![row.clone()],
            Port::ProductHunt,
            "frontpage",
            None,
        );
        let id = text(&first["actions"][0], "id");
        assert!(state["actions"].get(id).is_some());
        let _ = detail(&mut state, &row);
        assert!(state["actions"].get(id).is_none());
    }
}
