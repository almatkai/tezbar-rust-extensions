//! Tabstack: a page as Markdown, an analysis of a page, research with sources and a browser agent.
//!
//! Every request takes from seconds to minutes, so it runs beside its screen. The screen is drawn
//! again whenever the job has something new.
use crate::kit::{self, array, text, Fault, View};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, OnceLock,
    },
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::Notify;

const API: &str = "https://api.tabstack.ai/v1";
const NO_KEY: &str = "Add your Tabstack API key in the extension settings. You can create one at console.tabstack.ai.";
const REDRAW: Duration = Duration::from_millis(300);
const LONGEST: Duration = Duration::from_secs(600);
const MAX_SHOWN: usize = 400_000;
const MAX_EVENT: usize = 4 * 1024 * 1024;
const MAX_LINES: usize = 300;

/// What the user asked for. It is kept in the session, so that it can run again.
#[derive(Clone)]
struct Ask {
    command: String,
    title: String,
    url: String,
    path: &'static str,
    body: Value,
}

fn ask(command: &str, payload: &Value) -> Result<Ask, Fault> {
    let argument = |name: &str| text(&payload["argumentValues"], name).trim().to_owned();
    let page = || kit::typed_url(&argument("url")).ok_or("Enter the full address of a web page, such as https://example.com/page");
    let words = |name: &str, missing: &str| Some(argument(name)).filter(|words| !words.is_empty()).ok_or_else(|| Fault::from(missing));
    let (title, url, path, body) = match command {
        "extract" => {
            let url = page()?;
            (url.clone(), url.clone(), "/extract/markdown", json!({"url": url}))
        }
        "generate" => {
            let (url, wanted) = (page()?, words("instructions", "Enter what to look for on the page")?);
            let list = json!({"type": "array", "items": {"type": "string"}});
            let schema = json!({
                "type": "object", "required": ["title", "summary", "key_points"],
                "properties": {"title": {"type": "string"}, "summary": {"type": "string"}, "key_points": list, "takeaways": list},
            });
            let body = json!({"url": url, "instructions": wanted, "json_schema": schema});
            (url.clone(), url, "/generate/json", body)
        }
        "research" => {
            let query = words("query", "Enter a question")?;
            let mode = if payload["preferences"]["researchMode"] == "balanced" { "balanced" } else { "fast" };
            (query.clone(), String::new(), "/research", json!({"query": query, "mode": mode}))
        }
        "automate" => {
            let (task, url) = (words("task", "Enter what the agent should do")?, page()?);
            let body = json!({"task": task, "url": url, "guardrails": "browse and extract only"});
            (task, url, "/automate", body)
        }
        _ => return Err("Unknown command".into()),
    };
    Ok(Ask { command: command.into(), title: ui::clean_line(&title, 300), url, path, body })
}

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    Working,
    Done,
    Stopped,
    Failed(Fault),
}

#[derive(Clone)]
struct Job {
    /// Tells this run from an earlier one in the same session.
    run: u64,
    /// Grows with every change, so that a redraw without news can be skipped.
    version: u64,
    phase: Phase,
    /// What the service reported so far, as plain text.
    lines: Vec<String>,
    /// Markdown, exactly as it is copied.
    result: String,
    stop: Arc<Notify>,
}

impl Job {
    fn new(run: u64) -> Self {
        Self { run, version: 0, phase: Phase::Working, lines: vec![], result: String::new(), stop: Arc::default() }
    }

    fn say(&mut self, line: impl AsRef<str>) {
        let line = ui::clean_line(line.as_ref(), 500);
        if !line.is_empty() && self.lines.last() != Some(&line) {
            self.lines.push(line);
            if self.lines.len() > MAX_LINES {
                self.lines.remove(0);
            }
        }
    }
}

type Jobs = BTreeMap<String, Job>;

/// By session. A job goes on between calls, so it cannot live in the session state.
fn jobs() -> MutexGuard<'static, Jobs> {
    static JOBS: Mutex<Jobs> = Mutex::new(BTreeMap::new());
    JOBS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Splits server-sent events out of a byte stream, wherever its chunks end.
#[derive(Default)]
struct Events {
    buffer: Vec<u8>,
    name: String,
    data: String,
}

