//! Hermes Agent: questions, conversations and text tasks for a Hermes API server.
use crate::{
    chats::{self, Service},
    detached,
    kit::{self, Panel, Place},
    stream::{self, Ask, Phase},
};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};
use url::Url;

const NAME: &str = "Hermes";
const MODEL: &str = "hermes-agent";
const DASHBOARD_PORT: u16 = 9119;
const MAX_TEXT: usize = 100_000;

/// `(id, title, instruction, icon)`
const TASKS: [(&str, &str, &str, &str); 10] = [
    ("explain", "Explain", "Explain the following text in plain words.", "QuestionMark"),
    ("summarize", "Summarize", "Give a short summary of the following text.", "Document"),
    ("fix-grammar", "Fix Grammar", "Correct the grammar and spelling of the following text. Reply with the corrected text only.", "Pencil"),
    ("improve", "Improve Writing", "Rewrite the following text so that it reads better, without changing what it says. Reply with the new text only.", "Stars"),
    ("simplify", "Simplify", "Rewrite the following text so that it is easier to understand.", "MinusCircle"),
    ("expand", "Expand", "Write a more detailed version of the following text.", "PlusCircle"),
    ("translate", "Translate to English", "Translate the following text into English.", "Globe"),
    ("code-explain", "Explain Code", "Explain what the following code does.", "Code"),
    ("code-review", "Review Code", "Review the following code and suggest improvements.", "Eye"),
    ("bullet-points", "Make Bullet Points", "Turn the following text into a clear bulleted list.", "BulletPoints"),
];

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "chat" => chats::handle(Service::Hermes, ctx, op, payload, state).await,
        "status" => match op {
            "extension:run-command" => status(payload, state).await,
            "extension:invoke-action" => {
                let (verb, data) = ui::route(state, payload).unwrap_or_default();
                match kit::common(ctx, &verb, &data).await {
                    Some(done) => done,
                    None => status(payload, state).await,
                }
            }
            _ => Ok(sdk::unchanged()),
        },
        "open-webchat" => match op {
            "extension:run-command" => open_webchat(ctx, payload).await,
            _ => Ok(sdk::unchanged()),
        },
        _ => single(ctx, command, op, payload, state).await,
    }
}

/// The server address without a slash at the end. `/v1` belongs to the requests.
fn endpoint(payload: &Value) -> Result<String, String> {
    let text = kit::preference(payload, "endpoint");
    let text = if text.is_empty() { "http://127.0.0.1:8642".into() } else { text };
    let text = if text.contains("://") { text } else { format!("http://{text}") };
    let bad = "The API endpoint in the settings is not a web address";
    let safe = web::safe_link(&text).ok_or(bad)?;
    let mut url = Url::parse(&safe).map_err(|_| bad)?;
    url.set_query(None);
    url.set_fragment(None);
    let base = url.as_str().trim_end_matches('/');
    Ok(base.strip_suffix("/v1").unwrap_or(base).to_owned())
}

fn get(payload: &Value, address: String, seconds: u64) -> web::Request {
    let request = web::Request::get(address).allow_http().timeout(seconds);
    match kit::preference(payload, "token") {
        token if token.is_empty() => request,
        token => request.bearer(&token),
    }
}

fn pick(models: &Value) -> String {
    let ids: Vec<&str> = kit::list(&models["data"]).iter().filter_map(|m| m["id"].as_str()).filter(|id| !id.is_empty()).collect();
    ids.iter().find(|id| **id == MODEL).or(ids.first()).copied().unwrap_or(MODEL).to_owned()
}

pub async fn ask(payload: &Value, model: &str, messages: Vec<Value>) -> Result<Ask, String> {
    let base = endpoint(payload)?;
    let model = match model.trim() {
        // The request itself reports a server that does not answer.
        "" => get(payload, format!("{base}/v1/models"), 8).json().await.map_or(MODEL.into(), |m| pick(&m)),
        model => model.to_owned(),
    };
    let token = kit::preference(payload, "token");
    let headers = if token.is_empty() { vec![] } else { vec![("Authorization", format!("Bearer {token}"))] };
    let body = json!({"model": model, "messages": messages, "stream": true});
    Ok(Ask { service: NAME, url: format!("{base}/v1/chat/completions"), headers, body, claude: false, secret: token })
}

