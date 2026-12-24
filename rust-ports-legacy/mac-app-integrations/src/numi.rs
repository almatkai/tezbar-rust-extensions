use crate::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

pub const COMMANDS: &[&str] = &["index"];
const STORE: &str = "numi-history";

#[derive(Deserialize, Serialize)]
struct Entry {
    query: String,
    result: String,
    timestamp: i64,
}

fn entries(data: &Value) -> Vec<Entry> {
    data["history"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| serde_json::from_value(entry.clone()).ok())
        .collect()
}

#[derive(Default)]
struct Recording {
    pending: Option<Arc<AtomicBool>>,
    last: Arc<Mutex<Option<(String, i64)>>>,
}

#[derive(Default)]
pub struct HistoryRecorder {
    sessions: Mutex<HashMap<String, Recording>>,
}

impl HistoryRecorder {
    fn cancel(&self, session: &str) {
        if let Ok(mut sessions) = self.sessions.lock() {
            if let Some(pending) = sessions
                .get_mut(session)
                .and_then(|entry| entry.pending.take())
            {
                pending.store(false, Ordering::Release);
            }
        }
    }

    pub fn stop(&self, state: &Value) {
        let session = text(state, "session");
        self.cancel(session);
        if let Ok(mut sessions) = self.sessions.lock() {
            sessions.remove(session);
        }
    }

    fn schedule(&self, ctx: &ExtensionContext, state: &Value) -> Result<(), String> {
        let query = text(state, "query").trim();
        let result = text(state, "result");
        if query.is_empty() || result.is_empty() || result.trim() == query {
            return Ok(());
        }
        let query = query.to_owned();
        let result = result.to_owned();
        let max = max_history(state);
        let active = Arc::new(AtomicBool::new(true));
        let last = {
            let mut sessions = self.sessions.lock().map_err(|e| e.to_string())?;
            let session = sessions.entry(text(state, "session").into()).or_default();
            session.pending = Some(active.clone());
            session.last.clone()
        };
        let recorder = ctx.clone();
        ctx.spawn(async move {
            tokio::time::sleep(Duration::from_millis(1200)).await;
            if !active.load(Ordering::Acquire) {
                return;
            }
            let changed = sdk::update_store(&recorder, STORE, move |data| {
                if !active.load(Ordering::Acquire) {
                    return Ok(());
                }
                let mut last = last.lock().map_err(|e| e.to_string())?;
                let mut history = entries(data);
                let timestamp = chrono::Utc::now().timestamp_millis();
                history.retain(|entry| {
                    if entry.query == query {
                        return false;
                    }
                    !last.as_ref().is_some_and(|(previous, written_at)| {
                        query.starts_with(previous)
                            && entry.query == *previous
                            && entry.timestamp == *written_at
                    })
                });
                history.push(Entry {
                    query: query.clone(),
                    result,
                    timestamp,
                });
                if history.len() > max {
                    history.drain(..history.len() - max);
                }
                data["history"] = json!(history);
                *last = Some((query, timestamp));
                Ok(())
            })
            .await;
            if changed.is_ok() {
                let _ = recorder.invalidate();
            }
        })
    }

    pub async fn handle(
        &self,
        ctx: &ExtensionContext,
        operation: &str,
        state: &mut Value,
        route: &Value,
    ) -> CoreResult {
        let mut recalculate = matches!(operation, RUN | SEARCH);
        let value = text(route, "value");
        let session = text(state, "session").to_owned();
        match text(route, "verb") {
            "copy" => {
                copy(ctx, value).await?;
                return Ok(sdk::no_view("Copied Numi result"));
            }
            "paste" => {
                paste(ctx, value).await?;
                return Ok(sdk::no_view("Pasted Numi result"));
            }
            "help" => {
                open(ctx, value).await?;
                return Ok(sdk::unchanged());
            }
            "reuse" => {
                state["query"] = json!(value);
                recalculate = true;
            }
            "delete" => {
                self.cancel(&session);
                let query = value.to_owned();
                sdk::update_store(ctx, STORE, move |data| {
                    let mut history = entries(data);
                    history.retain(|entry| entry.query != query);
                    data["history"] = json!(history);
                    Ok(())
                })
                .await?;
            }
            "clear" => {
                let response = effect(
                    ctx,
                    "host.dialog.confirm",
                    json!({
                        "title":"Clear Query History",
                        "message":"This removes all saved Numi queries.",
                        "buttons":["Cancel","Clear History"],
                    }),
                )
                .await?;
                if response["response"] == 1 || response["confirmed"] == true {
                    self.cancel(&session);
                    sdk::update_store(ctx, STORE, |data| {
                        data["history"] = json!([]);
                        Ok(())
                    })
                    .await?;
                }
            }
            _ => {}
        }
        if operation == MORE {
            return Ok(sdk::unchanged());
        }
        if operation == RUN {
            state["query"] = json!(input(text(&state["arguments"], "queryArgument"))?);
        }
        if recalculate || (operation == REFRESH && state["error"].is_string()) {
            self.cancel(&session);
            state["result"] = Value::Null;
            state["error"] = Value::Null;
            let expression = text(state, "query").trim();
            if !expression.is_empty() {
                if operation == SEARCH {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
                match query(state, expression).await {
                    Ok(result) => state["result"] = json!(result),
                    Err(error) => state["error"] = json!(error),
                }
            }
            self.schedule(ctx, state)?;
        }
        let history = entries(&sdk::read_store(ctx, STORE).await?);
        Ok(render(state, history))
    }
}

fn max_history(state: &Value) -> usize {
    pref(state, "max_history_elemets")
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|limit| *limit > 0)
        .unwrap_or(10)
        .min(100)
}

