use crate::{
    http::{self, Api},
    text,
    ui::{self, Screen},
    ACTION,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use url::Url;

const TITLE: &str = "Wolfram Alpha";

fn form(state: &mut Value, query: &str, message: &str) -> Value {
    state["query"] = json!(query);
    let mut screen = Screen::default();
    let submit = screen.submit("Query", "query", Value::Null);
    let browser = screen.add(
        "Open Query in Browser",
        "submit-form",
        "web",
        Value::Null,
    );
    let settings = screen.button("Open Extension Settings", "settings", Value::Null);
    let mut fields = vec![ui::field("Form.TextField", "query", "Wolfram query", query)];
    if !message.is_empty() {
        fields.push(ui::node(
            "Form.Description",
            json!({"text":message}),
            vec![],
        ));
    }
    screen.form(state, TITLE, fields, vec![submit, browser, settings])
}

fn browser_url(query: &str) -> Url {
    let mut url = Url::parse("https://www.wolframalpha.com/input/").expect("pinned browser origin");
    url.query_pairs_mut().append_pair("i", query);
    url
}

pub async fn handle(
    ctx: &ExtensionContext,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    let op = text(route, "op");
    let old = text(state, "query").to_owned();
    if operation != ACTION || op == "back" {
        return Ok(form(state, &old, ""));
    }
    let query = if op == "open" {
        old.trim()
    } else {
        text(&payload["formValues"], "query").trim()
    };
    if query.is_empty() || query.len() > 2000 || query.chars().any(char::is_control) {
        return Ok(form(state, &old, "Enter a query of up to 2,000 bytes."));
    }
    if matches!(op, "web" | "open") {
        return ui::open(ctx, browser_url(query).as_str()).await;
    }
    let prefs = &payload["preferences"];
    let key = text(prefs, "appId");
    if key.is_empty() {
        return Ok(form(
            state,
            query,
            "Set your Wolfram Alpha App ID in Extension Settings.",
        ));
    }
    let units = if prefs["units"] == "imperial" {
        "imperial"
    } else {
        "metric"
    };
    match result(key, query, units).await {
        Ok(image) => {
            state["query"] = json!(query);
            let mut screen = Screen::default();
            let back = screen.button("Edit Query", "back", Value::Null);
            let open = screen.button("Open Query in Browser", "open", Value::Null);
            let markdown = format!("![Wolfram Alpha result](data:image/{})", image);
            Ok(screen.detail(state, TITLE, &markdown, vec![back, open]))
        }
        Err(error) => Ok(form(state, query, &error)),
    }
}

async fn result(key: &str, query: &str, units: &str) -> Result<String, String> {
    let response = Api::new(http::WOLFRAM, key)?.wolfram(query, units).await?;
    let media = response
        .headers()
        .get("content-type")
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.split(';').next())
        .unwrap_or("")
        .to_owned();
    let bytes = http::body(response, 700 * 1024).await?;
    let format = match media.as_str() {
        "image/png" if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => "png",
        "image/gif" if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") => "gif",
        "image/jpeg" if bytes.starts_with(b"\xff\xd8\xff") => "jpeg",
        _ => return Err("Wolfram Alpha did not return a supported image.".into()),
    };
    Ok(format!("{format};base64,{}", STANDARD.encode(bytes)))
}
