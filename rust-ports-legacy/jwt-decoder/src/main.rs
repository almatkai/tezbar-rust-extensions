mod token;

use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

fn field<'a>(obj: &'a Value, key: &str) -> &'a str {
    obj[key].as_str().unwrap_or_default()
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

fn code(value: &str) -> String {
    let mut block = String::new();
    for line in value.lines() {
        block.push_str("    ");
        block.push_str(line);
        block.push('\n');
    }
    block
}

fn claim(key: &str) -> &str {
    match key {
        "alg" => "Signature algorithm",
        "typ" => "Token type",
        "kid" => "Key ID",
        "iss" => "Issuer",
        "sub" => "Subject",
        "aud" => "Audience",
        "exp" => "Expiration time",
        "nbf" => "Not before",
        "iat" => "Issued at",
        "jti" => "Token ID",
        _ => "",
    }
}

fn button(id: &str, title: &str, submit: bool) -> Value {
    json!({"id":id,"title":title,"kind":if submit { "submit-form" } else { "Action" }})
}

fn render_decoded(command: &str, state: &mut Value) -> Value {
    let raw = field(state, "jwt");
    let mut actions = vec![button("reload", "Read Clipboard Again", false)];
    let decoded = match token::from_compact(raw) {
        Ok(decoded) => decoded,
        Err(message) => {
            state["routes"] = Value::Null;
            return sdk::view(
                "Decode JWT",
                json!({"type":"Detail","props":{"markdown":format!("# Copy a JWT to the clipboard\n\n{message}")}}),
                actions,
            );
        }
    };
    let show = state["show"].as_bool().unwrap_or(false);
    actions.insert(0, button("payload", "Copy Payload JSON", false));
    actions.insert(1, button("header", "Copy Header JSON", false));
    actions.push(button(
        "toggle",
        if show {
            "Hide Claim Details"
        } else {
            "Show Claim Details"
        },
        false,
    ));
    let mut details = Map::new();
    let mut sections = Vec::new();
    let mut description = String::new();
    let mut markdown = format!(
        "# JWT\n\n{}\n## Header\n\n{}\n## Payload\n\n{}",
        code(raw),
        code(&pretty(&decoded.header)),
        code(&pretty(&decoded.payload))
    );
    let query = field(state, "query").to_lowercase();
    let revision = state["revision"].as_u64().unwrap_or(0) + 1;
    for (title, object) in [("Header", &decoded.header), ("Payload", &decoded.payload)] {
        let mut rows = Vec::new();
        for (key, value) in object.as_object().into_iter().flatten().take(200) {
            let summary = value
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| value.to_string());
            let label = claim(key);
            if !label.is_empty() {
                description.push_str(&format!("- **{key}** {label}\n"));
            }
            if !format!("{key} {label} {summary}")
                .to_lowercase()
                .contains(&query)
            {
                continue;
            }
            let id = format!("field:{revision}:{}", details.len());
            details.insert(id.clone(), json!(summary));
            actions.push(button(&id, &format!("Copy {key} Value"), false));
            let child = json!({"type":"List.Item.Detail","props":{"markdown":format!("## {label}\n\n{}",code(&pretty(value)))}});
            rows.push(json!({
                "type":"List.Item",
                "props":{"id":format!("{title}.{key}"),"title":key,
                    "subtitle":summary.chars().take(240).collect::<String>(),
                    "actionIds":[id,"header","payload","toggle","reload"]},
                "children":if show { vec![child] } else { Vec::new() }
            }));
        }
        if !rows.is_empty() {
            sections.push(json!({"type":"List.Section","props":{"title":title},"children":rows}));
        }
    }
    if show && !description.is_empty() {
        markdown.push_str("\n## Claim descriptions\n\n");
        markdown.push_str(&description);
    }
    let root = if command == "jwt-list" {
        if sections.is_empty() {
            sections.push(json!({"type":"List.EmptyView","props":{"title":"No matching claims"}}));
        }
        json!({"type":"List","props":{
            "searchBarPlaceholder":"Search claim names and values",
            "searchText":state["query"],"filtering":false,"__hasServerSearch":true,"isShowingDetail":show
        },"children":sections})
    } else {
        json!({"type":"Detail","props":{"markdown":markdown}})
    };
    state["routes"] = Value::Object(details);
    state["revision"] = json!(revision);
    sdk::view("Decoded JWT", root, actions)
}

fn editor(state: &Value) -> Value {
    let mut fields =
        vec![json!({"type":"Form.Description","props":{"title":"Status","text":state["status"]}})];
    for (id, title, value) in [
        ("jwt", "JWT", field(state, "jwt")),
        ("header", "Header JSON", field(state, "header")),
        ("payload", "Payload JSON", field(state, "payload")),
        ("secret", "HMAC Secret", ""),
        ("privateKey", "PEM Private Key", ""),
        ("publicKey", "PEM Public Key", ""),
    ] {
        let kind = if id == "secret" {
            "Form.PasswordField"
        } else {
            "Form.TextArea"
        };
        fields.push(json!({"type":kind,"props":{"id":id,"title":title,"defaultValue":value}}));
    }
    fields.push(json!({"type":"Form.Checkbox","props":{"id":"secretBase64","label":"HMAC secret is Base64-encoded","defaultValue":false}}));
    sdk::view(
        "JWT Debugger",
        json!({"type":"Form","props":{},"children":fields}),
        vec![
            button("verify", "Decode and Verify Signature", true),
            button("sign", "Sign Header and Payload", true),
            button("copy-jwt", "Copy JWT", false),
            button("copy-header", "Copy Header", false),
            button("copy-payload", "Copy Payload", false),
            button("reload", "Load from Clipboard", false),
            button("sample", "Load Sample", false),
        ],
    )
}

