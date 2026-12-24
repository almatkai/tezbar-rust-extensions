use crate::{acknowledged, node, toast, RUN};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    OnceLock,
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

pub struct TypeSnob;

const ALL: &str = "Show All";
const MAX_QUERY_BYTES: usize = 1024;
const MAX_RICH_BYTES: usize = 256;
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";

#[derive(Deserialize)]
struct Catalog {
    sections: Vec<Section>,
}

#[derive(Deserialize)]
struct Section {
    title: String,
    characters: Vec<Character>,
}

#[derive(Deserialize)]
struct Character {
    label: String,
    value: String,
    html: String,
    example: Option<String>,
    #[serde(default)]
    keywords: Vec<String>,
    icons: Option<Icons>,
}

#[derive(Deserialize)]
struct Icons {
    light: String,
    dark: String,
}

fn sections() -> &'static [Section] {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    &CATALOG
        .get_or_init(|| {
            serde_json::from_str(include_str!("../type-snob/resources/characters.json"))
                .expect("valid pinned Type Snob character catalog")
        })
        .sections
}

impl Extension for TypeSnob {
    fn id(&self) -> &'static str {
        "com.tezbar.native.type-snob"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        &["index"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match operation {
                RUN => {
                    let launch = &payload["launchContext"];
                    *state = json!({
                        "query": query(&launch["searchText"]).unwrap_or(""),
                        "section": section(&launch["section"]).unwrap_or(ALL),
                    });
                    let view = render(state, ctx.platform.contains("windows"));
                    if launch["selectionUnavailable"] == true {
                        return Ok(toast(
                            view,
                            "failure",
                            "Selection unavailable",
                            "Select up to 1,024 bytes of text in the active application.",
                        ));
                    }
                    return Ok(view);
                }
                SEARCH => state["query"] = json!(query(&payload["searchText"])?),
                ACTION => {
                    if let Some(reply) = action(ctx, payload, state).await? {
                        return Ok(reply);
                    }
                }
                "extension:refresh-session" => (),
                "extension:dispose-session" => return Ok(sdk::unchanged()),
                _ => return Err("Unsupported operation".into()),
            }
            Ok(render(state, ctx.platform.contains("windows")))
        })
    }
}

fn query(value: &Value) -> Result<&str, String> {
    value
        .as_str()
        .filter(|text| text.len() <= MAX_QUERY_BYTES)
        .ok_or_else(|| "Invalid or oversized search text".into())
}

fn section(value: &Value) -> Result<&str, String> {
    value
        .as_str()
        .filter(|name| *name == ALL || sections().iter().any(|group| group.title == *name))
        .ok_or_else(|| "Unknown section".into())
}

async fn action(
    ctx: &ExtensionContext,
    payload: &Value,
    state: &mut Value,
) -> Result<Option<Value>, String> {
    let id = payload["actionId"].as_str().ok_or("Missing action ID")?;
    let route = state["actions"]
        .get(id)
        .ok_or("Action is no longer available")?;
    let content = &route["content"];
    let (method, params) = match route["verb"].as_str() {
        Some("section") => {
            state["section"] = json!(section(&payload["formValues"]["value"])?);
            return Ok(None);
        }
        Some("selection") => {
            search_selected_text(ctx, state).await?;
            return Ok(Some(sdk::unchanged()));
        }
        Some("copy" | "entity" | "rich") => ("host.clipboard.write", content.clone()),
        Some("paste") => ("host.clipboard.pasteText", content.clone()),
        _ => return Err("Unknown action".into()),
    };
    acknowledged(
        ctx.host(method, params).await,
        "Could not complete the clipboard action",
    )?;
    Ok(Some(sdk::unchanged()))
}

async fn search_selected_text(ctx: &ExtensionContext, state: &Value) -> Result<(), String> {
    // beta.24 reads from the frontmost app. Hiding invalidates the current
    // view's outstanding replies, so open a fresh instance with its new query.
    acknowledged(
        ctx.host("host.window.visibility", json!({"visible": false}))
            .await,
        "Could not focus the previous application",
    )?;
    let selected = ctx
        .host("host.selection.read", json!({"kind": "text"}))
        .await;
    let found = selected
        .as_ref()
        .ok()
        .and_then(|value| value.as_str().or_else(|| value["text"].as_str()))
        .filter(|text| !text.is_empty() && text.len() <= MAX_QUERY_BYTES);
    let launch = ctx
        .host(
            "host.window.launchCommand",
            json!({
                "commandName": "index",
                "launchContext": {
                    "searchText": found.unwrap_or_else(|| state["query"].as_str().unwrap_or("")),
                    "section": state["section"],
                    "selectionUnavailable": found.is_none()
                }
            }),
        )
        .await;
    if let Err(error) = acknowledged(launch, "Could not reopen Type Snob") {
        let _ = ctx
            .host("host.window.visibility", json!({"visible": true}))
            .await;
        return Err(error);
    }
    Ok(())
}

