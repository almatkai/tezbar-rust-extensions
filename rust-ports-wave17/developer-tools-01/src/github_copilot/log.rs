//! Turns the event stream of a Copilot session into rows a person can read.
//!
//! An entry is `{kind: "call", name, arguments, result}`, or `{kind: "user" | "assistant" | "error"
//! | "info", text}`. Entries in a row that belong together become `{kind: "tools", title, entries}`,
//! and the work of a subagent `{kind: "agent", name, pending, entries}`.
use crate::kit::{array, text};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_port_kit::ui;

/// The longest text of one entry that is kept.
const LONGEST: usize = 10_000;
const SHELLS: [&str; 2] = ["bash", "powershell"];

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    arguments: String,
    result: Option<String>,
}

#[derive(Default)]
struct Choice {
    content: String,
    calls: Vec<Call>,
}

struct Chunk {
    id: String,
    agent: Value,
    choices: Vec<Choice>,
}

enum Item {
    Chunk(usize),
    User(String, Value),
}

/// Text, also when it comes as a list of parts.
fn content(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().map(|part| part.as_str().unwrap_or_else(|| text(part, "text"))).collect(),
        _ => String::new(),
    }
}

fn call(raw: &Value) -> Call {
    let function = &raw["function"];
    Call {
        id: text(raw, "id").to_owned(),
        name: text(function, "name").to_owned(),
        arguments: text(function, "arguments").to_owned(),
        result: function["result"].as_str().map(str::to_owned),
    }
}

impl Chunk {
    /// The service repeats a chunk with the same id when the result of one of its calls is there.
    fn merge(&mut self, choices: &[Value]) {
        for incoming in choices {
            let delta = &incoming["delta"];
            let said = content(&delta["content"]);
            let calls = array(&delta["tool_calls"]);
            for raw in calls {
                let new = call(raw);
                if let Some(known) = self.choices.iter_mut().flat_map(|c| c.calls.iter_mut()).find(|c| c.id == new.id) {
                    if !new.name.is_empty() {
                        known.name = new.name;
                    }
                    if !new.arguments.is_empty() {
                        known.arguments = new.arguments;
                    }
                    if new.result.is_some() {
                        known.result = new.result;
                    } else if known.result.is_none() && !said.is_empty() {
                        known.result = Some(said.clone());
                    }
                } else if let Some(choice) = self.choices.iter_mut().find(|c| !c.calls.is_empty()) {
                    choice.calls.push(new);
                } else {
                    self.choices.push(Choice { content: said.clone(), calls: vec![new] });
                }
            }
            if calls.is_empty() && !said.is_empty() {
                if let Some(choice) = self.choices.iter_mut().find(|c| c.calls.is_empty()) {
                    choice.content = said;
                }
            }
        }
    }
}

/// The events of a stream in the order they came.
fn events(raw: &str) -> impl Iterator<Item = Value> + '_ {
    raw.lines().filter_map(|line| serde_json::from_str(line.strip_prefix("data:")?.trim()).ok())
}