fn initialize_editor(state: &mut Value, raw: &str) {
    let (header, payload, status) = match token::from_compact(raw) {
        Ok(decoded) => (
            pretty(&decoded.header),
            pretty(&decoded.payload),
            token::verify(&decoded, &Value::Null)
                .map(str::to_owned)
                .unwrap_or_else(|message| message),
        ),
        Err(message) => (String::new(), String::new(), message),
    };
    *state = json!({"jwt":raw,"header":header,"payload":payload,"status":status});
}

fn sample(state: &mut Value) -> CoreResult {
    let raw = token::sign(
        r#"{"typ":"JWT","alg":"none"}"#,
        r#"{"sub":"offline-example"}"#,
        &Value::Null,
    )?;
    initialize_editor(state, &raw);
    Ok(editor(state))
}

async fn clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    let response = ctx
        .host("host.clipboard.read", json!({"format":"text"}))
        .await?;
    let raw = response.as_str().unwrap_or_default().trim();
    if raw.len() > 300 * 1024 {
        return Err("Clipboard token is too large".into());
    }
    Ok(raw.to_owned())
}

async fn copy(ctx: &ExtensionContext, contents: &str) -> CoreResult {
    let response = sdk::copy(ctx, contents).await?;
    if response == false || response["ok"] == false || response["success"] == false {
        return Err("Tezbar could not copy to the clipboard".into());
    }
    Ok(sdk::unchanged())
}

async fn debugger(
    ctx: &ExtensionContext,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let action = field(payload, "actionId");
    if op == "extension:run-command" || action == "reload" {
        let raw = clipboard(ctx).await?;
        if raw.is_empty() {
            return sample(state);
        }
        initialize_editor(state, &raw);
        return Ok(editor(state));
    }
    let inputs = &payload["formValues"];
    let result = match action {
        "verify" => {
            let raw = field(inputs, "jwt").trim();
            let decoded = token::from_compact(raw)?;
            let status = token::verify(&decoded, inputs)?;
            json!({"jwt":raw,"header":pretty(&decoded.header),"payload":pretty(&decoded.payload),"status":status})
        }
        "sign" => {
            let signed = token::sign(field(inputs, "header"), field(inputs, "payload"), inputs)?;
            let decoded = token::from_compact(&signed)?;
            let status = if decoded.header["alg"] == "none" {
                "Unsigned token created"
            } else {
                "Signed JWT created"
            };
            json!({"jwt":signed,"header":pretty(&decoded.header),"payload":pretty(&decoded.payload),"status":status})
        }
        "copy-jwt" => return copy(ctx, field(state, "jwt")).await,
        "copy-header" => return copy(ctx, field(state, "header")).await,
        "copy-payload" => return copy(ctx, field(state, "payload")).await,
        "sample" => return sample(state),
        _ => return Err("Unknown JWT debugger action".into()),
    };
    *state = result;
    Ok(editor(state))
}

struct Decoder;

impl Extension for Decoder {
    fn id(&self) -> &'static str {
        "com.tezbar.native.jwt-decoder"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        &["jwt-view", "jwt-list", "debug"]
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
            if matches!(
                operation,
                "extension:refresh-session" | "extension:dispose-session"
            ) {
                return Ok(sdk::unchanged());
            }
            if command == "debug" {
                return debugger(ctx, operation, payload, state).await;
            }
            let action = field(payload, "actionId");
            match operation {
                "extension:run-command" => *state = json!({"jwt":clipboard(ctx).await?,"query":""}),
                "extension:search-text-changed" => {
                    state["query"] = json!(field(payload, "searchText")
                        .chars()
                        .take(512)
                        .collect::<String>())
                }
                "extension:invoke-action" => match action {
                    "reload" => state["jwt"] = json!(clipboard(ctx).await?),
                    "toggle" => state["show"] = json!(!state["show"].as_bool().unwrap_or(false)),
                    "header" | "payload" => {
                        let decoded = token::from_compact(field(state, "jwt"))?;
                        return copy(
                            ctx,
                            &pretty(if action == "header" {
                                &decoded.header
                            } else {
                                &decoded.payload
                            }),
                        )
                        .await;
                    }
                    _ => {
                        let value = state["routes"][action]
                            .as_str()
                            .ok_or("Claim action is no longer available")?;
                        return copy(ctx, value).await;
                    }
                },
                _ => return Err("Unsupported JWT operation".into()),
            }
            Ok(render_decoded(command, state))
        })
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(Decoder).await
}