impl Events {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<(String, String)>, Fault> {
        self.buffer.extend_from_slice(bytes);
        let mut ready = vec![];
        let mut from = 0;
        while let Some(length) = self.buffer[from..].iter().position(|b| *b == b'\n') {
            let line = String::from_utf8_lossy(&self.buffer[from..from + length]).into_owned();
            from += length + 1;
            ready.extend(self.line(&line));
        }
        self.buffer.drain(..from);
        if self.buffer.len() + self.data.len() > MAX_EVENT {
            return Err("Tabstack sent more than Tezbar accepts at once".into());
        }
        Ok(ready)
    }

    fn line(&mut self, line: &str) -> Option<(String, String)> {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            let (name, data) = (std::mem::take(&mut self.name), std::mem::take(&mut self.data));
            return (!data.is_empty()).then_some((name, data));
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.name = value.into(),
            "data" => {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(value);
            }
            _ => {}
        }
        None
    }

    /// The last event, if the stream ended without the blank line after it.
    fn rest(&mut self) -> Option<(String, String)> {
        let line = String::from_utf8_lossy(&std::mem::take(&mut self.buffer)).into_owned();
        self.line(&line).or_else(|| self.line(""))
    }
}

/// A value for one line of the log.
fn brief(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Takes one event into the job. `Ok(true)` means that the answer is complete.
fn take(job: &mut Job, name: &str, data: &Value, key: &str) -> Result<bool, Fault> {
    let failed = |said: &str| {
        let said = ui::clean_line(said, 10_000).replace(key, "***");
        let said = ui::bounded(&said, 300);
        Fault::from(if said.is_empty() { "Tabstack stopped without a reason".into() } else { format!("Tabstack says: {said}") })
    };
    match name {
        "error" => {
            let error = &data["error"];
            return Err(failed(error["message"].as_str().or(error.as_str()).unwrap_or_default()));
        }
        "task:started" => job.say(format!("Started on {}", text(data, "url"))),
        "agent:step" => job.say(format!("Step {}", brief(&data["currentIteration"]))),
        "agent:action" => {
            let mut line = format!("Action: {}", brief(&data["action"]));
            for (mark, part) in [(" on ", &data["ref"]), (" with ", &data["value"])] {
                let part = brief(part);
                if !part.is_empty() {
                    line.push_str(mark);
                    line.push_str(&part);
                }
            }
            job.say(line);
        }
        "agent:extracted" => job.say(format!("Found: {}", brief(&data["extractedData"]))),
        "task:aborted" => return Err(failed(data["reason"].as_str().unwrap_or(text(data, "finalAnswer")))),
        // The agent ends with `task:completed`, and the whole stream with `complete`.
        "task:completed" => {
            let answer = text(data, "finalAnswer").trim();
            if data["success"] == false {
                job.say("The agent reports that it did not finish the task");
            }
            job.result = if answer.is_empty() { "The task ended without an answer.".into() } else { answer.into() };
            return Ok(true);
        }
        "complete" if data["report"].is_string() => {
            job.result = report(data);
            return Ok(true);
        }
        "complete" if data["success"] == false && job.result.is_empty() => return Err(failed(text(&data["error"], "message"))),
        "complete" => {
            let answer = text(data, "finalAnswer").trim();
            if !answer.is_empty() {
                job.result = answer.into();
            }
            return Ok(!job.result.is_empty());
        }
        "iteration:start" => {
            job.say(format!("Round {} of {}: {}", brief(&data["iteration"]), brief(&data["maxIterations"]), text(data, "message")));
            for query in array(&data["queries"]).iter().filter_map(Value::as_str).take(20) {
                job.say(format!("Searching for {query}"));
            }
        }
        _ if name == "agent:status" || name.ends_with(":start") || name.ends_with(":end") || name == "start" => {
            job.say(text(data, "message"));
        }
        // Metrics, screenshots and debug events say nothing to the reader.
        _ => {}
    }
    Ok(false)
}

fn report(data: &Value) -> String {
    let mut out = text(data, "report").trim().to_owned();
    let mut sources = String::new();
    for (index, page) in array(&data["metadata"]["citedPages"]).iter().take(200).enumerate() {
        let Some(link) = web::safe_link(text(page, "url")) else { continue };
        let title = ui::clean_line(text(page, "title"), 300);
        let title = if title.is_empty() { link.clone() } else { title };
        let title = title.replace('\\', "\\\\").replace('[', "\\[").replace(']', "\\]");
        let link = link.replace('(', "%28").replace(')', "%29");
        let marks: Vec<String> = ["relevance", "reliability"]
            .into_iter()
            .map(|name| (name, ui::clean_line(&brief(&page[name]), 40)))
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| format!("{name}: {value}"))
            .collect();
        let marks = if marks.is_empty() { String::new() } else { format!(" ({})", marks.join(", ")) };
        sources.push_str(&format!("{}. [{title}]({link}){marks}\n", index + 1));
    }
    if !sources.is_empty() {
        out.push_str(&format!("\n\n## Sources\n\n{sources}"));
    }
    out
}