fn matches_query(character: &Character, query: &str) -> bool {
    if query.is_empty() || character.value == query {
        return true;
    }
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return false;
    }
    let label = character.label.to_lowercase();
    let entity = character.html.to_lowercase();
    let keywords: Vec<_> = character
        .keywords
        .iter()
        .map(|word| word.to_lowercase())
        .collect();
    query.split_whitespace().all(|token| {
        label.contains(token)
            || entity.contains(token)
            || keywords.iter().any(|keyword| keyword.contains(token))
            || character.value.contains(token)
            || label
                .split_whitespace()
                .any(|word| subsequence(token, word))
    })
}

fn subsequence(token: &str, word: &str) -> bool {
    let mut chars = word.chars();
    token.chars().count() >= 3
        && token
            .chars()
            .all(|expected| chars.any(|actual| actual == expected))
}

#[derive(Default)]
struct Actions {
    entries: Vec<Value>,
    routes: Map<String, Value>,
}

impl Actions {
    fn bind(&mut self, title: &str, verb: &str, content: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("type-snob-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.entries
            .push(json!({"id": id, "title": title, "kind": "Action"}));
        self.routes
            .insert(id.clone(), json!({"verb": verb, "content": content}));
        id
    }
}

fn row(
    group_index: usize,
    index: usize,
    character: &Character,
    actions: &mut Actions,
    windows: bool,
) -> Value {
    let mut ids = vec![
        actions.bind(
            "Copy to Clipboard",
            "copy",
            json!({"text": character.value}),
        ),
        actions.bind(
            "Paste in Active App",
            "paste",
            json!({"text": character.value}),
        ),
        actions.bind(
            "Copy HTML Entity",
            "entity",
            json!({"text": character.html}),
        ),
    ];
    actions.entries.last_mut().expect("entity action")["shortcut"] = json!({
        "modifiers": if windows { ["ctrl", "alt"] } else { ["cmd", "opt"] },
        "key": "c"
    });
    // The HTML flavor contains only the immutable, pinned entity, never search
    // input or form values. A short, plain-text fallback travels alongside it.
    let html = format!("<span>{}</span>", character.html);
    if html.len() + character.value.len() <= MAX_RICH_BYTES {
        ids.push(actions.bind(
            "Copy as Rich Text",
            "rich",
            json!({
                "text": character.value,
                "html": html
            }),
        ));
    }
    let mut props = json!({
        "id": format!("character-{group_index}-{index}"),
        "title": character.value,
        "subtitle": character.label,
        "actionIds": ids,
    });
    if let Some(icons) = &character.icons {
        props["title"] = json!(character.label);
        props["subtitle"] = Value::Null;
        props["icon"] = json!({"source": {"light": icons.light, "dark": icons.dark}});
    }
    let mut markdown = format!("# {}\n\n---\n\n## {}", character.value, character.label);
    if let Some(example) = &character.example {
        markdown.push_str("\n\n> Example: ");
        markdown.push_str(example);
    }
    let metadata = node(
        "List.Item.Detail.Metadata",
        json!({}),
        vec![node(
            "List.Item.Detail.Metadata.Label",
            json!({"title": "HTML", "text": character.html}),
            vec![],
        )],
    );
    let detail = node(
        "List.Item.Detail",
        json!({"markdown": markdown}),
        vec![metadata],
    );
    node("List.Item", props, vec![detail])
}

fn render(state: &mut Value, windows: bool) -> Value {
    let query = state["query"].as_str().unwrap_or("");
    let selected = state["section"].as_str().unwrap_or(ALL);
    let mut actions = Actions::default();
    let filter = actions.bind("Filter by Section", "section", Value::Null);
    let selection = actions.bind("Search Selected Text", "selection", Value::Null);
    let options = std::iter::once(ALL)
        .chain(sections().iter().map(|group| group.title.as_str()))
        .map(|name| {
            node(
                "List.Dropdown.Item",
                json!({"title":name, "value": name}),
                vec![],
            )
        })
        .collect();
    let dropdown = node(
        "List.Dropdown",
        json!({
            "tooltip": "Filter by Section", "value": selected, "actionId": filter
        }),
        options,
    );
    let mut groups = Vec::new();
    for (group_index, group) in sections().iter().enumerate() {
        if selected != ALL && group.title != selected {
            continue;
        }
        let rows: Vec<_> = group
            .characters
            .iter()
            .enumerate()
            .filter(|(_, character)| matches_query(character, query))
            .map(|(index, character)| row(group_index, index, character, &mut actions, windows))
            .collect();
        if !rows.is_empty() {
            groups.push(node("List.Section", json!({"title": group.title}), rows));
        }
    }
    if groups.is_empty() {
        groups.push(node(
            "List.EmptyView",
            json!({"title": "No Matching Characters"}),
            vec![],
        ));
    }
    let root = node(
        "List",
        json!({
            "searchBarPlaceholder": "Search characters or HTML entities",
            "searchText": query,
            "isShowingDetail": true,
            "filtering": false,
            "__hasServerSearch": true,
            "searchBarAccessory": dropdown,
            "actionIds": [selection]
        }),
        groups,
    );
    state["actions"] = Value::Object(actions.routes);
    sdk::view("Copy Character", root, actions.entries)
}
