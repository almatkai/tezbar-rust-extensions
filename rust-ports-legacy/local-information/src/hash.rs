use crate::{core, node, route, text, View, ACTION, DISPOSE, REFRESH, RUN};
use serde_json::{json, Value};
use std::{collections::HashSet, sync::Mutex};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use uuid::Uuid;

#[derive(Default)]
pub struct Adapter {
    submitted: Mutex<HashSet<String>>,
    filesystem: tokio::sync::Mutex<()>,
}

fn title(command: &str) -> &str {
    match command {
        "modifyHash" => "Modify Hash",
        "restoreHash" => "Restore Hash",
        "zipCompress" => "Zip Compress",
        _ => "Zip Extract",
    }
}

fn form(command: &str, state: &mut Value) -> Value {
    let mut view = View::default();
    view.add(title(command), "submit-form", "submit", Value::Null);
    view.add(
        "Use Finder or Explorer Selection",
        "submit-form",
        "select",
        Value::Null,
    );
    let mut fields = vec![node(
        "Form.TextArea",
        json!({
            "id":state["pathField"],"title":"Absolute paths (JSON array)","value":state["paths"]
        }),
        vec![],
    )];
    if matches!(command, "modifyHash" | "restoreHash") {
        for (id, label) in [
            ("showMD5Log", "Show MD5 Log"),
            ("enableVideo", "Video"),
            ("enableAudio", "Audio"),
            ("enableImage", "Image"),
        ] {
            fields.push(node(
                "Form.Checkbox",
                json!({"id":id,"label":label,"value":state["draft"][id]}),
                vec![],
            ));
        }
    } else {
        fields.push(node("Form.Description", json!({"title":"Archive format","text":"Portable ZIP (Stored or Deflate). Password-protected ZIPs require a different tool."}), vec![]));
    }
    view.finish(state, title(command), node("Form", json!({}), fields))
}

fn draft(command: &str, state: &Value, values: &Value) -> Result<core::Draft, String> {
    let mut data = state["draft"].clone();
    if matches!(command, "modifyHash" | "restoreHash") {
        for key in ["showMD5Log", "enableVideo", "enableAudio", "enableImage"] {
            data[key] = json!(values[key].as_bool().ok_or("Incomplete media form")?);
        }
    }
    serde_json::from_value(data).map_err(|_| "Invalid batch settings".into())
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        "com.tezbar.native.modify-hash"
    }
    fn version(&self) -> &'static str {
        "0.2.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        &["modifyHash", "restoreHash", "zipCompress", "zipExtract"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        op: &'a str,
        request: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let session = request["sessionId"].as_str().ok_or("Missing session")?;
            match op {
                DISPOSE => {
                    self.submitted.lock().unwrap().remove(session);
                    Ok(sdk::unchanged())
                }
                RUN => {
                    *state = json!({"draft":core::Draft::defaults(&request["preferences"]),
                        "paths":"[]","pathField":Uuid::new_v4().to_string()});
                    Ok(form(command, state))
                }
                REFRESH => Ok(sdk::unchanged()),
                ACTION => {
                    let action = route(state, request)?;
                    if action["operation"] == "reset" {
                        self.submitted.lock().unwrap().remove(session);
                        state["paths"] = json!("[]");
                        state["pathField"] = json!(Uuid::new_v4().to_string());
                        return Ok(form(command, state));
                    }
                    let values = &request["formValues"];
                    let mut draft = draft(command, state, values)?;
                    if action["operation"] == "select" {
                        let selection = ctx
                            .host(
                                "host.selection.read",
                                json!({
                                    "kind":"files","includeDirectories":true
                                }),
                            )
                            .await?;
                        let paths: Vec<String> = serde_json::from_value(selection)
                            .map_err(|_| "Selection did not return file paths")?;
                        if paths.is_empty() {
                            return Err("No files or directories selected".into());
                        }
                        for path in &paths {
                            crate::safe_fs::absolute(std::path::Path::new(path))?;
                        }
                        let paths_json =
                            serde_json::to_string_pretty(&paths).map_err(|e| e.to_string())?;
                        if paths.len() > 128 || paths_json.len() > 128 * 1024 {
                            return Err("Selection exceeds the batch limit".into());
                        }
                        state["draft"] = json!(draft);
                        state["paths"] = json!(paths_json);
                        state["pathField"] = json!(Uuid::new_v4().to_string());
                        return Ok(form(command, state));
                    }
                    let paths = values[text(state, "pathField")]
                        .as_str()
                        .ok_or("Missing path field")?;
                    if paths.len() > 128 * 1024 {
                        return Err("Path list exceeds 128 KiB".into());
                    }
                    draft.paths = serde_json::from_str(paths)
                        .map_err(|_| "Enter absolute paths as a JSON array of strings")?;
                    draft.validate(command)?;
                    let _lock = self.filesystem.lock().await;
                    if !self.submitted.lock().unwrap().insert(session.into()) {
                        return Err(
                            "Batch already submitted. Reopen the command if it was interrupted."
                                .into(),
                        );
                    }
                    let mut outcomes = vec![];
                    let status =
                        core::run(ctx, command, &draft, |outcome| outcomes.push(outcome)).await;
                    let count = outcomes.len();
                    let committed = outcomes
                        .iter()
                        .filter(|outcome| outcome.state == "committed")
                        .count();
                    let mut bytes = 0;
                    outcomes.truncate(
                        outcomes
                            .iter()
                            .take_while(|outcome| {
                                bytes += serde_json::to_vec(outcome)
                                    .map_or(800_000, |entry| entry.len());
                                bytes <= 750_000
                            })
                            .count(),
                    );
                    let report = json!({"status":status.err().unwrap_or_else(|| "Batch completed".into()),
                        "committed":committed,"total":count,"omitted":count - outcomes.len(),"results":outcomes});
                    let markdown = serde_json::to_string_pretty(&report)
                        .map_err(|e| e.to_string())?
                        .lines()
                        .map(|line| format!("    {line}\n"))
                        .collect::<String>();
                    let mut view = View::default();
                    view.action("Start a New Batch", "reset", Value::Null);
                    Ok(view.finish(
                        state,
                        title(command),
                        node("Detail", json!({"markdown":markdown}), vec![]),
                    ))
                }
                _ => Ok(sdk::unchanged()),
            }
        })
    }
}
