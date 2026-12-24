mod explorer;
mod git;
mod obsidian;
mod twitter;

use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const RUN: &str = "extension:run-command";
const SEARCH: &str = "extension:search-text-changed";
const ACTION: &str = "extension:invoke-action";
const REFRESH: &str = "extension:refresh-session";

pub enum Port {
    Git,
    Obsidian,
    Explorer,
    Twitter,
}

impl Extension for Port {
    fn id(&self) -> &'static str {
        match self {
            Self::Git => "com.tezbar.native.git-repos",
            Self::Obsidian => "com.tezbar.native.obsidian-smart-capture",
            Self::Explorer => "com.tezbar.native.raycast-explorer",
            Self::Twitter => "com.tezbar.native.twitter",
        }
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        match self {
            Self::Git => &["list", "remove-repo", "clone-repo"],
            Self::Obsidian => &["capture"],
            Self::Explorer => explorer::COMMANDS,
            Self::Twitter => twitter::COMMANDS,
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
            if operation == "extension:dispose-session" {
                return Ok(sdk::unchanged());
            }
            match operation {
                RUN => *state = json!({"preferences":payload["preferences"]}),
                SEARCH => {
                    let query = text(payload, "searchText");
                    if query.len() > 1024 {
                        return Err("Search text is too long".into());
                    }
                    state["query"] = json!(query);
                }
                ACTION | REFRESH => (),
                _ => return Err("Unsupported operation".into()),
            }
            let route = if operation == ACTION {
                state["actions"]
                    .get(text(payload, "actionId"))
                    .cloned()
                    .ok_or("Action is no longer available")?
            } else {
                Value::Null
            };
            let verb = text(&route, "verb");
            let value = &route["value"];
            match verb {
                "open" => return open(ctx, value.as_str().ok_or("Invalid open target")?).await,
                "copy" => {
                    checked(sdk::copy(ctx, value.as_str().ok_or("Invalid copy value")?).await?)?;
                    return Ok(sdk::unchanged());
                }
                _ => (),
            }
            match self {
                Self::Git => git::handle(ctx, command, operation, payload, state, &route).await,
                Self::Obsidian => obsidian::handle(ctx, operation, payload, state, verb).await,
                Self::Explorer => explorer::handle(ctx, command, operation, state, &route).await,
                Self::Twitter => {
                    twitter::handle(ctx, command, operation, payload, state, verb).await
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

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn row(id: &str, title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    node(
        "List.Item",
        json!({"id":id,"title":title,"subtitle":subtitle,"actionIds":actions}),
        vec![],
    )
}

fn list(placeholder: &str, query: &str, rows: Vec<Value>, empty: &str) -> Value {
    let children = if rows.is_empty() {
        vec![node("List.EmptyView", json!({"title":empty}), vec![])]
    } else {
        rows
    };
    node(
        "List",
        json!({"searchText":query,"searchBarPlaceholder":placeholder,
        "filtering":false,"__hasServerSearch":true}),
        children,
    )
}

fn field(kind: &str, id: &str, title: &str, value: &str, required: bool) -> Value {
    node(
        kind,
        json!({"id":id,"title":title,"defaultValue":value,"required":required}),
        vec![],
    )
}

fn description(title: &str, message: &str) -> Value {
    node(
        "Form.Description",
        json!({"title":title,"text":message}),
        vec![],
    )
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn action(&mut self, title: &str, kind: &str, verb: &str, value: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("action-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb":verb,"value":value}));
        self.actions
            .push(json!({"id":id,"title":title,"kind":kind}));
        id
    }

    fn button(&mut self, title: &str, verb: &str, value: Value) -> String {
        self.action(title, "Action", verb, value)
    }

    fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }

    fn form(
        mut self,
        state: &mut Value,
        title: &str,
        label: &str,
        verb: &str,
        fields: Vec<Value>,
    ) -> Value {
        let submit = self.action(label, "submit-form", verb, Value::Null);
        self.finish(
            state,
            title,
            node("Form", json!({"submitActionId":submit}), fields),
        )
    }
}

fn checked(value: Value) -> CoreResult {
    if value == false || value["ok"] == false || value["success"] == false {
        return Err("Tezbar could not complete the requested action".into());
    }
    Ok(value)
}

async fn open(ctx: &ExtensionContext, target: &str) -> CoreResult {
    checked(sdk::open(ctx, target).await?)?;
    Ok(sdk::unchanged())
}

async fn selection(ctx: &ExtensionContext) -> String {
    let result = ctx
        .host("host.selection.read", json!({"kind":"text"}))
        .await
        .unwrap_or_default();
    result
        .as_str()
        .unwrap_or_else(|| text(&result, "text"))
        .to_owned()
}

fn notice(mut view: Value, text: &str) -> Value {
    view["message"] = json!(text);
    view
}
