//! Shell: runs what the user typed and shows the output, or hands it to a terminal window.
mod decode;
mod process;
mod terminal;

use crate::lease::Lease;
use process::Tree;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::Read,
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, PoisonError,
    },
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::sync::Notify;

/// The end of the output that is kept, in bytes.
const KEPT: usize = 256 * 1024;
/// The end of the output that is drawn. Copying gives everything that is kept.
const SHOWN: usize = 40_000;
const LONGEST_RUN: Duration = Duration::from_secs(60 * 60);
const LONGEST_COMMAND: usize = 8_000;
const RECENT: usize = 10;
const ROWS: usize = 50;

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    dropped: usize,
    wide: Option<bool>,
}

impl Output {
    fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend_from_slice(chunk);
        if self.wide.is_none() && self.bytes.len() >= 64 {
            self.wide = Some(decode::is_wide(&self.bytes));
        }
        if self.bytes.len() > 2 * KEPT {
            let step = if self.wide == Some(true) { 2 } else { 1 };
            let mut cut = (self.bytes.len() - KEPT) / 2 * 2;
            // Start at a line, so that no character is cut.
            let line = self.bytes[cut..].chunks_exact(step).take(8192).position(|c| c[0] == b'\n');
            cut += line.map_or(0, |at| (at + 1) * step);
            self.bytes.drain(..cut);
            self.dropped += cut;
        }
    }

    fn text(&self, complete: bool) -> String {
        let wide = self.wide.unwrap_or_else(|| decode::is_wide(&self.bytes));
        decode::plain(&decode::decode(&self.bytes, wide, complete))
    }
}

#[derive(Clone)]
enum Status {
    Running,
    Finished(Option<i32>),
    Stopped,
    TimedOut,
    Failed(String),
}

struct Run {
    command: String,
    started: Instant,
    output: Mutex<Output>,
    status: Mutex<(Status, Duration)>,
    tree: Mutex<Option<Arc<Tree>>>,
    stop: Notify,
    ended: Notify,
}

impl Run {
    fn new(command: &str) -> Arc<Self> {
        Arc::new(Self {
            command: command.into(),
            started: Instant::now(),
            output: Mutex::default(),
            status: Mutex::new((Status::Running, Duration::ZERO)),
            tree: Mutex::default(),
            stop: Notify::new(),
            ended: Notify::new(),
        })
    }

    fn status(&self) -> (Status, Duration) {
        lock(&self.status).clone()
    }

    fn running(&self) -> bool {
        matches!(self.status().0, Status::Running)
    }

    /// Programs that the finished command left running, for example with `start`.
    fn left_behind(&self) -> bool {
        !self.running() && lock(&self.tree).as_ref().is_some_and(|tree| tree.active())
    }

    fn kill(&self) {
        if let Some(tree) = lock(&self.tree).as_ref() {
            tree.kill();
        }
    }

    fn end(&self, status: Status) {
        *lock(&self.status) = (status, self.started.elapsed());
        self.ended.notify_waiters();
    }
}

/// Ends the whole tree if the screen closes, and with it this future, while the command runs.
struct EndWithScreen(Option<Arc<Run>>);

impl Drop for EndWithScreen {
    fn drop(&mut self) {
        if let Some(run) = self.0.take() {
            run.kill();
            run.end(Status::Stopped);
        }
    }
}

static RUNS: Mutex<Option<HashMap<u64, Arc<Run>>>> = Mutex::new(None);
static LEFT_BEHIND: Mutex<Vec<Arc<Tree>>> = Mutex::new(Vec::new());
static KEEP: Lease = Lease::new("started-programs");

fn left_behind() -> bool {
    let mut trees = lock(&LEFT_BEHIND);
    trees.retain(|tree| tree.active());
    !trees.is_empty()
}