/// The commands with one question and one answer: `ask`, `clipboard` and `selected-text`.
async fn single(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => begin(ctx, command, payload, state).await,
        "extension:refresh-session" if state["screen"] == "answer" => Ok(answer(command, payload, state)),
        "extension:dispose-session" => {
            stream::close(payload).await;
            Ok(sdk::unchanged())
        }
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(done) = kit::common(ctx, &verb, &data).await {
                return done;
            }
            let given = || stream::current(payload).map(|r| r.snapshot().text).unwrap_or_default();
            match verb.as_str() {
                "submit" => {
                    let typed = kit::field(payload, &format!("question-{}", state["form"])).trim().to_owned();
                    match (command, typed.is_empty()) {
                        ("ask", true) => return Err("Type a question first".into()),
                        (_, true) => state["asked"] = json!("What is this?"),
                        _ => state["asked"] = json!(typed),
                    }
                    question(ctx, command, payload, state)
                }
                "task" => {
                    state["task"] = data;
                    question(ctx, command, payload, state)
                }
                "retry" => question(ctx, command, payload, state),
                "stop" => {
                    if let Some(run) = stream::current(payload) {
                        run.finish().await;
                    }
                    Ok(answer(command, payload, state))
                }
                "copy-answer" => ui::copy_text(ctx, &given(), "Answer copied").await,
                "copy-all" => ui::copy_text(ctx, &everything(command, state, &given()), "Copied").await,
                "paste" => {
                    let reply = ctx.host("host.clipboard.pasteText", json!({"text": given()})).await?;
                    ui::checked(reply, "Tezbar could not paste the answer")?;
                    Ok(ui::hud("Pasted"))
                }
                "restart" => begin(ctx, command, payload, state).await,
                _ => {
                    stream::close(payload).await;
                    Ok(first(command, state))
                }
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

async fn begin(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "ask" => {
            let asked = kit::argument(payload, "question");
            if !asked.is_empty() {
                state["asked"] = json!(asked);
                return question(ctx, command, payload, state);
            }
        }
        _ => {
            let reply = match command {
                "clipboard" => ctx.host("host.clipboard.read", json!({"format": "text"})).await,
                _ => ctx.host("host.selection.read", json!({"kind": "text"})).await,
            };
            let text = reply.ok().and_then(|r| r.as_str().or(r["text"].as_str()).map(str::to_owned)).unwrap_or_default();
            if text.trim().is_empty() {
                let (title, body) = match command {
                    "clipboard" => ("The clipboard has no text", "Copy some text, then choose Refresh."),
                    _ => ("No text is selected", "Select text in another app, then run this command again."),
                };
                let mut view = View::default();
                let actions = vec![view.act("Refresh", "restart", Value::Null)];
                return Ok(kit::message(view, state, title, body, actions));
            }
            state["source"] = json!(text);
        }
    }
    Ok(first(command, state))
}

/// The form of `ask` and `clipboard`, or the list of tasks.
fn first(command: &str, state: &mut Value) -> Value {
    state["screen"] = json!("first");
    let mut view = View::default();
    let source = ui::text(state, "source").to_owned();
    if command == "selected-text" {
        let rows = TASKS
            .iter()
            .map(|(id, title, _, icon)| {
                let actions = vec![view.act(title, "task", *id)];
                let mut row = ui::list_item(id, title, "", None, actions);
                row["props"]["icon"] = json!(icon);
                row
            })
            .collect();
        let shown = kit::clip(&ui::clean_line(&source, 400), 120);
        let root = ui::node("List", json!({"searchBarPlaceholder": "What to do with the text"}), vec![ui::section(&shown, rows)]);
        return view.finish(state, "Selected Text", root);
    }
    // The app keeps typed text by field id, so every new form gets a new one.
    let number = state["form"].as_u64().unwrap_or(0) + 1;
    state["form"] = json!(number);
    let send = view.send("Ask Hermes", "submit", Value::Null);
    let (title, hint) = match command {
        "clipboard" => ("Question", "What is this?"),
        _ => ("Question", "Ask Hermes anything"),
    };
    let mut fields = vec![ui::node("Form.TextArea", json!({"id": format!("question-{number}"), "title": title, "placeholder": hint}), vec![])];
    if command == "clipboard" {
        fields.push(ui::node("Form.Separator", json!({}), vec![]));
        fields.push(ui::node("Form.Description", json!({"title": "Clipboard", "text": kit::clip(&source, 600)}), vec![]));
    }
    view.finish(state, "Ask Hermes", ui::node("Form", json!({"navigationTitle": "Ask Hermes", "actionIds": [send]}), fields))
}

fn task(state: &Value) -> Option<&'static (&'static str, &'static str, &'static str, &'static str)> {
    TASKS.iter().find(|(id, ..)| state["task"] == *id)
}

