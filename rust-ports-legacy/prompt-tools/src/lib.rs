mod network;
mod perplexity;
mod promptlab;
mod usage;
mod youtube;

use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

pub enum Port {
    Usage,
    Perplexity,
    PromptLab,
    YouTube,
}

const RUN: &str = "extension:run-command";
const CALL: &str = "extension:invoke-action";
const SEARCH: &str = "extension:search-text-changed";
const REFRESH: &str = "extension:refresh-session";

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self {
            Self::Usage => "com.tezbar.native.ccusage",
            Self::Perplexity => "com.tezbar.native.perplexity-api",
            Self::PromptLab => "com.tezbar.native.promptlab",
            Self::YouTube => "com.tezbar.native.summarize-youtube-video-with-ai",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::Usage => usage::COMMANDS,
            Self::Perplexity => perplexity::COMMANDS,
            Self::PromptLab => promptlab::COMMANDS,
            Self::YouTube => youtube::COMMANDS,
        }
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match operation {
                "extension:dispose-session" => return Ok(sdk::unchanged()),
                RUN => *state = json!({}),
                SEARCH => {
                    state["query"] = json!(checked_text(
                        text(payload, "searchText"),
                        512,
                        "Search text"
                    )?);
                }
                CALL | REFRESH => {}
                _ => return Err("Unsupported operation".into()),
            }
            let action = if operation == CALL {
                state["actions"]
                    .get(text(payload, "actionId"))
                    .cloned()
                    .ok_or("Action is no longer available")?
            } else {
                Value::Null
            };
            let verb = text(&action, "verb");
            let data = &action["data"];
            let values = &payload["formValues"];
            if matches!(verb, "copy" | "open") {
                let target = data.as_str().ok_or("Invalid action value")?;
                let result = if verb == "copy" {
                    sdk::copy(ctx, target).await?
                } else {
                    let url = web_url(target).ok_or("Invalid browser link")?;
                    sdk::open(ctx, url.as_str()).await?
                };
                if result == false || result["ok"] == false || result["success"] == false {
                    return Err("Tezbar could not complete the action".into());
                }
                return Ok(sdk::unchanged());
            }
            match self {
                Self::Usage => {
                    usage::handle(ctx, command, operation, verb, values, state, payload).await
                }
                Self::Perplexity => {
                    perplexity::handle(ctx, command, operation, verb, values, state, payload).await
                }
                Self::PromptLab => {
                    promptlab::handle(ctx, command, operation, verb, data, state, payload).await
                }
                Self::YouTube => {
                    youtube::handle(ctx, command, operation, verb, data, state, payload).await
                }
            }
        })
    }
}

pub async fn run(port: Port) -> Result<(), String> {
    tezbar_visible_replies::serve(port).await
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn checked_text<'a>(value: &'a str, limit: usize, label: &str) -> Result<&'a str, String> {
    let value = value.trim();
    if value.len() > limit || value.contains('\0') {
        return Err(format!(
            "{label} exceeds the text limit or contains a null byte"
        ));
    }
    Ok(value)
}

fn required_text<'a>(value: &'a str, limit: usize, label: &str) -> Result<&'a str, String> {
    let value = checked_text(value, limit, label)?;
    if value.is_empty() {
        return Err(format!("{label} is required"));
    }
    Ok(value)
}

fn entries(value: &Value) -> impl DoubleEndedIterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn web_url(value: &str) -> Option<url::Url> {
    let url = url::Url::parse(value).ok()?;
    (url.scheme() == "https"
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn row(id: &str, title: &str, subtitle: &str, actions: &[String]) -> Value {
    node(
        "List.Item",
        json!({"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}),
        vec![],
    )
}

fn menu_item(title: &str, id: &str) -> Value {
    node(
        "MenuBarExtra.Item",
        json!({"title":title,"actionId":id}),
        vec![],
    )
}

fn list(mut rows: Vec<Value>, placeholder: &str, empty: &str, actions: &[String]) -> Value {
    if rows.is_empty() {
        rows.push(node("List.EmptyView", json!({"title":empty}), vec![]));
    }
    node(
        "List",
        json!({"searchBarPlaceholder":placeholder,"actionIds":actions}),
        rows,
    )
}

fn field(kind: &str, id: &str, title: &str, value: &str, required: bool) -> Value {
    node(
        kind,
        json!({"id":id,"title":title,"defaultValue":value,"required":required}),
        vec![],
    )
}

fn description(value: &str) -> Value {
    node("Form.Description", json!({"text":value}), vec![])
}

fn checkbox(id: &str, title: &str, checked: bool) -> Value {
    node(
        "Form.Checkbox",
        json!({"id":id,"title":title,"label":title,"defaultValue":checked}),
        vec![],
    )
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn action(&mut self, title: &str, verb: &str, data: Value) -> String {
        self.bind(title, verb, data, "Action")
    }

    fn bind(&mut self, title: &str, verb: &str, data: Value, kind: &str) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        self.routes
            .insert(id.clone(), json!({"verb":verb,"data":data}));
        id
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }

    fn form(
        mut self,
        state: &mut Value,
        title: &str,
        fields: Vec<Value>,
        submit: (&str, &str),
        mut extra: Vec<String>,
    ) -> Value {
        let primary = self.bind(submit.0, submit.1, Value::Null, "submit-form");
        extra.insert(0, primary.clone());
        self.finish(
            state,
            title,
            node(
                "Form",
                json!({"submitActionId":primary,"actionIds":extra}),
                fields,
            ),
        )
    }

    fn detail(self, state: &mut Value, title: &str, markdown: &str, actions: &[String]) -> Value {
        self.finish(
            state,
            title,
            node(
                "Detail",
                json!({"markdown":markdown,"actionIds":actions}),
                vec![],
            ),
        )
    }
}

fn formatted_plain(value: &str) -> String {
    value.lines().map(|line| format!("    {line}\n")).collect()
}

async fn read_selection(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.selection.read", json!({"kind":"text"}))
        .await
}

async fn host_ai(ctx: &ExtensionContext, prompt: &str) -> Result<String, String> {
    let result = ctx
        .host("host.ai.ask", json!({"prompt":prompt,"options":{}}))
        .await
        .map_err(|_| {
            "Tezbar AI could not complete the request. Check the Action provider in AI settings."
        })?;
    Ok(required_text(result.as_str().unwrap_or_default(), 96_000, "AI response")?.to_owned())
}
