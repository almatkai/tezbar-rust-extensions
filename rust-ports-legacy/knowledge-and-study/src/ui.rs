use crate::{action, node, plain_markdown, text};
use reqwest::{Client, Response};
use serde_json::{json, Map, Value};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tezbar_extension_sdk as sdk;

static NEXT_ACTION: AtomicU64 = AtomicU64::new(0);

pub fn local_client() -> Result<Client, String> {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .pool_max_idle_per_host(0)
        .build()
        .map_err(|_| "Could not initialize the local HTTP client".into())
}

pub async fn body(mut response: Response, limit: usize) -> Result<String, String> {
    let mut output = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Local HTTP response interrupted")?
    {
        if chunk.len() > limit - output.len() {
            return Err("Local API response exceeds the size limit".into());
        }
        output.extend_from_slice(&chunk);
    }
    String::from_utf8(output).map_err(|_| "Local API returned invalid UTF-8".into())
}

pub fn failure(title: &str, message: &str) -> Value {
    sdk::view(
        title,
        node(
            "Detail",
            json!({"markdown":plain_markdown(message)}),
            vec![],
        ),
        vec![],
    )
}

#[derive(Default)]
pub struct Screen {
    actions: Vec<Value>,
    handlers: Map<String, Value>,
}

impl Screen {
    pub fn add(&mut self, title: &str, kind: &str, operation: &str, target: Value) -> String {
        let id = format!("action-{}", NEXT_ACTION.fetch_add(1, Ordering::Relaxed));
        self.actions.push(action(&id, title, kind));
        self.handlers
            .insert(id.clone(), json!({"operation":operation,"target":target}));
        id
    }

    pub fn button(&mut self, title: &str, operation: &str, target: Value) -> String {
        self.add(title, "Action", operation, target)
    }

    pub fn show(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = json!(self.handlers);
        sdk::view(title, root, self.actions)
    }
}

pub fn selected(state: &Value, payload: &Value) -> Result<(String, Value), String> {
    let handler = &state["actions"][text(payload, "actionId")];
    let operation = handler["operation"]
        .as_str()
        .ok_or("This action has expired")?;
    Ok((operation.to_owned(), handler["target"].clone()))
}

pub fn markup_text(input: &str) -> String {
    let mut output = String::new();
    let mut input = input;
    while let Some((before, rest)) = input.split_once('<') {
        output.push_str(before);
        let Some((tag, after)) = rest.split_once('>') else {
            break;
        };
        let name = tag
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_end_matches('/')
            .to_ascii_lowercase();
        input = after;
        match name.as_str() {
            "script" | "style" => {
                let closing = format!("</{name}>");
                input = input
                    .to_ascii_lowercase()
                    .find(&closing)
                    .map_or("", |position| &input[position + closing.len()..]);
            }
            "/td" | "/th" => output.push(' '),
            "br" | "/div" | "/tr" | "/p" | "/li" | "/h1" | "/h2" | "/h3" => output.push('\n'),
            _ => {}
        }
    }
    output.push_str(input);
    output
        .replace("&nbsp;", " ")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