fn question(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let source = ui::text(state, "source");
    let text = match command {
        "ask" => ui::text(state, "asked").to_owned(),
        "clipboard" => format!("{}\n\nThis is the text on my clipboard:\n\n{source}", ui::text(state, "asked")),
        _ => format!("{}\n\n{source}", task(state).ok_or("Choose what to do with the text")?.2),
    };
    if text.len() > MAX_TEXT {
        return Err("This text is too long for one question. Use at most about 100,000 characters.".into());
    }
    if stream::current(payload).is_some_and(|r| r.working()) {
        return Err("Hermes is still answering. Wait, or stop it first.".into());
    }
    let (own, model) = (payload.clone(), kit::preference(payload, "modelName"));
    let request = async move { ask(&own, &model, vec![json!({"role": "user", "content": text})]).await };
    stream::start(ctx, payload, "", request, |_, _| async { None })?;
    Ok(answer(command, payload, state))
}

fn everything(command: &str, state: &Value, answer: &str) -> String {
    let (asked, source) = (ui::text(state, "asked"), ui::text(state, "source"));
    match command {
        "ask" => format!("Question:\n{asked}\n\nAnswer:\n{answer}"),
        "clipboard" => format!("Question:\n{asked}\n\nClipboard:\n{source}\n\nAnswer:\n{answer}"),
        _ => format!("Original:\n{source}\n\n{}:\n{answer}", task(state).map_or("Result", |t| t.1)),
    }
}

fn answer(command: &str, payload: &Value, state: &mut Value) -> Value {
    state["screen"] = json!("answer");
    let mut view = View::default();
    let Some(run) = stream::current(payload) else {
        return first(command, state);
    };
    let now = run.snapshot();
    let busy = now.phase == Phase::Working;
    let mut actions = vec![];
    if busy {
        actions.push(view.act("Stop", "stop", Value::Null));
    }
    if !now.text.trim().is_empty() {
        let paste = (command != "ask" && !busy).then(|| view.act("Paste Answer", "paste", Value::Null));
        let copy = view.act("Copy Answer", "copy-answer", Value::Null);
        // The result of a text task usually replaces the text.
        match command {
            "selected-text" => actions.extend(paste.into_iter().chain([copy])),
            _ => actions.extend([copy].into_iter().chain(paste)),
        }
        actions.push(view.act("Copy Everything", "copy-all", Value::Null));
    }
    if !busy {
        actions.push(view.act("Ask Again", "retry", Value::Null));
    }
    actions.push(view.act(if command == "selected-text" { "Choose Another Task" } else { "New Question" }, "first", Value::Null));
    actions.push(view.act("Open Settings", "settings", Value::Null));
    let title = match command {
        "selected-text" => task(state).map_or("Result", |t| t.1).to_owned(),
        _ => ui::clean_line(ui::text(state, "asked"), 2000),
    };
    let source = ui::text(state, "source");
    let quote = if source.is_empty() { String::new() } else { format!("{}\n\n", kit::fenced(&kit::clip(source, 500))) };
    let text = match busy && now.text.trim().is_empty() {
        true => "Waiting for Hermes…".to_owned(),
        false => stream::answer_markdown(&now.text),
    };
    let below = stream::footnote(&now.phase, now.note.as_deref());
    let props = json!({
        "markdown": format!("## {}\n\n{quote}{text}{below}", ui::escape_markdown(&title)),
        "isLoading": busy, "actionIds": actions, "backActionId": view.hook("first", Value::Null),
    });
    view.finish(state, "Hermes", ui::node("Detail", props, vec![]))
}