fn analysis(data: &Value) -> Result<String, Fault> {
    let title = ui::clean_line(text(data, "title"), 300);
    let mut out = format!("# {}\n", if title.is_empty() { "Analysis" } else { &title });
    let summary = text(data, "summary").trim();
    if !summary.is_empty() {
        out.push_str(&format!("\n{summary}\n"));
    }
    let mut empty = summary.is_empty();
    for (heading, name) in [("Key Points", "key_points"), ("Takeaways", "takeaways")] {
        let points: Vec<String> = array(&data[name]).iter().filter_map(Value::as_str).map(|point| format!("- {}\n", ui::clean_line(point, 5000))).collect();
        if !points.is_empty() {
            empty = false;
            out.push_str(&format!("\n## {heading}\n\n{}", points.concat()));
        }
    }
    if empty { Err("Tabstack returned no analysis for this page".into()) } else { Ok(out) }
}

/// The JSON of a good answer, or a reason that fits this service.
fn answer(reply: web::Reply, key: &str) -> Result<Value, Fault> {
    if reply.status == 422 {
        return Err("Tabstack could not read that page. Check that the address is public and works in a browser.".into());
    }
    kit::answer(reply, key)
}

/// `web::Request` reads an answer to its end, so the two streams need a client of their own.
async fn connect(path: &str, key: &str, body: &Value) -> Result<reqwest::Response, Fault> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            // A redirect must never carry the key to another host.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(240))
            .https_only(!cfg!(feature = "fixture-network"))
            .user_agent("Tezbar-Extension/0.1")
            .build()
            .ok()
    });
    let client = client.as_ref().ok_or("Could not start the HTTP client")?;
    let request = client.post(address(&format!("{API}{path}"))).bearer_auth(key).header("Accept", "text/event-stream").json(body);
    let mut response = request.send().await.map_err(|error| {
        if error.is_timeout() { "Tabstack took too long to answer" } else { "Could not reach Tabstack. Check your connection." }
    })?;
    if response.status().is_success() {
        return Ok(response);
    }
    let (status, headers, mut body) = (response.status().as_u16(), response.headers().clone(), vec![]);
    while let Ok(Some(chunk)) = response.chunk().await {
        body.extend_from_slice(&chunk);
        if body.len() > 64 * 1024 {
            break;
        }
    }
    Err(answer(web::Reply { status, headers, body }, key).err().unwrap_or_else(|| "Tabstack refused the request".into()))
}

/// Tests only: the same detour as in `web::Request`.
#[cfg(feature = "fixture-network")]
fn address(url: &str) -> String {
    match std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN") {
        Ok(origin) if origin.starts_with("http://127.0.0.1:") => format!("{origin}/{}", url.trim_start_matches("https://")),
        _ => url.to_owned(),
    }
}

#[cfg(not(feature = "fixture-network"))]
fn address(url: &str) -> &str {
    url
}

/// Changes the job, unless the session has ended or runs something newer.
fn change<T>(session: &str, run: u64, edit: impl FnOnce(&mut Job) -> T) -> Option<T> {
    let mut jobs = jobs();
    let job = jobs.get_mut(session).filter(|job| job.run == run)?;
    job.version += 1;
    Some(edit(job))
}

