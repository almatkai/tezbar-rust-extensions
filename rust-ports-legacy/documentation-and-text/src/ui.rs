use reqwest::{Client, Response, Url};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({
        "type": kind,
        "props": props,
        "children": children
    })
}

pub fn node_with_metadata(
    kind: &str,
    props: Value,
    children: Vec<Value>,
    metadata: Value,
) -> Value {
    json!({
        "type": kind,
        "props": props,
        "children": children,
        "metadata": metadata
    })
}

#[derive(Default)]
pub struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
    globals: Vec<String>,
    back: Option<String>,
}

impl View {
    pub fn action(&mut self, title: &str, verb: &str, value: Value) -> String {
        self.action_full(title, "Action", None, None, None, verb, value)
    }

    pub fn action_full(
        &mut self,
        title: &str,
        kind: &str,
        section: Option<&str>,
        style: Option<&str>,
        shortcut: Option<(&[&str], &str)>,
        verb: &str,
        value: Value,
    ) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb": verb, "value": value}));
        let mut action = json!({"id": id, "title": title, "kind": kind});
        if let Some(section) = section {
            action["section"] = json!(section);
        }
        if let Some(style) = style {
            action["style"] = json!(style);
        }
        if let Some((modifiers, key)) = shortcut {
            action["shortcut"] = json!({"modifiers": modifiers, "key": key});
        }
        self.actions.push(action);
        id
    }

    pub fn callback(&mut self, verb: &str, value: Value) -> String {
        static NEXT_CB: AtomicU64 = AtomicU64::new(1);
        let id = format!("cb-{}", NEXT_CB.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb": verb, "value": value}));
        id
    }

    pub fn set_back(&mut self, title: &str, verb: &str, value: Value) -> String {
        let id = self.action(title, verb, value);
        self.back = Some(id.clone());
        id
    }

    pub fn finish(
        self,
        state: &mut Value,
        title: &str,
        kind: &str,
        mut props: Value,
        children: Vec<Value>,
    ) -> Value {
        if !self.globals.is_empty()
            && !props
                .as_object()
                .is_some_and(|m| m.contains_key("actionIds"))
        {
            props["actionIds"] = json!(self.globals);
        }
        if let Some(back) = self.back {
            props["backActionId"] = json!(back);
        }
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, node(kind, props, children), self.actions)
    }

    pub fn finish_with_effects(
        self,
        state: &mut Value,
        title: &str,
        kind: &str,
        props: Value,
        children: Vec<Value>,
        effects: Vec<Value>,
    ) -> Value {
        let mut reply = self.finish(state, title, kind, props, children);
        if !effects.is_empty() {
            reply["effects"] = Value::Array(effects);
        }
        reply
    }
}

pub fn toast(style: &str, title: &str, message: Option<&str>) -> Value {
    let mut obj = json!({"kind": "toast", "style": style, "title": title});
    if let Some(msg) = message.filter(|m| !m.is_empty()) {
        obj["message"] = json!(msg);
    }
    obj
}

pub fn hud(title: &str, message: Option<&str>) -> Value {
    let mut obj = json!({"kind": "hud", "title": title});
    if let Some(msg) = message.filter(|m| !m.is_empty()) {
        obj["message"] = json!(msg);
    }
    obj
}

pub fn no_view_with_hud(message: &str, title: &str) -> Value {
    let mut reply = sdk::no_view(message);
    reply["effects"] = json!([hud(title, None)]);
    reply
}

pub fn no_view_with_toast(
    message: &str,
    style: &str,
    title: &str,
    toast_msg: Option<&str>,
) -> Value {
    let mut reply = sdk::no_view(message);
    reply["effects"] = json!([toast(style, title, toast_msg)]);
    reply
}

pub fn checked(reply: Value, message: &str) -> Result<Value, String> {
    if reply == true || reply["ok"] == true || reply["success"] == true {
        return Ok(reply);
    }
    Err(message.into())
}

pub async fn copy_text(ctx: &ExtensionContext, text: &str) -> CoreResult {
    checked(
        sdk::copy(ctx, text).await?,
        "Tezbar could not write to the clipboard",
    )
}

pub async fn copy_image(ctx: &ExtensionContext, file_path: &str) -> CoreResult {
    checked(
        ctx.host("host.clipboard.writeImage", json!({"file": file_path}))
            .await?,
        "Tezbar could not write the image to the clipboard",
    )
}

pub async fn paste_text(ctx: &ExtensionContext, text: &str) -> CoreResult {
    checked(
        ctx.host("host.clipboard.pasteText", json!({"text": text}))
            .await?,
        "Tezbar could not paste to the active application",
    )
}

pub async fn open_url(ctx: &ExtensionContext, target: &str) -> CoreResult {
    let parsed = Url::parse(target).map_err(|_| "Invalid URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Only http and https URLs can be opened".into());
    }
    ctx.host("host.shell.open", json!({"target": target})).await
}

pub async fn open_preferences(ctx: &ExtensionContext) -> CoreResult {
    ctx.host(
        "host.settings.open",
        json!({"section": "settings-extensions"}),
    )
    .await
}

pub fn pref_str<'a>(prefs: &'a Value, key: &str, default: &'a str) -> &'a str {
    prefs
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
}

pub fn pref_bool(prefs: &Value, key: &str, default: bool) -> bool {
    match prefs.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) if s.eq_ignore_ascii_case("true") => true,
        Some(Value::String(s)) if s.eq_ignore_ascii_case("false") => false,
        _ => default,
    }
}

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

pub fn shortcut_mods() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &["cmd"]
    } else {
        &["ctrl"]
    }
}

pub fn shortcut_opt_mods() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &["cmd", "opt"]
    } else {
        &["ctrl", "alt"]
    }
}

pub fn shortcut_shift_mods() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &["cmd", "shift"]
    } else {
        &["ctrl", "shift"]
    }
}

pub fn build_client() -> Result<Client, String> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(10))
        .user_agent("tezbar-extension/0.1 (https://github.com/almatkai)")
        .build()
        .map_err(|_| "Could not initialize HTTP client".into())
}

pub fn is_numeric_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}

#[cfg(feature = "fixture-network")]
pub fn fixture_origin(env_var: &str) -> Result<Option<Url>, String> {
    let Ok(raw) = std::env::var(env_var) else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let url = Url::parse(trimmed).map_err(|_| format!("Invalid {env_var} URL"))?;
    if !is_numeric_loopback(&url)
        || url.scheme() != "http"
        || url.port().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(format!(
            "{env_var} must be a numeric loopback HTTP origin with an explicit port"
        ));
    }
    Ok(Some(url))
}

#[cfg(not(feature = "fixture-network"))]
pub fn fixture_origin(_env_var: &str) -> Result<Option<Url>, String> {
    Ok(None)
}

pub async fn read_bounded(
    mut response: Response,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{label} returned HTTP {}", status.as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|len| len > max_bytes as u64)
    {
        return Err(format!("{label} response exceeded size limit"));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| format!("Could not read {label} response"))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("{label} response exceeded size limit"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}