fn entries(raw: &str) -> Vec<(Value, Value)> {
    let mut order = vec![];
    let mut chunks: Vec<Chunk> = vec![];
    let mut known: HashMap<String, usize> = HashMap::new();
    let mut results = vec![];
    for event in events(raw) {
        let agent = event["agentId"].clone();
        if let Some(choices) = event["choices"].as_array() {
            let id = text(&event, "id").to_owned();
            if let Some(chunk) = known.get(&id).and_then(|index| chunks.get_mut(*index)) {
                chunk.merge(choices);
                if agent.is_string() {
                    chunk.agent = agent;
                }
                continue;
            }
            let choices = choices
                .iter()
                .map(|choice| {
                    let delta = &choice["delta"];
                    Choice { content: content(&delta["content"]), calls: array(&delta["tool_calls"]).iter().map(call).collect() }
                })
                .collect();
            known.insert(id.clone(), chunks.len());
            order.push(Item::Chunk(chunks.len()));
            chunks.push(Chunk { id, agent, choices });
        } else if event["role"] == "tool" {
            results.push((text(&event, "tool_call_id").to_owned(), content(&event["content"])));
        } else if event["role"] == "user" {
            order.push(Item::User(content(&event["content"]), agent));
        }
    }
    for (id, result) in results {
        if let Some(call) = chunks.iter_mut().flat_map(|c| c.choices.iter_mut()).flat_map(|c| c.calls.iter_mut()).find(|c| c.id == id) {
            call.result = Some(result);
        }
    }
    let mut found = vec![];
    for item in order {
        match item {
            // The first message holds the instructions of the agent, not what somebody wrote.
            Item::User(said, agent) if said.chars().count() <= 500 => found.push((json!({"kind": "user", "text": said}), agent)),
            Item::User(..) => {}
            Item::Chunk(index) => {
                let chunk = &chunks[index];
                for choice in &chunk.choices {
                    for call in choice.calls.iter().filter(|call| call.name != "task") {
                        let arguments = match serde_json::from_str::<Value>(&call.arguments) {
                            Ok(arguments) => arguments,
                            Err(_) if call.arguments.is_empty() => Value::Null,
                            Err(_) => json!({"raw": call.arguments}),
                        };
                        let result = call.result.as_deref().unwrap_or(&choice.content);
                        found.push((
                            json!({"kind": "call", "id": format!("{}-{}", chunk.id, call.id), "name": call.name, "arguments": arguments, "result": shorten(result)}),
                            chunk.agent.clone(),
                        ));
                    }
                    let said = choice.content.trim();
                    let noise = said.contains("All messages from here to")
                        || said.contains("All messages from here back to")
                        || said.starts_with("diff --git")
                        || said.starts_with("<pr_title>");
                    if choice.calls.is_empty() && !said.is_empty() && !noise {
                        found.push((json!({"kind": "assistant", "text": shorten(said)}), chunk.agent.clone()));
                    }
                }
            }
        }
    }
    found
}

fn shorten(raw: &str) -> String {
    let kept = ui::bounded(raw, LONGEST);
    if kept.len() < raw.len() { format!("{kept}\n\n…(shortened)") } else { kept }
}

/// The name of the subagent that starts (or `None` when one ends) with this setup step.
fn marker(entry: &Value) -> Option<Option<String>> {
    if !is_setup(text(entry, "name")) {
        return None;
    }
    let step = text(&entry["arguments"], "name");
    for kind in ["subagent", "custom agent"] {
        if let Some((_, name)) = step.split_once(&format!("Begin {kind}")) {
            let name = name.trim_start_matches(':').trim();
            return Some(Some(if name.is_empty() { "Subagent".into() } else { name.to_owned() }));
        }
        if step.contains(&format!("End {kind}")) {
            return Some(None);
        }
    }
    None
}

fn is_setup(name: &str) -> bool {
    matches!(name, "run_custom_setup_step" | "run_setup")
}

fn is_shell(name: &str) -> bool {
    SHELLS.iter().any(|shell| name.strip_suffix(shell).is_some_and(|start| start.is_empty() || start.ends_with('_')))
}

/// A finished log.
pub fn read(raw: &str) -> Vec<Value> {
    let mut all: Vec<Value> = vec![];
    let mut agents: HashMap<String, usize> = HashMap::new();
    for (entry, agent) in entries(raw) {
        let marker = marker(&entry);
        let Some(agent) = agent.as_str() else {
            if marker.is_none() {
                all.push(entry);
            }
            continue;
        };
        let index = *agents.entry(agent.to_owned()).or_insert_with(|| {
            all.push(json!({"kind": "agent", "name": "Subagent", "pending": true, "entries": []}));
            all.len() - 1
        });
        match marker {
            Some(Some(name)) => all[index]["name"] = json!(name),
            Some(None) => all[index]["pending"] = json!(false),
            None => {
                if let Some(entries) = all[index]["entries"].as_array_mut() {
                    entries.push(entry);
                }
            }
        }
    }
    all.retain(|entry| entry["kind"] != "agent" || !array(&entry["entries"]).is_empty());
    for entry in all.iter_mut().filter(|entry| entry["kind"] == "agent") {
        let own = array(&entry["entries"]).to_vec();
        entry["entries"] = json!(together(own));
    }
    together(all)
}

/// Calls of the same tool in a row become one entry. Commands always stay on their own.
fn together(entries: Vec<Value>) -> Vec<Value> {
    let group = |entry: &Value| {
        let name = text(entry, "name");
        let own = entry["kind"] != "call" || name.is_empty() || is_shell(name);
        (!own).then(|| if is_setup(name) { "run_setup".to_owned() } else { name.to_owned() })
    };
    let mut runs: Vec<(Option<String>, Vec<Value>)> = vec![];
    for entry in entries {
        let name = group(&entry);
        match runs.last_mut().filter(|(last, _)| name.is_some() && *last == name) {
            Some((_, run)) => run.push(entry),
            None => runs.push((name, vec![entry])),
        }
    }
    runs.into_iter()
        .flat_map(|(name, run)| {
            let many = name.filter(|_| run.len() > 1);
            match many {
                Some(name) => vec![json!({"kind": "tools", "title": group_title(&name, run.len()), "entries": run})],
                None => run,
            }
        })
        .collect()
}