async fn stream(ctx: &ExtensionContext, session: &str, run: u64, ask: &Ask, key: &str) -> Result<(), Fault> {
    let mut response = connect(ask.path, key, &ask.body).await?;
    let (mut events, mut complete, mut dirty, mut drawn) = (Events::default(), false, false, None::<Instant>);
    loop {
        let wait = drawn.map_or(Duration::ZERO, |at| REDRAW.saturating_sub(at.elapsed()));
        let chunk = tokio::select! {
            chunk = response.chunk() => chunk,
            _ = tokio::time::sleep(wait), if dirty => {
                (dirty, drawn) = (false, Some(Instant::now()));
                let _ = ctx.invalidate();
                continue;
            }
        };
        let (ready, ended) = match chunk {
            Ok(Some(bytes)) => (events.push(&bytes)?, false),
            Ok(None) | Err(_) => (events.rest().into_iter().collect(), true),
        };
        for (name, data) in ready {
            // Half an event at the end is reported below as a dropped connection.
            let Ok(data) = serde_json::from_str::<Value>(&data) else { continue };
            complete |= change(session, run, |job| take(job, &name, &data, key)).unwrap_or(Ok(true))?;
            dirty = true;
        }
        if complete {
            return Ok(());
        }
        if ended {
            return Err("The connection ended before the answer was complete".into());
        }
    }
}

async fn single(session: &str, run: u64, ask: &Ask, key: &str) -> Result<(), Fault> {
    let request = web::Request::post(format!("{API}{}", ask.path), ask.body.clone()).bearer(key).timeout(300);
    let data = answer(request.limit(16 * 1024 * 1024).send().await?, key)?;
    let result = if ask.command == "extract" { text(&data, "content").trim().to_owned() } else { analysis(&data)? };
    if result.is_empty() {
        return Err("Tabstack found no text on this page".into());
    }
    change(session, run, |job| job.result = result);
    Ok(())
}

fn start(ctx: &ExtensionContext, session: &str, ask: Ask, key: String) -> Result<(), String> {
    static RUNS: AtomicU64 = AtomicU64::new(1);
    let run = RUNS.fetch_add(1, Ordering::Relaxed);
    let job = Job::new(run);
    let stop = job.stop.clone();
    if let Some(old) = jobs().insert(session.into(), job) {
        old.stop.notify_one();
    }
    let (own, session) = (ctx.clone(), session.to_owned());
    ctx.spawn(async move {
        let work = async {
            match ask.command.as_str() {
                "extract" | "generate" => single(&session, run, &ask, &key).await,
                _ => stream(&own, &session, run, &ask, &key).await,
            }
        };
        let phase = tokio::select! {
            biased;
            _ = stop.notified() => Phase::Stopped,
            result = tokio::time::timeout(LONGEST, work) => match result {
                Ok(Ok(())) => Phase::Done,
                Ok(Err(fault)) => Phase::Failed(fault),
                Err(_) => Phase::Failed("Tabstack did not finish within ten minutes".into()),
            },
        };
        change(&session, run, |job| job.phase = phase);
        let _ = own.invalidate();
        // A redraw that met a running action was skipped; ask once more.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = own.invalidate();
    })
}

/// The answer is Markdown from outside. Its pictures become text, except in code, because drawing
/// them would load addresses that nobody chose.
fn without_pictures(raw: &str) -> String {
    let (mut out, mut fence) = (String::with_capacity(raw.len()), None::<String>);
    for line in raw.split_inclusive('\n') {
        let bare = line.trim_start();
        let mark = bare.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run: String = bare.chars().take_while(|c| Some(*c) == mark).collect();
        match &fence {
            Some(open) => {
                if run.starts_with(open.as_str()) && bare[run.len()..].trim().is_empty() {
                    fence = None;
                }
                out.push_str(line);
            }
            None if run.len() >= 3 => {
                fence = Some(run);
                out.push_str(line);
            }
            None => out.push_str(&line.replace("![", "!\\[").replace("<img", "&lt;img").replace("<IMG", "&lt;IMG")),
        }
    }
    out
}

