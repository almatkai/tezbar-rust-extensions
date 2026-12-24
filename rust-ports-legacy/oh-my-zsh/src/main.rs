use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const ID: &str = "com.tezbar.native.ohmyzsh-plugins";
const PAGE_SIZE: usize = 20;
const PLUGIN_ROOT: &str =
    "https://github.com/ohmyzsh/ohmyzsh/tree/2dee1cb94f5221de0bc13f4f3fa3680d58207f9e/plugins/";

fn catalog() -> &'static BTreeMap<String, String> {
    static CATALOG: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../resources/plugins.json"))
            .expect("pinned Oh My Zsh plugin documentation")
    })
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type": kind, "props": props, "children": children})
}

fn render(state: &mut Value, query: &str, page: usize) -> CoreResult {
    let query = query.trim().to_ascii_lowercase();
    let matches: Vec<_> = catalog()
        .iter()
        .filter(|(name, _)| name.to_ascii_lowercase().contains(&query))
        .collect();
    let offset = page.saturating_mul(PAGE_SIZE);
    let mut rows = Vec::new();
    let mut actions = Vec::new();
    let mut visible = Vec::new();

    for (name, markdown) in matches.iter().skip(offset).take(PAGE_SIZE) {
        visible.push(name.as_str());
        let copy = format!("copy:{name}");
        let open = format!("open:{name}");
        actions.push(json!({"id":copy,"title":"Copy Plugin Name","kind":"action"}));
        actions.push(json!({"id":open,"title":"Open in Browser","kind":"action"}));
        rows.push(node(
            "List.Item",
            json!({"id":name,"title":name,"actionIds":[copy,open]}),
            vec![node(
                "List.Item.Detail",
                json!({"markdown":markdown}),
                vec![],
            )],
        ));
    }
    let previous = page > 0;
    let next = offset.saturating_add(PAGE_SIZE) < matches.len();
    for (available, id, title) in [
        (previous, "previous", "Previous page"),
        (next, "next", "Next page"),
    ] {
        if available {
            actions.push(json!({"id":id,"title":title,"kind":"action"}));
            rows.push(node(
                "List.Item",
                json!({"id":id,"title":title,"actionIds":[id]}),
                vec![],
            ));
        }
    }
    if visible.is_empty() {
        rows.push(node(
            "List.EmptyView",
            json!({"title":"No plugins found"}),
            vec![],
        ));
    }
    *state = json!({"query":query,"page":page,"previous":previous,"next":next,"visible":visible});
    let root = node(
        "List",
        json!({"isShowingDetail":true,"filtering":false,"__hasServerSearch":true,
               "searchBarPlaceholder":"Search plugins..."}),
        rows,
    );
    Ok(sdk::view("Search Oh My Zsh Plugins", root, actions))
}

struct OhMyZsh;

impl Extension for OhMyZsh {
    fn id(&self) -> &'static str {
        ID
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
            let page = state["page"].as_u64().unwrap_or(0) as usize;
            let query = state["query"].as_str().unwrap_or("").to_owned();
            match operation {
                "extension:run-command" => render(state, "", 0),
                "extension:search-text-changed" => {
                    let input = payload["searchText"]
                        .as_str()
                        .ok_or("Missing search text")?;
                    if input.len() > 1024 {
                        return Err("Plugin query is too long".into());
                    }
                    render(state, input, 0)
                }
                "extension:invoke-action" => {
                    let action = payload["actionId"]
                        .as_str()
                        .ok_or("Missing plugin action")?;
                    if action == "next" && state["next"] == true {
                        return render(state, &query, page + 1);
                    }
                    if action == "previous" && state["previous"] == true {
                        return render(state, &query, page - 1);
                    }
                    let (kind, name) = action.split_once(':').ok_or("Plugin action expired")?;
                    if !state["visible"]
                        .as_array()
                        .is_some_and(|rows| rows.iter().any(|row| row.as_str() == Some(name)))
                    {
                        return Err("Plugin action expired".into());
                    }
                    let reply = match kind {
                        "copy" => sdk::copy(ctx, name).await?,
                        "open" => sdk::open(ctx, &format!("{PLUGIN_ROOT}{name}")).await?,
                        _ => return Err("Unknown plugin action".into()),
                    };
                    if reply["ok"] != true {
                        return Err("Tezbar could not complete the plugin action".into());
                    }
                    let mut result = render(state, &query, page)?;
                    if kind == "copy" {
                        result["effects"] = json!([{"kind":"hud","title":"Copied plugin name"}]);
                    }
                    Ok(result)
                }
                "extension:refresh-session" => render(state, &query, page),
                _ => Ok(sdk::unchanged()),
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(OhMyZsh).await
}