async fn cli(state: &Value, expression: &str) -> Result<String, String> {
    let mut candidates: Vec<PathBuf> = vec![];
    let custom = pref(state, "numi_cli_binary_path").trim();
    if !custom.is_empty() {
        candidates.push(absolute(custom)?);
    }
    for name in [
        "/opt/homebrew/bin/numi-cli",
        "/usr/local/bin/numi-cli",
        "numi-cli",
    ] {
        let candidate = PathBuf::from(name);
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    for binary in candidates {
        if run_process(Path::new(&binary), &["--version"])
            .await
            .is_ok_and(|version| version.contains("numi-cli"))
        {
            return run_process(&binary, &[expression]).await;
        }
    }
    Err("Could not find numi-cli. Install it with brew install nikolaeu/numi/numi-cli, or set its path in preferences.".into())
}

async fn query(state: &Value, expression: &str) -> Result<String, String> {
    let output = if pref_bool(state, "use_numi_cli", true) {
        cli(state, expression).await?
    } else {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| e.to_string())?;
        let url = url_with_query("http://127.0.0.1:15055/", &[("q", expression)]);
        client.get(url).send().await
            .map_err(|_| "Numi's legacy API did not respond. Enable Alfred Integration in older Numi versions, or use numi-cli.".to_string())?
            .error_for_status().map_err(|e| e.to_string())?.text().await.map_err(|e| e.to_string())?
    };
    let output = output.trim_end();
    if output.len() > 65_536 {
        return Err("Numi result is too long".into());
    }
    Ok(output.into())
}

fn render(state: &mut Value, history: Vec<Entry>) -> Value {
    let mut view = View::default();
    let mut rows = vec![];
    let result = text(state, "result");
    if !result.trim().is_empty() {
        let id = stable_id(("current", text(state, "query")));
        let actions = view.copy_and_paste(&id, result, false);
        let row = item(&id, result, "", actions);
        rows.push(section("Current", vec![row]));
    }
    if let Some(error) = state["error"].as_str() {
        let url = if pref_bool(state, "use_numi_cli", true) {
            "https://github.com/nikolaeu/numi#numi-cli"
        } else {
            "https://numi.app/"
        };
        let action = view.action("help", "Open Numi Instructions", "help", url);
        let mut error_row = item("error", "Could not calculate", error, vec![action]);
        error_row["props"]["icon"] = json!("resources/empty-view.png");
        rows.push(error_row);
    }
    if !history.is_empty() {
        let clear = view.action("history", "Clear History", "clear", "");
        let mut previous = vec![];
        for entry in history.into_iter().rev().take(max_history(state)) {
            let id = stable_id(("history", &entry.query));
            let mut actions = vec![view.action(&id, "Use This Query", "reuse", &entry.query)];
            actions.extend(view.copy_and_paste(&id, &entry.result, false));
            actions.push(view.action(&id, "Delete Entry", "delete", &entry.query));
            actions.push(clear.clone());
            let mut row = item(&id, &entry.query, &entry.result, actions);
            row["props"]["accessories"] = json!([{"date":entry.timestamp}]);
            previous.push(row);
        }
        rows.push(section("History", previous));
    }
    if rows.is_empty() {
        let mut row = empty(
            "Enter a calculation",
            "For example, 15% of 240 or 3.5 hours to minutes.",
        );
        row["props"]["icon"] = json!("resources/empty-view.png");
        rows.push(row);
    }
    let root = list("Enter a Numi query…", state, rows);
    view.finish("Query Numi", root, state)
}