fn group_title(name: &str, n: usize) -> String {
    match name {
        "apply_patch" => format!("Apply {n} patches"),
        "str_replace_editor" | "str_replace" | "edit" => format!("Edit {n} files"),
        "create" => format!("Create {n} files"),
        "view" => format!("View {n} files"),
        "insert" => format!("Insert at {n} locations"),
        "undo_edit" => format!("Undo {n} edits"),
        "grep" | "rg" => format!("Search {n} times"),
        "glob" => "Find files".into(),
        "web_search" => format!("Web search {n} times"),
        "web_fetch" => format!("Fetch {n} URLs"),
        "commit_changes" => format!("Commit {n} changes"),
        "code_review" => format!("Review {n} changes"),
        "parallel_validation" => "Check changes with Copilot code review and CodeQL".into(),
        "run_setup" => "Setting up environment".into(),
        "think" => format!("Thought {n} times"),
        "skill" => format!("Activate {n} skills"),
        "report_progress" => format!("{n} progress updates"),
        "store_memory" => "Store memory".into(),
        _ => format!("{name} ({n} calls)"),
    }
}

fn cut(raw: &str, most: usize) -> String {
    let line = ui::clean_line(raw, 1000);
    if line.chars().count() > most { format!("{}...", line.chars().take(most).collect::<String>()) } else { line }
}

pub fn title(entry: &Value) -> String {
    match text(entry, "kind") {
        "agent" => format!("Subagent: {}", text(entry, "name")),
        "tools" => text(entry, "title").to_owned(),
        "call" => call_title(text(entry, "name"), &entry["arguments"]),
        "error" => format!("Error: {}", cut(text(entry, "text"), 60)),
        _ => cut(text(entry, "text"), 80),
    }
}

/// `label` with the part of an argument that says what it is about.
fn about(label: &str, arguments: &Value, name: &str) -> String {
    let value = cut(text(arguments, name).lines().next().unwrap_or_default(), 70);
    if value.is_empty() { label.to_owned() } else { format!("{label}: {value}") }
}

fn call_title(name: &str, arguments: &Value) -> String {
    if let Some(shell) = is_shell(name).then(|| if name.ends_with("powershell") { "PowerShell" } else { "Bash" }) {
        let session = [text(arguments, "shellId"), text(arguments, "sessionId")].into_iter().find(|id| !id.is_empty()).unwrap_or_default();
        let sentence = match name.rsplit_once('_').map_or("", |(start, _)| start) {
            "" => {
                let described = cut(text(arguments, "description"), 80);
                return if described.is_empty() { format!("Run {shell} command") } else { described };
            }
            "write" => format!("Send input to {shell} session {session}"),
            "read" => format!("Read logs from {shell} session {session}"),
            "stop" => format!("Stop {shell} session {session}"),
            "list" => format!("List {shell} sessions"),
            "read_async" => format!("View logs from long-running {shell} session {session}"),
            "stop_async" => format!("Stop long-running {shell} session {session}"),
            _ => format!("Start or send input to long-running {shell} session {session}"),
        };
        return sentence.trim_end().to_owned();
    }
    let path = text(arguments, "path");
    let on_file = |verb: &str| if path.is_empty() { verb.to_owned() } else { format!("{verb} {}", file(path)) };
    match name {
        "grep" | "rg" => about("Search", arguments, "pattern"),
        "glob" => about("Find files", arguments, "pattern"),
        "web_search" | "github-mcp-server-web_search" | "github-mcp-server-bing_search" => about("Web Search", arguments, "query"),
        "search_code_subagent" => about("Search code", arguments, "query"),
        "web_fetch" => about("Web Fetch", arguments, "url"),
        "view" if path.is_empty() => "View repository".into(),
        // A name without a dot is most likely a folder.
        "view" => on_file(if path.rsplit('/').next().is_some_and(|last| last.contains('.')) { "View" } else { "List" }),
        "str_replace_editor" | "str_replace" | "edit" | "apply_patch" => on_file("Edit"),
        "create" => on_file("Create"),
        "think" => "Thought".into(),
        "skill" if text(arguments, "skill").is_empty() => "Activate skill".into(),
        "skill" => format!("Activate {} skill", cut(text(arguments, "skill"), 60)),
        "report_progress" if arguments["prDescription"].is_null() && !text(arguments, "nextTask").is_empty() => about("Start next task", arguments, "nextTask"),
        "report_progress" => about("Progress update", arguments, "commitMessage"),
        "commit_changes" => about("Commit changes", arguments, "commitMessage"),
        "create_pull_request" => about(if arguments["draft"] == true { "Create draft pull request" } else { "Create pull request" }, arguments, "title"),
        "run_custom_setup_step" if text(arguments, "name").is_empty() => "Run custom setup step".into(),
        "run_custom_setup_step" => format!("Run \"{}\" custom setup step", cut(text(arguments, "name"), 60)),
        "run_setup" if text(arguments, "name").is_empty() => "Setup".into(),
        "run_setup" => cut(text(arguments, "name"), 70),
        "gh-advisory-database" => "Check new dependencies against the GitHub Advisory Database".into(),
        "codeql_checker" => "Run CodeQL security scan on changed files".into(),
        "code_review" => "Review changes with Copilot code review".into(),
        "parallel_validation" => "Check changes with Copilot code review and CodeQL".into(),
        "store_memory" | "reply_to_comment" | "propose_work" => sentence(name),
        _ => {
            for (server, place) in [("github-mcp-server-", "GitHub"), ("Playwright-browser_", "Playwright web browser")] {
                if let Some(tool) = name.strip_prefix(server) {
                    return format!("{place}: {}", sentence(tool));
                }
            }
            if !path.is_empty() {
                on_file(&sentence(name))
            } else if !text(arguments, "name").is_empty() {
                cut(text(arguments, "name"), 70)
            } else if name.is_empty() {
                "Tool call".into()
            } else {
                about(name, arguments, "query")
            }
        }
    }
}