fn draw(state: &mut Value, ask: &Ask, job: &Job) -> Value {
    let mut view = View::default();
    let heading = match ask.command.as_str() {
        "extract" => "Extracting the page",
        "generate" => "Analyzing the page",
        "research" => "Researching",
        _ => "Working on the task",
    };
    let log: String = job.lines.iter().map(|line| format!("- {}\n", ui::escape_markdown(line))).collect();
    let log = if log.is_empty() { String::new() } else { format!("\n## Steps\n\n{log}") };
    let asked = ui::escape_markdown(&ask.title);
    let mut actions = vec![];
    let markdown = match &job.phase {
        Phase::Working => {
            actions.push(view.action("Stop", "stop", Value::Null));
            format!("# {heading}\n\n{asked}\n{}", if log.is_empty() { "\nThis can take a few minutes.\n" } else { &log })
        }
        Phase::Done => {
            actions.push(view.action("Copy Result", "result", Value::Null));
            let shown = without_pictures(&ui::bounded(&job.result, MAX_SHOWN));
            let cut = if job.result.len() > MAX_SHOWN { "\n\n*This is the first part. Copy Result copies all of it.*\n" } else { "" };
            format!("{shown}{cut}\n{}", if ask.command == "automate" { &log } else { "" })
        }
        Phase::Stopped => format!("# Stopped\n\n{asked}\n{log}"),
        Phase::Failed(fault) => {
            if fault.settings {
                actions.push(view.action("Open Settings", "settings", Value::Null));
            }
            format!("# This did not work\n\n{}\n\n{asked}\n{log}", ui::escape_markdown(&fault.message))
        }
    };
    if job.phase != Phase::Working {
        actions.push(view.action("Run Again", "again", Value::Null));
    }
    if !ask.url.is_empty() {
        actions.push(view.action("Open Page in Browser", "open", ask.url.as_str()));
    }
    state["run"] = json!([job.run, job.version]);
    let props = json!({"markdown": markdown, "isLoading": job.phase == Phase::Working, "actionIds": actions});
    view.finish(state, &ask.title, ui::node("Detail", props, vec![]))
}

