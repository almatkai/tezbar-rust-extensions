use crate::{empty, list, node, route, row, text, View, ACTION, REFRESH, RUN, SEARCH};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const TITLE: &str = "Quit Applications";
const QUIT: &str = "quit";
const RESTART: &str = "restart";

pub struct Adapter;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct App {
    name: String,
    pid: i32,
    launch_time: f64,
    bundle_id: String,
    path: String,
}

fn available(ctx: &ExtensionContext) -> bool {
    cfg!(target_os = "macos") && ctx.platform == "aarch64-apple-darwin"
}

async fn lifecycle(ctx: &ExtensionContext, request: Value, seconds: u64) -> CoreResult {
    #[cfg(target_os = "macos")]
    {
        use std::{process::Stdio, time::Duration};
        use tokio::{io::AsyncWriteExt, process::Command};

        // The helper reads identities as JSON from stdin. The only script
        // macOS evaluates is the immutable string embedded in this binary.
        let run = async {
            let mut child = Command::new("/usr/bin/osascript")
                .args([
                    "-l",
                    "JavaScript",
                    "-e",
                    include_str!("quit_applications.js"),
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()?;
            if let Some(mut input) = child.stdin.take() {
                input.write_all(request.to_string().as_bytes()).await?;
            }
            child.wait_with_output().await
        };
        let output = tokio::select! {
            biased;
            _ = ctx.cancelled() => return Err("Application operation cancelled".into()),
            output = tokio::time::timeout(Duration::from_secs(seconds), run) => output,
        }
        .map_err(|_| "macOS application operation timed out")?
        .map_err(|_| "Could not start macOS application controls")?;
        if !output.status.success() {
            return Err("macOS application controls are unavailable in this session".into());
        }
        serde_json::from_slice(&output.stdout).map_err(|_| "Invalid macOS application reply".into())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (ctx, request, seconds);
        Err("Application controls are available on macOS".into())
    }
}

async fn refresh(ctx: &ExtensionContext, state: &mut Value) -> Result<(), String> {
    let reply = lifecycle(ctx, json!({"operation":"list"}), 5).await?;
    let mut apps: Vec<App> =
        serde_json::from_value(reply).map_err(|_| "Invalid application inventory")?;
    let excluded: HashSet<_> = text(&state["preferences"], "excludeApplications")
        .split(',')
        .map(|name| name.trim().to_lowercase())
        .collect();
    apps.retain(|app| !excluded.contains(&app.name.to_lowercase()));
    apps.sort_by_cached_key(|app| (app.name.to_lowercase(), app.pid));
    state["apps"] = json!(apps);
    Ok(())
}

async fn reload(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    state["status"] = match refresh(ctx, state).await {
        Ok(()) => json!(""),
        Err(error) => {
            state["apps"] = json!([]);
            json!(error)
        }
    };
    render(ctx, state)
}

fn render(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let mut view = View::default();
    if !available(ctx) {
        let root = node(
            "Detail",
            json!({"markdown":
            "Quit and restart controls are available on macOS."}),
            vec![],
        );
        return Ok(view.finish(state, TITLE, root));
    }
    let apps: Vec<App> =
        serde_json::from_value(state["apps"].clone()).map_err(|e| e.to_string())?;
    let query = text(state, "query").to_owned();
    let mut rows = Vec::new();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let status = text(state, "status");
    if !status.is_empty() {
        rows.push(row("status", status, "", vec![refresh.clone()]));
    }
    if state["preferences"]["showQuitAllApplications"] == true && !apps.is_empty() {
        let id = view.action("Quit All Applications", QUIT, json!(apps));
        rows.push(row(
            "all",
            "Quit All Applications",
            &format!("{} applications", apps.len()),
            vec![id, refresh.clone()],
        ));
    }
    let lower = query.to_lowercase();
    for app in apps
        .iter()
        .filter(|app| app.name.to_lowercase().contains(&lower))
    {
        let actions = vec![
            view.action("Quit", QUIT, json!([app])),
            view.action("Restart", RESTART, json!([app])),
            refresh.clone(),
        ];
        rows.push(row(
            &format!("app:{}", app.pid),
            &app.name,
            &app.bundle_id,
            actions,
        ));
    }
    if rows.is_empty() {
        let title = if apps.is_empty() {
            "No running applications"
        } else {
            "No matching applications"
        };
        rows.push(empty(title));
        rows.push(row("refresh", "Refresh Applications", "", vec![refresh]));
    }
    Ok(view.finish(
        state,
        TITLE,
        list(&query, "Filter running applications", rows),
    ))
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        "com.tezbar.native.quit-applications"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        &["index"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _: &'a str,
        op: &'a str,
        request: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match op {
                RUN => {
                    *state = json!({"preferences":request["preferences"],"query":"","status":"","apps":[]});
                    if available(ctx) {
                        reload(ctx, state).await
                    } else {
                        render(ctx, state)
                    }
                }
                SEARCH if available(ctx) => {
                    let query = text(request, "searchText");
                    if query.len() > 512 {
                        return Err("Search text is too long".into());
                    }
                    state["query"] = json!(query);
                    render(ctx, state)
                }
                REFRESH if available(ctx) => reload(ctx, state).await,
                ACTION => {
                    let action = route(state, request)?;
                    let method = text(action, "operation").to_owned();
                    if method == "refresh" {
                        return reload(ctx, state).await;
                    }
                    if !matches!(method.as_str(), QUIT | RESTART) || !available(ctx) {
                        return Err("Application control is unavailable".into());
                    }
                    let targets: Vec<App> = serde_json::from_value(action["data"].clone())
                        .map_err(|_| "Invalid application selection")?;
                    let verb = if method == QUIT { "Quit" } else { "Restart" };
                    let operation = if targets.len() == 1 {
                        format!("{verb} {}", targets[0].name)
                    } else {
                        format!("{verb} {} applications", targets.len())
                    };
                    let detail = if targets.len() == 1 {
                        targets[0].path.clone()
                    } else {
                        targets
                            .iter()
                            .map(|app| app.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    let confirmation = ctx.host("host.dialog.confirm", json!({
                        "title":operation,"message":"Allow this action on the selected applications?",
                        "detail":detail,"buttons":["Cancel",verb]
                    })).await?;
                    if confirmation["response"] != 1 {
                        return Ok(sdk::unchanged());
                    }
                    // The route comes from the rendered list, never from launch
                    // context or action input. Consume it before dispatch.
                    state["actions"] = Value::Null;
                    let result =
                        lifecycle(ctx, json!({"operation":method,"targets":targets}), 14).await;
                    let refreshed = refresh(ctx, state).await.is_ok();
                    if !refreshed {
                        state["apps"] = json!([]);
                    }
                    let mut status = match result {
                        Ok(reply) => {
                            let completed = reply["completed"].as_u64().unwrap_or(0);
                            let mut status = format!(
                                "{verb} succeeded for {completed} of {} applications",
                                targets.len()
                            );
                            if let Some(reason) = reply["failure"].as_str() {
                                status.push_str(&format!(". {reason}"));
                            }
                            status
                        }
                        Err(error) => error,
                    };
                    if !refreshed {
                        status.push_str(". Application list refresh failed.");
                    }
                    state["status"] = json!(status);
                    render(ctx, state)
                }
                _ => Ok(sdk::unchanged()),
            }
        })
    }
}