async fn drive(ctx: ExtensionContext, run: Arc<Run>) {
    let mut guard = EndWithScreen(Some(run.clone()));
    let command = run.command.clone();
    let started = tokio::task::spawn_blocking(move || process::start(&command)).await;
    let started = match started {
        Ok(Ok(started)) => started,
        other => {
            guard.0 = None;
            let reason = other.ok().and_then(Result::err).unwrap_or_else(|| "The shell could not start".into());
            run.end(Status::Failed(reason));
            let _ = ctx.invalidate();
            return;
        }
    };
    let process::Started { mut child, mut output, tree } = started;
    let tree = Arc::new(tree);
    *lock(&run.tree) = Some(tree.clone());

    // Plain threads: a program that keeps the pipe open must not hold up this process's exit.
    let reader = run.clone();
    let (read, all_read) = tokio::sync::oneshot::channel::<()>();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 16 * 1024];
        while let Ok(size @ 1..) = output.read(&mut chunk) {
            lock(&reader.output).push(&chunk[..size]);
        }
        let _ = read.send(());
    });
    let (exit, mut exited) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = exit.send(child.wait().ok().and_then(|status| status.code()));
    });

    let status = tokio::select! {
        code = &mut exited => Status::Finished(code.ok().flatten()),
        _ = run.stop.notified() => Status::Stopped,
        _ = tokio::time::sleep(LONGEST_RUN) => Status::TimedOut,
    };
    if !matches!(status, Status::Finished(_)) {
        tree.kill();
        let _ = tokio::time::timeout(Duration::from_secs(3), exited).await;
    }
    // Without programs left behind, reading ends at once.
    let _ = tokio::time::timeout(Duration::from_millis(500), all_read).await;
    // The hidden console host closes a moment after the shell.
    for _ in 0..6 {
        if tree.active() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    guard.0 = None;
    if matches!(status, Status::Finished(_)) && tree.active() {
        tree.let_go();
        lock(&LEFT_BEHIND).push(tree);
        let _ = KEEP.during(async { Ok(()) }, left_behind).await;
    }
    run.end(status);
    let _ = ctx.invalidate();
}

fn current(state: &Value) -> Option<Arc<Run>> {
    let id = state["run"].as_u64()?;
    lock(&RUNS).as_ref()?.get(&id).cloned()
}

fn forget(state: &mut Value) {
    if let Some(run) = state["run"].as_u64().and_then(|id| lock(&RUNS).as_mut()?.remove(&id)) {
        if run.running() {
            run.stop.notify_one();
        }
    }
    state["run"] = Value::Null;
}

async fn remember(ctx: &ExtensionContext, command: &str) -> Result<(), String> {
    let command = command.to_owned();
    sdk::update_store(ctx, "recent", move |store| {
        let mut list = strings(&store["commands"]);
        list.retain(|known| *known != command);
        list.insert(0, command);
        list.truncate(RECENT);
        store["commands"] = json!(list);
        Ok(())
    })
    .await
    .map(|_| ())
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

fn accepted(command: &str) -> Result<(), String> {
    if command.trim().is_empty() {
        return Err("Type a command first".into());
    }
    if command.len() > LONGEST_COMMAND || command.contains(['\0', '\n', '\r']) {
        return Err(format!("A command must be one line of at most {LONGEST_COMMAND} characters"));
    }
    Ok(())
}

/// Runs a command in the view. Reached only from an action, or from a typed argument.
async fn execute(ctx: &ExtensionContext, state: &mut Value, command: &str) -> CoreResult {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    accepted(command)?;
    forget(state);
    remember(ctx, command).await?;
    let run = Run::new(command);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    lock(&RUNS).get_or_insert_default().insert(id, run.clone());
    state["run"] = json!(id);
    ctx.spawn(drive(ctx.clone(), run.clone()))?;
    // Most commands are quick: show their result at once.
    settle(&run, Duration::from_millis(300)).await;
    Ok(run_view(state, &run))
}

async fn settle(run: &Run, limit: Duration) {
    let ended = run.ended.notified();
    if run.running() {
        let _ = tokio::time::timeout(limit, ended).await;
    }
}

/// A code block that the output cannot close.
fn fenced(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}text\n{text}\n{fence}")
}

fn tail(text: &str, limit: usize) -> (&str, bool) {
    if text.len() <= limit {
        return (text, false);
    }
    let start = (text.len() - limit..text.len()).find(|at| text.is_char_boundary(*at)).unwrap_or(text.len());
    let start = text[start..].find('\n').filter(|at| *at < 4096).map_or(start, |at| start + at + 1);
    (&text[start..], true)
}

fn seconds(time: Duration) -> String {
    match time.as_secs() {
        0..60 => format!("{:.1} s", time.as_secs_f32()),
        whole => format!("{} min {} s", whole / 60, whole % 60),
    }
}