/// The screen for a missing key or an argument that makes no sense. Nothing was sent.
fn refused(state: &mut Value, fault: &Fault) -> Value {
    let mut view = View::default();
    let mut actions = vec![];
    if fault.settings {
        actions.push(view.action("Open Settings", "settings", Value::Null));
    }
    actions.push(view.action("Refresh", "again", Value::Null));
    let markdown = format!("# {}\n\n{}", if fault.settings { "Check the Settings" } else { "Something Is Missing" }, ui::escape_markdown(&fault.message));
    view.finish(state, "Tabstack", kit::page(&markdown, actions))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let session = text(payload, "sessionId").to_owned();
    if op == "extension:dispose-session" {
        if let Some(job) = jobs().remove(&session) {
            job.stop.notify_one();
        }
        return Ok(sdk::unchanged());
    }
    let asked = kit::key(payload, "apiKey", NO_KEY).and_then(|key| Ok((ask(command, payload)?, key)));
    let mut begin = op == "extension:run-command";
    if op == "extension:invoke-action" {
        let (verb, data) = ui::route(state, payload).unwrap_or_default();
        match verb.as_str() {
            "open" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
            "settings" => {
                let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
                ui::checked(reply, "Tezbar could not open the settings")?;
                return Ok(sdk::unchanged());
            }
            "result" => {
                let result = jobs().get(&session).map(|job| job.result.clone()).filter(|result| !result.is_empty());
                return ui::copy_text(ctx, &result.ok_or("There is no result to copy")?, "Result copied").await;
            }
            "stop" => {
                if let Some(job) = jobs().get(&session) {
                    job.stop.notify_one();
                }
                // The job draws the screen again once it has stopped.
                return Ok(sdk::unchanged());
            }
            "again" => begin = true,
            _ => {}
        }
    } else if op == "extension:refresh-session" {
        let job = jobs().get(&session).cloned();
        return Ok(match (job, asked) {
            (Some(job), Ok((ask, _))) if state["run"] != json!([job.run, job.version]) => draw(state, &ask, &job),
            _ => sdk::unchanged(),
        });
    } else if !begin {
        return Ok(sdk::unchanged());
    }
    let (ask, key) = match asked {
        Ok(asked) => asked,
        Err(fault) => return Ok(refused(state, &fault)),
    };
    if begin {
        start(ctx, &session, ask.clone(), key)?;
    }
    let job = jobs().get(&session).cloned().ok_or("Nothing is running. Run the command again.")?;
    Ok(draw(state, &ask, &job))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_survive_any_chunk_border() {
        let wire = "event: start\r\ndata: {\"message\": \"Привет 🙂\"}\r\n\r\n: ping\n\nevent: complete\ndata: {\"a\":\ndata: 1}\n\n";
        for size in 1..14 {
            let mut events = Events::default();
            let ready: Vec<_> = wire.as_bytes().chunks(size).flat_map(|chunk| events.push(chunk).unwrap()).collect();
            let expected = [("start", "{\"message\": \"Привет 🙂\"}"), ("complete", "{\"a\":\n1}")];
            assert_eq!(ready.iter().map(|(n, d)| (n.as_str(), d.as_str())).collect::<Vec<_>>(), expected, "{size}");
            assert!(events.rest().is_none());
        }
        let mut events = Events::default();
        assert!(events.push(b"event: done\ndata: {}").unwrap().is_empty());
        assert_eq!(events.rest(), Some(("done".into(), "{}".into())));
    }

    #[test]
    fn the_agent_reports_steps_and_an_answer() {
        let mut job = Job::new(1);
        for (name, data) in [
            ("task:started", json!({"url": "https://example.com"})),
            ("agent:status", json!({"message": "Looking *around*"})),
            ("agent:step", json!({"currentIteration": 2})),
            ("agent:action", json!({"action": "click", "ref": "E1", "value": null})),
            ("agent:extracted", json!({"extractedData": {"n": 1}})),
            ("task:metrics", json!({"message": "noise"})),
        ] {
            assert_eq!(take(&mut job, name, &data, "k"), Ok(false), "{name}");
        }
        assert_eq!(job.lines, ["Started on https://example.com", "Looking *around*", "Step 2", "Action: click on E1", "Found: {\"n\":1}"]);
        assert_eq!(take(&mut job, "task:completed", &json!({"finalAnswer": "42", "success": true}), "k"), Ok(true));
        assert_eq!(job.result, "42");
    }

    #[test]
    fn failures_are_explained_without_the_key() {
        let mut job = Job::new(1);
        let fault = take(&mut job, "error", &json!({"error": {"message": "no credit for ts_key"}}), "ts_key").unwrap_err();
        assert_eq!(fault.message, "Tabstack says: no credit for ***");
        let done = json!({"success": false, "finalAnswer": null, "error": {"message": "Too many errors"}});
        assert_eq!(take(&mut job, "complete", &done, "k").unwrap_err().message, "Tabstack says: Too many errors");
        assert!(take(&mut job, "task:aborted", &json!({}), "k").is_err());
        assert!(take(&mut job, "error", &json!({}), "k").is_err());
        assert_eq!(take(&mut job, "agent:action", &json!([]), "k"), Ok(false));
    }

    #[test]
    fn sources_are_listed_and_cannot_break_out_of_their_link() {
        let data = json!({"report": "Text", "metadata": {"citedPages": [
            {"title": "A ](x) b", "url": "https://example.com/a_(b)", "relevance": "high"},
            {"title": "", "url": "https://example.com/c"}, {"title": "Bad", "url": "javascript:1"},
        ]}});
        let shown = report(&data);
        assert!(shown.contains("1. [A \\](x) b](https://example.com/a_%28b%29) (relevance: high)"), "{shown}");
        assert!(shown.contains("2. [https://example.com/c](https://example.com/c)\n") && !shown.contains("Bad"), "{shown}");
        assert_eq!(report(&json!({"report": "Only text"})), "Only text");
    }

    #[test]
    fn an_analysis_needs_content() {
        let text = analysis(&json!({"title": "T", "summary": "S", "key_points": ["a\nb", 5], "takeaways": []})).unwrap();
        assert_eq!(text, "# T\n\nS\n\n## Key Points\n\n- a b\n");
        assert!(analysis(&json!({"title": "T"})).is_err() && analysis(&json!([])).is_err());
    }

    #[test]
    fn pictures_are_text_but_code_stays() {
        let shown = without_pictures("![x](https://a.b/c)\n```rust\nvec![1];\n```\n<img src=x>");
        assert_eq!(shown, "!\\[x](https://a.b/c)\n```rust\nvec![1];\n```\n&lt;img src=x>");
    }

    #[test]
    fn arguments_are_checked() {
        let with = |command: &str, arguments: Value| ask(command, &json!({"argumentValues": arguments, "preferences": {"researchMode": "balanced"}}));
        assert_eq!(with("extract", json!({"url": "example.com"})).unwrap().body, json!({"url": "https://example.com/"}));
        assert_eq!(with("research", json!({"query": " почему? "})).unwrap().body, json!({"query": "почему?", "mode": "balanced"}));
        assert!(with("extract", json!({"url": "nonsense"})).is_err() && with("research", json!({})).is_err());
        assert!(with("generate", json!({"url": "example.com"})).is_err() && with("automate", json!({"url": "example.com"})).is_err());
    }
}
