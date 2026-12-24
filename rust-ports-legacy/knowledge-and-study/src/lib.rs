pub mod browser;
pub mod ui;

use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use url::Url;

pub fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

pub fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind, "props":props, "children":children})
}

pub fn action(id: &str, title: &str, kind: &str) -> Value {
    json!({"id":id, "title":title, "kind":kind})
}

pub fn field(kind: &str, id: &str, title: &str, value: &str) -> Value {
    node(kind, json!({"id":id, "title":title, "value":value}), vec![])
}

pub fn row(
    id: &str,
    title: &str,
    subtitle: &str,
    actions: &[String],
    children: Vec<Value>,
) -> Value {
    node(
        "List.Item",
        json!({"id":id, "title":title, "subtitle":subtitle, "actionIds":actions}),
        children,
    )
}

pub fn list(
    title: &str,
    query: &str,
    actions: Vec<Value>,
    mut rows: Vec<Value>,
    control: Option<Value>,
) -> Value {
    if rows.is_empty() {
        rows.push(node(
            "List.EmptyView",
            json!({"title":"No results"}),
            vec![],
        ));
    }
    let mut props = json!({"navigationTitle":title, "searchText":query, "filtering":false,
        "__hasServerSearch":true, "isShowingDetail":true,
        "actionIds":actions.iter().map(|entry| &entry["id"]).collect::<Vec<_>>()});
    if let Some(control) = control {
        props["searchBarAccessory"] = control;
    }
    sdk::view(title, node("List", props, rows), actions)
}

pub fn dropdown(id: &str, current: &str, options: &[(&str, &str)]) -> Value {
    let children = options
        .iter()
        .map(|(value, title)| {
            node(
                "List.Dropdown.Item",
                json!({"value":value, "title":title}),
                vec![],
            )
        })
        .collect();
    node(
        "List.Dropdown",
        json!({"actionId":id, "value":current}),
        children,
    )
}

pub fn detail(markdown: &str, metadata: &[(&str, &str)]) -> Value {
    let labels = metadata
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(title, value)| {
            node(
                "List.Item.Detail.Metadata.Label",
                json!({"title":title, "text":value}),
                vec![],
            )
        })
        .collect();
    node(
        "List.Item.Detail",
        json!({"markdown":markdown}),
        vec![node("List.Item.Detail.Metadata", json!({}), labels)],
    )
}

pub fn plain_markdown(input: &str) -> String {
    input.chars().fold(String::new(), |mut output, ch| {
        if matches!(
            ch,
            '\\' | '`'
                | '*'
                | '_'
                | '['
                | ']'
                | '<'
                | '>'
                | '#'
                | '!'
                | '|'
                | '~'
                | '+'
                | '-'
                | '('
                | ')'
                | '.'
        ) {
            output.push('\\');
        }
        if !ch.is_control() || ch == '\n' {
            output.push(ch);
        }
        output
    })
}

pub fn toast(mut result: Value, ok: bool, title: &str) -> Value {
    result["effects"] =
        json!([{ "kind":"toast", "style":if ok {"success"} else {"failure"}, "title":title }]);
    result
}

pub fn web_url(input: &str) -> Option<Url> {
    let input = input.trim();
    if input.len() > 4096
        || input.chars().any(|c| c.is_control() || c.is_whitespace())
        || input.contains('\\')
    {
        return None;
    }
    let url = Url::parse(input).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

pub async fn open(ctx: &ExtensionContext, target: &str) -> Result<(), String> {
    let result = sdk::open(ctx, target).await?;
    if result == false || result["ok"] == false || result["success"] == false {
        return Err("Could not open the link".into());
    }
    Ok(())
}

pub async fn copy(ctx: &ExtensionContext, content: &str) -> Result<(), String> {
    let result = sdk::copy(ctx, content).await?;
    if result == false || result["ok"] == false || result["success"] == false {
        return Err("Could not copy to the clipboard".into());
    }
    Ok(())
}