async fn status(payload: &Value, state: &mut Value) -> CoreResult {
    let base = match endpoint(payload) {
        Ok(base) => base,
        Err(reason) => return Ok(kit::setup(state, "Check the API endpoint", &reason)),
    };
    let token = !kit::preference(payload, "token").is_empty();
    let started = Instant::now();
    let reply = get(payload, format!("{base}/v1/models"), 10).send().await;
    let latency = started.elapsed().as_millis();
    let place = Place::Detail;
    let mut lines = vec![place.label("Endpoint", &base), place.label("Token", if token { "Set" } else { "Not set" })];
    let problem = match reply {
        Ok(reply) if reply.ok() => {
            let models = reply.json().unwrap_or_default();
            let model = match kit::preference(payload, "modelName") {
                name if name.is_empty() => pick(&models),
                name => name,
            };
            lines.push(place.label("Model", &model));
            lines.push(place.label("Answered In", &format!("{latency} ms")));
            // Only Hermes itself has this address; other compatible servers may not.
            if let Ok(health) = get(payload, format!("{base}/health"), 2).json().await {
                for (title, key) in [("Version", "version"), ("Sessions", "sessions")] {
                    match &health[key] {
                        Value::String(text) => lines.push(place.label(title, &ui::clean_line(text, 80))),
                        Value::Number(number) => lines.push(place.label(title, &number.to_string())),
                        _ => {}
                    }
                }
            }
            None
        }
        Ok(reply) if matches!(reply.status, 401 | 403) => Some(match token {
            true => "The server rejected the API token. It has to equal the server's API_SERVER_KEY.".to_owned(),
            false => "The server asks for an API token. Paste its API_SERVER_KEY into the settings.".to_owned(),
        }),
        Ok(reply) => reply.success().err(),
        Err(reason) => Some(reason),
    };
    lines.insert(0, match problem {
        None => place.tags("Status", &[("Connected".to_owned(), "green")]),
        Some(_) => place.tags("Status", &[("Not connected".to_owned(), "red")]),
    });
    let markdown = match &problem {
        None => "# Hermes is connected\n\nThe API server answers and lists its models.".to_owned(),
        Some(reason) => format!(
            "# Hermes is not connected\n\n{}\n\n- Run `hermes status` in a terminal to see whether the server runs.\n- The server starts only with `API_SERVER_ENABLED=true` and a key in `API_SERVER_KEY`.\n- The endpoint and token in the settings must match the server. A local server uses `http://127.0.0.1:8642`.",
            ui::escape_markdown(reason),
        ),
    };
    let mut view = View::default();
    let actions = vec![
        view.act("Refresh", "refresh", Value::Null),
        view.act("Copy Endpoint", "copy", base.as_str()),
        view.act("Open in Browser", "open", base.as_str()),
        view.act("Open Settings", "settings", Value::Null),
    ];
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["metadata"] = place.metadata(lines);
    Ok(view.finish(state, "Hermes Status", root))
}

/// Whether something serves pages there. A server that is still starting may answer with 5xx.
async fn serves(address: &str) -> bool {
    web::Request::get(address).allow_http().timeout(2).send().await.is_ok_and(|r| r.status < 500)
}

fn program() -> Option<PathBuf> {
    let usual = if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).or_else(dirs::data_local_dir)?;
        local.join("hermes").join("bin").join("hermes.exe")
    } else {
        kit::home()?.join(".local").join("bin").join("hermes")
    };
    if usual.is_file() { Some(usual) } else { kit::on_path("hermes") }
}

async fn open_webchat(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let base = Url::parse(&endpoint(payload)?).map_err(|_| "The API endpoint in the settings is not a web address")?;
    let host = match base.host_str().unwrap_or_default() {
        "0.0.0.0" | "" => "127.0.0.1",
        host => host,
    };
    let address = format!("http://{host}:{DASHBOARD_PORT}");
    if !serves(&address).await {
        if !matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
            return Err(format!("The Hermes dashboard does not run on {host}. Start it there with: hermes dashboard"));
        }
        let program = program().ok_or("The hermes program was not found. Install Hermes, or start the dashboard yourself with: hermes dashboard")?;
        let start = move || detached::start(&program, &["dashboard", "--no-open"]);
        let started = tokio::task::spawn_blocking(start).await.map_err(|_| "Hermes could not be started")?;
        started.map_err(|reason| format!("Hermes could not be started: {}", ui::clean_line(&reason, 200)))?;
        let begun = Instant::now();
        while !serves(&address).await {
            if begun.elapsed() > Duration::from_secs(30) {
                return Err("The Hermes dashboard did not start within 30 seconds. Run this in a terminal to see why: hermes dashboard".into());
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
    ui::open_url(ctx, &address).await?;
    Ok(sdk::no_view("Hermes webchat opened"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_are_cleaned() {
        let of = |text: &str| endpoint(&json!({"preferences": {"endpoint": text}}));
        assert_eq!(of("").as_deref(), Ok("http://127.0.0.1:8642"));
        assert_eq!(of("https://a.dev/hermes/v1/").as_deref(), Ok("https://a.dev/hermes"));
        assert_eq!(of("localhost:8642//").as_deref(), Ok("http://localhost:8642"));
        for bad in ["ftp://a.dev", "https://u:p@a.dev", "http://", "👋 нет"] {
            assert!(of(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_agent_is_preferred_among_the_models() {
        assert_eq!(pick(&json!({"data": [{"id": "x"}, {"id": "hermes-agent"}]})), "hermes-agent");
        assert_eq!(pick(&json!({"data": [{"id": ""}, {"id": "x"}]})), "x");
        assert_eq!(pick(&json!([])), "hermes-agent");
    }

    #[test]
    fn copied_text_names_its_parts() {
        let state = json!({"asked": "q", "source": "s", "task": "translate"});
        assert_eq!(everything("ask", &state, "a"), "Question:\nq\n\nAnswer:\na");
        assert!(everything("clipboard", &state, "a").contains("Clipboard:\ns"));
        assert_eq!(everything("selected-text", &state, "a"), "Original:\ns\n\nTranslate to English:\na");
    }
}