fn run_view(state: &mut Value, run: &Run) -> Value {
    let (status, took) = run.status();
    let running = matches!(status, Status::Running);
    let left_behind = run.left_behind();
    let line = match &status {
        Status::Running => format!("Running for {} s", run.started.elapsed().as_secs()),
        Status::Finished(Some(0)) => format!("Finished in {}", seconds(took)),
        Status::Finished(Some(code)) => format!("**Failed with exit code {code}** after {}", seconds(took)),
        Status::Finished(None) => format!("**Ended without an exit code** after {}", seconds(took)),
        Status::Stopped => format!("**Stopped** after {}", seconds(took)),
        Status::TimedOut => "**Stopped** because it ran longer than one hour".into(),
        Status::Failed(reason) => format!("**Not started.** {}", ui::escape_markdown(reason)),
    };
    let (text, dropped) = {
        let output = lock(&run.output);
        (output.text(!running), output.dropped)
    };
    let (shown, cut) = tail(text.trim_end(), SHOWN);
    let mut markdown = format!("{}\n\n{line}\n", fenced(&run.command));
    if cut || dropped > 0 {
        markdown.push_str("\nOnly the end of the output is shown.\n");
    }
    if !shown.is_empty() {
        markdown.push_str(&format!("\n{}\n", fenced(shown)));
    } else if !running {
        markdown.push_str("\nThe command printed nothing.\n");
    }
    if left_behind {
        markdown.push_str("\nPrograms that this command started are still running.\n");
    }

    let mut view = ui::View::default();
    let mut actions = vec![];
    if running {
        actions.push(view.action("Stop Command", "stop", Value::Null));
    }
    if !shown.is_empty() {
        actions.push(view.action("Copy Output", "copy-output", Value::Null));
    }
    if !running {
        actions.push(view.action("Run Again", "execute", run.command.as_str()));
    }
    if left_behind {
        actions.push(view.action("Stop Remaining Programs", "stop-rest", Value::Null));
    }
    actions.push(view.action("Copy Command", "copy", run.command.as_str()));
    let mut root = ui::node(
        "Detail",
        json!({"markdown": markdown, "isLoading": running, "actionIds": actions}),
        vec![],
    );
    if state["argument"] != true {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let mut reply = view.finish(state, "Execute Shell Command", root);
    reply["refreshMs"] = if running { json!(500) } else { Value::Null };
    reply
}

/// Reads the end of a history file. PSReadLine ends a continued line with a backtick.
fn read_history(path: &Path) -> Vec<String> {
    use std::io::{Seek, SeekFrom};
    const LIMIT: u64 = 512 * 1024;
    let read = || -> std::io::Result<Vec<u8>> {
        let mut file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        file.seek(SeekFrom::Start(size.saturating_sub(LIMIT)))?;
        let mut bytes = vec![];
        file.take(LIMIT).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let mut bytes = read().unwrap_or_default();
    if path.file_name().is_some_and(|name| name == ".zsh_history") {
        bytes = plain_zsh(&bytes);
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let mut continued = false;
    let mut found = vec![];
    for line in text.lines() {
        let part_of_longer = continued;
        continued = line.ends_with('`') || line.ends_with('\\');
        // zsh stores ": 1700000000:0;command".
        let command = match line.strip_prefix(": ") {
            Some(rest) => rest.split_once(';').map_or(line, |(_, command)| command),
            None => line,
        };
        if !part_of_longer && !continued && !command.trim().is_empty() && command.len() <= LONGEST_COMMAND {
            found.push(command.to_owned());
        }
    }
    found.reverse();
    found
}

/// zsh writes some bytes, among them many of Cyrillic and emoji, as a mark and a changed byte.
fn plain_zsh(bytes: &[u8]) -> Vec<u8> {
    const MARK: u8 = 0x83;
    let mut plain = Vec::with_capacity(bytes.len());
    let mut rest = bytes.iter();
    while let Some(&byte) = rest.next() {
        match rest.as_slice().first() {
            Some(changed) if byte == MARK => {
                plain.push(changed ^ 0x20);
                rest.next();
            }
            _ => plain.push(byte),
        }
    }
    plain
}

fn shell_history() -> Vec<String> {
    let home = process::home();
    let files = if cfg!(windows) {
        let roaming = std::env::var_os("APPDATA").map_or_else(|| home.join(r"AppData\Roaming"), Into::into);
        vec![
            roaming.join(r"Microsoft\Windows\PowerShell\PSReadLine\ConsoleHost_history.txt"),
            home.join(".bash_history"),
        ]
    } else {
        vec![home.join(".zsh_history"), home.join(".bash_history")]
    };
    let mut seen = std::collections::HashSet::new();
    files.iter().flat_map(|file| read_history(file)).filter(|command| seen.insert(command.clone())).collect()
}

async fn list(ctx: &ExtensionContext, state: &mut Value, notice: Option<&str>) -> Value {
    let query = ui::text(state, "query").to_owned();
    let recent = sdk::read_store(ctx, "recent").await.map(|store| strings(&store["commands"])).unwrap_or_default();
    let history = tokio::task::spawn_blocking(shell_history).await.unwrap_or_default();
    let needle = query.trim().to_lowercase();
    let matching = |commands: Vec<String>| -> Vec<String> {
        commands.into_iter().filter(|c| c.to_lowercase().contains(&needle)).take(ROWS).collect()
    };
    let mut view = ui::View::default();
    let mut sections = vec![];
    let typed = if query.trim().is_empty() { vec![] } else { vec![query.clone()] };
    for (key, title, commands) in [
        ("new", "New Command", typed),
        ("recent", "Recently Used", matching(recent)),
        ("history", "Shell History", matching(history)),
    ] {
        let rows: Vec<Value> = commands
            .iter()
            .enumerate()
            .map(|(index, command)| {
                let mut actions = vec![
                    view.action("Execute", "execute", command.as_str()),
                    view.action("Edit Command", "edit", command.as_str()),
                ];
                for (terminal, name) in terminal::all() {
                    actions.push(view.action(
                        &format!("Execute in {name}"),
                        "terminal",
                        json!([terminal, command]),
                    ));
                }
                actions.push(view.action("Copy Command", "copy", command.as_str()));
                ui::list_item(&format!("{key}-{index}"), &ui::clean_line(command, 300), "", None, actions)
            })
            .collect();
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    if sections.is_empty() {
        sections.push(ui::empty("List.EmptyView", "Type a Command", "It runs only when you press Enter.", &[]));
    }
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "Enter a shell command",
            "__hasServerSearch": true,
            "filtering": false,
        }),
        sections,
    );
    let mut reply = view.finish(state, "Execute Shell Command", root);
    reply["refreshMs"] = Value::Null;
    if let Some(notice) = notice {
        reply["effects"] = json!([{"kind": "hud", "title": notice}]);
    }
    reply
}

fn editor(state: &mut Value, command: &str) -> Value {
    let mut view = ui::View::default();
    let actions = [view.submit("Execute", "execute-form", Value::Null)];
    let back = view.callback("back", Value::Null);
    let field = json!({"id": "command", "title": "Command", "defaultValue": command, "required": true});
    let root = ui::node(
        "Form",
        json!({"navigationTitle": "Edit Command", "actionIds": actions, "backActionId": back}),
        vec![ui::node("Form.TextField", field, vec![])],
    );
    let mut reply = view.finish(state, "Edit Command", root);
    reply["refreshMs"] = Value::Null;
    reply
}

async fn open_terminal(ctx: &ExtensionContext, key: &str, command: &str) -> Result<String, String> {
    accepted(command)?;
    remember(ctx, command).await?;
    // Out of the way first, so that the new window gets the keyboard.
    ctx.host("host.window.visibility", json!({"visible": false})).await?;
    let (key, command) = (key.to_owned(), command.to_owned());
    let name = tokio::task::spawn_blocking(move || terminal::open(&key, &command))
        .await
        .map_err(|_| "Could not open the terminal")??;
    Ok(format!("Command opened in {name}"))
}

fn terminal_view(state: &mut Value, command: &str, message: &str) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.action("Copy Command", "copy", command),
        view.action("Run Here Instead", "execute", command),
    ];
    let markdown = format!("{}\n\n{}\n", fenced(command), ui::escape_markdown(message));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    let mut reply = view.finish(state, "Execute Shell Command", root);
    reply["refreshMs"] = Value::Null;
    reply
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> Value {
    match current(state) {
        Some(run) => run_view(state, &run),
        None => list(ctx, state, None).await,
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {
            let argument = ui::text(&payload["argumentValues"], "command");
            if argument.trim().is_empty() {
                return Ok(list(ctx, state, None).await);
            }
            state["argument"] = json!(true);
            if payload["preferences"]["arguments_terminal"] != true {
                return execute(ctx, state, argument).await;
            }
            let terminal = ui::text(&payload["preferences"], "arguments_terminal_type");
            let message = open_terminal(ctx, terminal, argument).await?;
            Ok(terminal_view(state, argument, &message))
        }
        "extension:search-text-changed" => {
            if current(state).is_some() {
                return Ok(sdk::unchanged());
            }
            state["query"] = json!(ui::text(payload, "searchText"));
            Ok(list(ctx, state, None).await)
        }
        "extension:refresh-session" => Ok(match current(state) {
            Some(run) => crate::refreshed(state, |state| run_view(state, &run)),
            None => sdk::unchanged(),
        }),
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else {
                return Ok(show(ctx, state).await);
            };
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "execute" => execute(ctx, state, text).await,
                "execute-form" => {
                    let command = ui::text(&payload["formValues"], "command").to_owned();
                    execute(ctx, state, &command).await
                }
                "edit" => Ok(editor(state, text)),
                "terminal" => {
                    let message = open_terminal(ctx, ui_index(&data, 0), ui_index(&data, 1)).await?;
                    Ok(list(ctx, state, Some(&message)).await)
                }
                "copy" => {
                    remember(ctx, text).await?;
                    ui::copy_text(ctx, text, "Copied the command").await
                }
                "copy-output" => {
                    let text = current(state).map(|run| {
                        let complete = !run.running();
                        let text = lock(&run.output).text(complete);
                        text
                    });
                    ui::copy_text(ctx, text.unwrap_or_default().trim_end(), "Copied the output").await
                }
                "stop" => {
                    if let Some(run) = current(state) {
                        run.stop.notify_one();
                        settle(&run, Duration::from_secs(4)).await;
                    }
                    Ok(show(ctx, state).await)
                }
                "stop-rest" => {
                    if let Some(run) = current(state) {
                        run.kill();
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    Ok(show(ctx, state).await)
                }
                _ => {
                    forget(state);
                    Ok(list(ctx, state, None).await)
                }
            }
        }
        "extension:dispose-session" => {
            forget(state);
            Ok(sdk::unchanged())
        }
        _ => Ok(sdk::unchanged()),
    }
}