/// `get_pull_request` as `Get pull request`
fn sentence(name: &str) -> String {
    let words = name.replace('_', " ");
    let mut letters = words.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

/// A path below the repository, without the folder of the machine it was checked out on.
fn file(path: &str) -> String {
    let path = path.replace('\\', "/");
    let parts: Vec<&str> = path.split('/').collect();
    let below = match parts.as_slice() {
        // D:/a/repo/repo/src/main.rs
        [drive, "a", _, _, rest @ ..] if drive.ends_with(':') => rest,
        ["", "home", "runner", "work", _, _, rest @ ..] => rest,
        _ => &[],
    };
    let short = if !below.is_empty() && below != [""] {
        below.join("/")
    } else if parts.len() > 4 {
        format!("…/{}", parts[parts.len() - 3..].join("/"))
    } else {
        path.clone()
    };
    cut(&short, 120)
}

/// A block of code that text inside cannot end.
fn block(language: &str, text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{text}\n{fence}\n")
}

pub fn detail(entry: &Value) -> String {
    let said = text(entry, "text");
    match text(entry, "kind") {
        "call" => {
            let mut page = format!("# {}\n\n", ui::escape_markdown(&title(entry)));
            let arguments = &entry["arguments"];
            if arguments.as_object().is_some_and(|given| !given.is_empty()) {
                let shown = serde_json::to_string_pretty(arguments).unwrap_or_default();
                page.push_str(&format!("## Input\n\n{}\n", block("json", &shorten(&shown))));
            }
            if !text(entry, "result").trim().is_empty() {
                page.push_str(&format!("## Output\n\n{}", block("", text(entry, "result"))));
            }
            page
        }
        "user" => format!("# User Message\n\n{}", crate::kit::markup(said)),
        "assistant" => format!("# Assistant\n\n{}", crate::kit::markup(said)),
        "error" => format!("# Error\n\n{}", crate::kit::prose(said)),
        _ => format!("# Info\n\n{}", crate::kit::prose(said)),
    }
}

/// What "Copy Content" copies.
pub fn plain(entry: &Value) -> String {
    match text(entry, "kind") {
        "call" if !text(entry, "result").is_empty() => text(entry, "result").to_owned(),
        "call" => serde_json::to_string_pretty(&entry["arguments"]).unwrap_or_default(),
        _ => text(entry, "text").to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(events: &[Value]) -> String {
        events.iter().map(|event| format!("data: {event}\n\n")).chain(["data: [DONE]\n\n".into()]).collect()
    }

    fn tool(chunk: &str, id: &str, name: &str, arguments: Value) -> Value {
        json!({"id": chunk, "object": "chat.completion.chunk", "choices": [{"delta": {"tool_calls": [{"id": id, "function": {"name": name, "arguments": arguments.to_string()}}]}}]})
    }

    #[test]
    fn results_find_their_calls() {
        let mut again = tool("c1", "t1", "bash", json!({"command": "ls"}));
        again["choices"][0]["delta"]["content"] = json!("файл 😀");
        let log = read(&stream(&[
            json!({"role": "user", "content": "x".repeat(501)}),
            json!({"role": "user", "content": "Почини 😀"}),
            tool("c1", "t1", "bash", json!({"command": "ls"})),
            again,
            tool("c2", "t2", "view", json!({"path": "/home/runner/work/app/app/src/main.rs"})),
            json!({"role": "tool", "tool_call_id": "t2", "content": "fn main() {}"}),
            json!({"id": "c3", "choices": [{"delta": {"content": "diff --git a b"}}, {"delta": {"content": "Готово"}}]}),
            json!(["odd"]),
        ]));
        let titles: Vec<String> = log.iter().map(title).collect();
        assert_eq!(titles, ["Почини 😀", "Run Bash command", "View src/main.rs", "Готово"]);
        assert_eq!(log[1]["result"], "файл 😀");
        assert_eq!(log[2]["result"], "fn main() {}");
        assert!(detail(&log[2]).contains("## Output\n\n```\nfn main() {}\n```"));
    }

    #[test]
    fn calls_in_a_row_and_subagents_are_grouped() {
        let by = |mut event: Value, agent: &str| {
            event["agentId"] = json!(agent);
            event
        };
        let log = read(&stream(&[
            tool("s1", "a", "run_setup", json!({"name": "Clone"})),
            tool("s2", "b", "run_custom_setup_step", json!({"name": "Install"})),
            tool("e1", "c", "edit", json!({"path": "a.rs"})),
            tool("e2", "d", "edit", json!({"path": "b.rs"})),
            tool("b1", "e", "bash", json!({"description": "Build"})),
            tool("b2", "f", "bash", json!({"description": "Test"})),
            by(tool("m1", "g", "run_setup", json!({"name": "▶️ Begin subagent: explore"})), "one"),
            by(tool("m2", "h", "grep", json!({"pattern": "fn"})), "one"),
            by(tool("m3", "i", "grep", json!({"pattern": "struct"})), "one"),
            by(tool("m4", "j", "run_setup", json!({"name": "⏹️ End subagent: explore"})), "one"),
            by(tool("m5", "k", "task", json!({})), "two"),
        ]));
        let titles: Vec<String> = log.iter().map(title).collect();
        assert_eq!(titles, ["Setting up environment", "Edit 2 files", "Build", "Test", "Subagent: explore"]);
        assert_eq!(log[4]["pending"], false);
        assert_eq!(array(&log[4]["entries"]).iter().map(title).collect::<Vec<_>>(), ["Search 2 times"]);
        assert_eq!(title(&log[1]["entries"][1]), "Edit b.rs");
    }

    #[test]
    fn tools_have_readable_names() {
        let named = |name: &str, arguments: Value| call_title(name, &arguments);
        assert_eq!(named("read_async_bash", json!({"sessionId": "s1"})), "View logs from long-running Bash session s1");
        assert_eq!(named("write_powershell", json!({})), "Send input to PowerShell session");
        assert_eq!(named("view", json!({"path": r"D:\a\app\app\src\lib"})), "List src/lib");
        assert_eq!(named("view", json!({"path": "/a/b/c/d/e.ts"})), "View …/c/d/e.ts");
        assert_eq!(named("github-mcp-server-get_job_logs", json!({})), "GitHub: Get job logs");
        assert_eq!(named("report_progress", json!({"prDescription": "", "commitMessage": "Готово\nmore"})), "Progress update: Готово");
        assert_eq!(named("report_progress", json!({"nextTask": "Tests"})), "Start next task: Tests");
        assert_eq!(named("own_tool", json!([1])), "own_tool");
        assert_eq!(named("", Value::Null), "Tool call");
    }

    #[test]
    fn code_cannot_leave_its_block() {
        assert_eq!(block("", "a\n````\nb"), "`````\na\n````\nb\n`````\n");
        assert_eq!(block("json", "{}"), "```json\n{}\n```\n");
    }
}
