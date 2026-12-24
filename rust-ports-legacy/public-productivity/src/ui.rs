use crate::text;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex, OnceLock,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use url::Url;

static NEXT_ACTION: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
struct Claims {
    highest: u64,
    consumed: HashSet<u64>,
}

// The SDK can roll back session state after cancellation. Keep write claims outside
// that state. Retired IDs stay invalid even after their entries leave the window.
fn claim(action_id: &str) -> Result<(), String> {
    static CLAIMS: OnceLock<Mutex<Claims>> = OnceLock::new();
    const WINDOW: u64 = 4096;
    let id = action_id
        .strip_prefix("a")
        .and_then(|id| id.parse::<u64>().ok())
        .ok_or("Invalid confirmation")?;
    let mut claims = CLAIMS
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| "Confirmation state unavailable")?;
    if id <= claims.highest.saturating_sub(WINDOW) || !claims.consumed.insert(id) {
        return Err("This confirmation has expired. Review the action again.".into());
    }
    if id > claims.highest {
        claims.highest = id;
        let threshold = id.saturating_sub(WINDOW);
        claims.consumed.retain(|claimed| *claimed > threshold);
    }
    Ok(())
}

pub fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

pub fn field(kind: &str, id: &str, title: &str, value: &str) -> Value {
    node(kind, json!({"id":id,"title":title,"value":value}), vec![])
}

pub fn dropdown_value(payload: &Value) -> &str {
    text(&payload["formValues"], "value")
}

pub fn options(kind: &str, props: Value, values: &[(&str, &str)]) -> Value {
    node(
        kind,
        props,
        values
            .iter()
            .map(|(value, title)| {
                node(
                    &format!("{kind}.Item"),
                    json!({"value":value,"title":title}),
                    vec![],
                )
            })
            .collect(),
    )
}

pub fn row(
    id: &str,
    title: &str,
    subtitle: &str,
    actions: Vec<String>,
    detail: Option<String>,
) -> Value {
    let children = detail
        .map(|markdown| node("List.Item.Detail", json!({"markdown":markdown}), vec![]))
        .into_iter()
        .collect();
    node(
        "List.Item",
        json!({"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}),
        children,
    )
}

pub fn empty(title: &str) -> Value {
    node("List.EmptyView", json!({"title":title}), vec![])
}

pub fn plain(input: &str) -> String {
    let mut output = String::new();
    for ch in input.chars() {
        if ch.is_ascii_punctuation() {
            output.push('\\');
        }
        output.push(ch);
    }
    output
}

#[derive(Default)]
pub struct Screen {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl Screen {
    pub fn button(&mut self, title: &str, op: &str, target: Value) -> String {
        self.add(title, "Action", op, target)
    }

    pub fn submit(&mut self, title: &str, op: &str, target: Value) -> String {
        self.add(title, "submit-form", op, target)
    }

    pub fn add(&mut self, title: &str, kind: &str, op: &str, target: Value) -> String {
        let id = format!("a{}", NEXT_ACTION.fetch_add(1, Ordering::Relaxed));
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        self.routes
            .insert(id.clone(), json!({"op":op,"target":target}));
        id
    }

    pub fn show(
        self,
        state: &mut Value,
        title: &str,
        kind: &str,
        props: Value,
        children: Vec<Value>,
    ) -> Value {
        state["routes"] = Value::Object(self.routes);
        sdk::view(title, node(kind, props, children), self.actions)
    }

    pub fn detail(
        self,
        state: &mut Value,
        title: &str,
        markdown: &str,
        actions: Vec<String>,
    ) -> Value {
        self.show(
            state,
            title,
            "Detail",
            json!({"markdown":markdown,"actionIds":actions}),
            vec![],
        )
    }

    pub fn form(
        self,
        state: &mut Value,
        title: &str,
        children: Vec<Value>,
        actions: Vec<String>,
    ) -> Value {
        self.show(
            state,
            title,
            "Form",
            json!({"navigationTitle":title,"actionIds":actions}),
            children,
        )
    }

    pub fn list(
        self,
        state: &mut Value,
        title: &str,
        search: &str,
        details: bool,
        mut rows: Vec<Value>,
        actions: Vec<String>,
        dropdown: Option<Value>,
    ) -> Value {
        if rows.is_empty() {
            rows.push(empty("No results"));
        }
        let mut props = json!({"navigationTitle":title,"searchText":search,"filtering":false,
            "__hasServerSearch":true,"isShowingDetail":details,"actionIds":actions});
        if let Some(dropdown) = dropdown {
            props["searchBarAccessory"] = dropdown;
        }
        self.show(state, title, "List", props, rows)
    }
}

pub fn message(state: &mut Value, title: &str, message: &str) -> Value {
    let mut screen = Screen::default();
    let reload = screen.button("Reload", "reload", Value::Null);
    screen.detail(state, title, &plain(message), vec![reload])
}

pub fn settings(state: &mut Value, service: &str, credential: &str) -> Value {
    let mut screen = Screen::default();
    let open = screen.button("Open Extension Settings", "settings", Value::Null);
    screen.detail(
        state,
        service,
        &plain(&format!("Set your {credential} in Extension Settings.")),
        vec![open],
    )
}

pub fn review(state: &mut Value, title: &str, summary: &str, target: Value) -> Value {
    let mut screen = Screen::default();
    let target = json!({"title":title,"summary":summary,"write":target});
    let submit = screen.button(title, "dispatch", target);
    let cancel = screen.button("Back", "back", Value::Null);
    screen.detail(state, title, &plain(summary), vec![submit, cancel])
}

pub async fn authorize(
    ctx: &ExtensionContext,
    payload: &Value,
    route: &Value,
) -> Result<bool, String> {
    claim(text(payload, "actionId"))?;
    let target = &route["target"];
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({
                "title":target["title"],"message":target["summary"],"buttons":["Cancel","Continue"],
                "cancelId":0,"defaultId":0,"primaryAction":{"title":"Continue"},
            }),
        )
        .await?;
    Ok(reply == true || reply["response"] == 1 || reply["confirmed"] == true)
}

pub fn safe_url(raw: &str) -> Option<Url> {
    if raw.len() > 4096 {
        return None;
    }
    Url::parse(raw).ok().filter(|url| {
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

pub async fn effect(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    let reply = ctx.host(method, params).await?;
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err("Tezbar could not complete the action".into());
    }
    Ok(sdk::unchanged())
}

pub async fn open(ctx: &ExtensionContext, raw: &str) -> CoreResult {
    let url = safe_url(raw).ok_or("Unsupported browser link")?;
    effect(ctx, "host.shell.open", json!({"target":url.as_str()})).await
}

pub async fn copy(ctx: &ExtensionContext, value: &str) -> CoreResult {
    effect(ctx, "host.clipboard.write", json!({"text":value})).await
}