fn ui_index(data: &Value, index: usize) -> &str {
    data[index].as_str().unwrap_or_default()
}

/// Called when the process is about to end.
pub fn stop_everything() {
    for run in lock(&RUNS).iter().flat_map(HashMap::values) {
        run.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_output_keeps_its_end_and_whole_characters() {
        let mut output = Output::default();
        for number in 0..60_000 {
            output.push(format!("строка {number}\n").as_bytes());
        }
        assert!(output.bytes.len() <= 2 * KEPT && output.dropped > 0);
        let text = output.text(true);
        assert!(text.starts_with("строка ") && text.ends_with("строка 59999\n"));

        let mut wide = Output::default();
        for number in 0..60_000 {
            wide.push(&format!("wide {number}\n").encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        }
        let text = wide.text(true);
        assert!(text.starts_with("wide ") && text.ends_with("wide 59999\n"), "{:.40}", text);
    }

    #[test]
    fn output_cannot_leave_its_code_block() {
        assert_eq!(fenced("a ``` b"), "````text\na ``` b\n````");
        assert_eq!(fenced(""), "```text\n\n```");
        let long = "🙂".repeat(20_000);
        let (end, cut) = tail(&long, SHOWN);
        assert!(cut && end.len() <= SHOWN && end.chars().all(|c| c == '🙂'));
    }

    #[test]
    fn history_is_newest_first_without_partial_commands() {
        let folder = tempfile::tempdir().expect("folder");
        let file = folder.path().join("history.txt");
        std::fs::write(&file, "git status\nGet-Item `\n  -Path x\n\n: 1700000000:0;ls -la\nпривет\n").expect("write");
        assert_eq!(read_history(&file), ["привет", "ls -la", "git status"]);
        assert!(read_history(&folder.path().join("missing")).is_empty());

        // The bytes that zsh 5.9 writes for "echo Нужно".
        let file = folder.path().join(".zsh_history");
        std::fs::write(&file, b": 1700000000:0;echo \xd0\x83\xbd\xd1\x83\xa3\xd0\xb6\xd0\xbd\xd0\xbe\n").expect("write");
        assert_eq!(read_history(&file), ["echo Нужно"]);
    }

    #[test]
    fn unusable_commands_are_refused() {
        assert!(accepted("  ").is_err());
        assert!(accepted("a\nb").is_err());
        assert!(accepted(&"x".repeat(LONGEST_COMMAND + 1)).is_err());
        assert!(accepted("echo привет").is_ok());
    }
}
