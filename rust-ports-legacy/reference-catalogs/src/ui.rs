use reqwest::{redirect, Client, Url};
use serde_json::{json, Map, Value};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({
        "type": kind,
        "props": props,
        "children": children
    })
}

#[derive(Default)]
pub struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
    hidden_routes: Vec<String>,
}

impl View {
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

    pub fn dropdown_callback(&mut self, verb: &str) -> String {
        let id = self.action_full("Filter", "Action", None, None, None, verb, Value::Null);
        self.hidden_routes.push(id.clone());
        id
    }

    pub fn finish_with_effects(
        mut self,
        state: &mut Value,
        title: &str,
        kind: &str,
        props: Value,
        children: Vec<Value>,
        effects: Vec<Value>,
    ) -> Value {
        if !self.hidden_routes.is_empty() {
            self.actions.retain(|a| {
                a.get("id")
                    .and_then(Value::as_str)
                    .is_none_or(|id| !self.hidden_routes.iter().any(|h| h == id))
            });
        }
        state["actions"] = Value::Object(self.routes);
        let mut reply = sdk::view(title, node(kind, props, children), self.actions);
        reply["refreshMs"] = Value::Null;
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

pub fn checked(reply: Value, message: &str) -> Result<Value, String> {
    if reply == false || reply["ok"] == false || reply["success"] == false {
        return Err(message.into());
    }
    Ok(reply)
}

pub async fn copy_text(ctx: &ExtensionContext, text: &str) -> CoreResult {
    checked(
        sdk::copy(ctx, text).await?,
        "Tezbar could not write to the clipboard",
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
    checked(
        sdk::open(ctx, target).await?,
        "Tezbar could not open the requested URL",
    )
}

pub async fn confirm(
    ctx: &ExtensionContext,
    title: &str,
    message: &str,
    confirm_label: &str,
    destructive: bool,
) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({
                "title": title,
                "message": message,
                "buttons": ["Cancel", confirm_label],
                "destructive": destructive
            }),
        )
        .await?;
    Ok(reply["response"].as_i64() == Some(1) || reply["confirmed"] == true)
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

pub fn shortcut_shift_mods() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &["cmd", "shift"]
    } else {
        &["ctrl", "shift"]
    }
}

pub fn build_client(user_agent: &str) -> Result<Client, String> {
    Client::builder()
        .redirect(redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(10))
        .user_agent(user_agent)
        .build()
        .map_err(|_| "Could not initialize HTTP client".into())
}

#[cfg(feature = "fixture-network")]
fn is_numeric_loopback(url: &Url) -> bool {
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
    let url = Url::parse(trimmed).map_err(|_| format!("Invalid {env_var} origin"))?;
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

pub fn endpoint_url(prod: &str, fixture_env: &str, fixture_rel: &str) -> Result<Url, String> {
    #[cfg(feature = "fixture-network")]
    if let Some(origin) = fixture_origin(fixture_env)? {
        return origin
            .join(fixture_rel.trim_start_matches('/'))
            .map_err(|_| "Invalid fixture endpoint path".into());
    }
    let _ = (fixture_env, fixture_rel);
    let url = Url::parse(prod).map_err(|_| "Invalid endpoint URL")?;
    if url.scheme() != "https" {
        return Err("Production endpoint must use HTTPS".into());
    }
    Ok(url)
}

pub async fn read_bounded(
    mut response: reqwest::Response,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    if response
        .content_length()
        .is_some_and(|n| n > max_bytes as u64)
    {
        return Err(format!("{label} response exceeded size limit"));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| format!("Could not read {label} response"))?
    {
        if buf.len() + chunk.len() > max_bytes {
            return Err(format!("{label} response exceeded size limit"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}
