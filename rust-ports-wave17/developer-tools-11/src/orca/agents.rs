//! The agents and terminals that are open in Orca, with those that wait for somebody on top.
use super::cli::{branch, call, folder};
use crate::kit::{self, array, line, note, tag, text, Fault, Page, Row, View};
use crate::places;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};

pub const STATUSES: [(&str, &str); 3] = [("waiting", "Waiting for Input"), ("stopped", "Waiting & Finished"), ("all", "All Agents")];
/// How long a title may be.
const TITLE: usize = 60;
/// How long the summary of all agents may be.
const SUMMARY: usize = 55;

/// Every agent that Orca can start.
pub const AGENTS: [(&str, &str); 18] = [
    ("claude", "Claude"),
    ("codex", "Codex"),
    ("gemini", "Gemini"),
    ("antigravity", "Antigravity"),
    ("amp", "Amp"),
    ("opencode", "Opencode"),
    ("cursor", "Cursor"),
    ("copilot", "Copilot"),
    ("droid", "Droid"),
    ("grok", "Grok"),
    ("kimi", "Kimi"),
    ("devin", "Devin"),
    ("hermes", "Hermes"),
    ("pi", "Pi"),
    ("omp", "OMP"),
    ("prime-agent", "Prime Agent"),
    ("mimo-code", "Mimo Code"),
    ("command-code", "Command Code"),
];

/// The name of an agent. Orca may know some that this list does not.
pub fn agent_name(id: &str) -> &str {
    AGENTS.iter().find(|(known, _)| *known == id).map_or(if id.is_empty() { "Shell" } else { id }, |(_, name)| name)
}

fn agent_color(id: &str) -> &'static str {
    match id {
        "claude" | "mimo-code" => kit::ORANGE,
        "codex" | "antigravity" | "devin" | "command-code" => kit::BLUE,
        "gemini" | "cursor" | "kimi" | "pi" => kit::PURPLE,
        "amp" | "hermes" => kit::YELLOW,
        "opencode" | "droid" | "omp" => kit::GREEN,
        "grok" | "prime-agent" => kit::RED,
        _ => kit::GRAY,
    }
}

/// The first of these fields that holds a text.
fn first<'a>(value: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter().map(|key| text(value, key)).find(|text| !text.is_empty()).unwrap_or_default()
}

/// What an agent is doing, for its row.
fn work(agent: &Value) -> Value {
    json!({
        "state": agent["state"], "tool": agent["toolName"], "since": agent["stateStartedAt"],
        "prompt": kit::plain(text(agent, "prompt"), 4000), "reply": kit::plain(text(agent, "lastAssistantMessage"), 8000),
    })
}

fn merge(row: &mut Value, more: Value) {
    if let (Some(row), Value::Object(more)) = (row.as_object_mut(), more) {
        row.extend(more);
    }
}

/// Joins the terminals with the agents in them. An agent without a terminal is a chat.
fn join(terminals: &[Value], worktrees: &[Value]) -> Vec<Value> {
    let agents: Vec<(&Value, &Value)> = worktrees.iter().flat_map(|tree| array(&tree["agents"]).iter().map(move |agent| (agent, tree))).collect();
    let by = |key: &str| agents.iter().filter(|(agent, _)| !text(agent, key).is_empty()).map(|(agent, _)| (text(agent, key), *agent)).collect::<HashMap<_, _>>();
    let (panes, addresses) = (by("paneKey"), by("address"));
    let unread: BTreeSet<&str> = worktrees.iter().filter(|tree| tree["unread"] == true).map(|tree| text(tree, "path")).collect();
    let (mut taken, mut rows) = (BTreeSet::new(), vec![]);
    for terminal in terminals {
        let (handle, path) = (text(terminal, "handle"), text(terminal, "worktreePath"));
        let pane = format!("{}:{}", text(terminal, "tabId"), text(terminal, "leafId"));
        let agent = panes.get(pane.as_str());
        // A pane that Orca has restored has another key; its handle still leads to the session.
        let session = [agent, addresses.get(handle)].into_iter().flatten().map(|agent| text(agent, "orcaSessionId")).find(|id| !id.is_empty());
        let mut row = json!({
            "handle": handle, "path": path, "worktree": terminal["worktreeId"], "branch": branch(text(terminal, "branch")),
            "title": terminal["title"], "attached": terminal["connected"] != false, "orphaned": terminal["orphaned"] == true,
            "last": terminal["lastOutputAt"], "preview": kit::plain(text(terminal, "preview"), 8000), "host": terminal["executionHostId"],
            "agent": terminal["agentIdentity"], "unread": unread.contains(path), "session": session,
        });
        if let Some(agent) = agent {
            merge(&mut row, work(agent));
        }
        rows.push(row);
        taken.extend([pane, handle.to_owned()]);
    }
    for (agent, tree) in agents.iter().filter(|(agent, _)| !taken.contains(text(agent, "paneKey")) && !taken.contains(text(agent, "address"))) {
        let title = first(agent, &["conversationName", "displayName", "taskTitle"]);
        let mut row = json!({
            "chat": true, "handle": first(agent, &["address", "paneKey"]), "path": tree["path"], "worktree": tree["worktreeId"],
            "branch": branch(text(tree, "branch")), "title": if title.is_empty() { text(&agent["activity"], "title") } else { title }, "attached": true,
            "last": if agent["updatedAt"].is_number() { &agent["updatedAt"] } else { &agent["stateStartedAt"] }, "agent": agent["agentType"],
            // A chat has a mark of its own; that of the worktree covers everything in it.
            "unread": agent["activity"]["unread"].as_bool().unwrap_or(tree["unread"] == true), "session": agent["orcaSessionId"],
        });
        merge(&mut row, work(agent));
        rows.push(row);
    }
    rows.retain(|row| !text(row, "handle").is_empty());
    rows
}

pub async fn load(payload: &Value) -> Result<Vec<Value>, Fault> {
    let (terminals, worktrees) = tokio::join!(call(payload, &["terminal", "list", "--limit", "100"]), call(payload, &["worktree", "ps"]));
    Ok(join(array(&terminals?["terminals"]), array(&worktrees?["worktrees"])))
}

fn unseen(row: &Value) -> bool {
    row["state"] == "done" && row["unread"] == true
}

fn fits(row: &Value, status: &str, kind: &str) -> bool {
    let (agent, state) = (text(row, "agent"), text(row, "state"));
    let kind = match kind {
        "claude" | "codex" => agent == kind,
        "everything" => true,
        _ => !agent.is_empty(),
    };
    kind && match status {
        "waiting" => state == "waiting",
        "stopped" => matches!(state, "waiting" | "done"),
        _ => true,
    }
}

/// Names projects by their folder, with the one above it where two share a name.
struct Projects(HashMap<String, BTreeSet<String>>);

impl Projects {
    fn of<'a>(rows: impl IntoIterator<Item = &'a Value>) -> Self {
        let mut found: HashMap<String, BTreeSet<String>> = HashMap::new();
        for row in rows {
            let path = text(row, "path");
            found.entry(folder(path).to_owned()).or_default().insert(path.to_owned());
        }
        Self(found)
    }

    fn name(&self, row: &Value) -> String {
        let path = text(row, "path");
        let name = folder(path);
        if self.0.get(name).is_none_or(|paths| paths.len() < 2) {
            return name.to_owned();
        }
        let above = folder(path.trim_end_matches(['/', '\\']).strip_suffix(name).unwrap_or_default());
        format!("{above}/{name}")
    }
}

fn number(row: &Value, key: &str) -> i64 {
    row[key].as_i64().or(row[key].as_f64().map(|n| n as i64)).unwrap_or(0)
}

/// The rows in the order of the list, each with the title of its section.
fn arranged(mut rows: Vec<Value>, by_status: bool) -> Vec<Value> {
    let projects = Projects::of(&rows);
    let mut newest: HashMap<String, i64> = HashMap::new();
    for row in rows.iter().filter(|row| row["state"] != "waiting" && !unseen(row)) {
        let last = newest.entry(text(row, "path").to_owned()).or_default();
        *last = number(row, "last").max(*last);
    }
    for row in &mut rows {
        let (last, since) = (number(row, "last"), number(row, "since"));
        // Where the section stands, a number to sort by, and whether rows name their project.
        let (place, order, title) = match text(row, "state") {
            // The one that has waited longest is the one most likely forgotten.
            "waiting" => ((0, 0), since, "Waiting for input".to_owned()),
            _ if unseen(row) => ((1, 0), -since, "Finished, not seen".to_owned()),
            "working" if by_status => ((2, 0), -last, "Working".to_owned()),
            "done" if by_status => ((3, 0), -since, "Finished".to_owned()),
            _ if by_status => ((4, 0), -last, "Other terminals".to_owned()),
            _ => ((5, -newest.get(text(row, "path")).copied().unwrap_or(0)), -last, projects.name(row)),
        };
        let project = projects.name(row);
        merge(row, json!({"order": [place.0, place.1, if place.0 == 5 { text(row, "path") } else { "" }, order], "section": title, "project": project, "alone": place.0 == 5}));
    }
    rows.sort_by_cached_key(|row| {
        let order = array(&row["order"]);
        let at = |index: usize| order.get(index).and_then(Value::as_i64).unwrap_or(0);
        (at(0), at(1), order.get(2).and_then(Value::as_str).unwrap_or_default().to_owned(), at(3))
    });
    rows
}

/// A title without the sign and the name of the agent that Orca puts before it.
fn cleaned(title: &str) -> &str {
    let title = title.trim_start_matches(|c: char| !c.is_alphanumeric()).trim_end();
    match title.split_once(':') {
        Some((agent, rest)) if ["claude", "codex", "cursor", "opencode"].contains(&agent.trim_end().to_lowercase().as_str()) => rest.trim_start(),
        _ => title,
    }
}

/// The first line of a prompt, with only the end of each address in it.
fn task(prompt: &str) -> String {
    let first = prompt.lines().find(|line| !line.trim().is_empty()).unwrap_or_default();
    let short = |word: &str| {
        if !word.starts_with("http://") && !word.starts_with("https://") {
            return word.to_owned();
        }
        let parts: Vec<&str> = word.split('?').next().unwrap_or_default().split('/').filter(|part| !part.is_empty()).collect();
        parts[parts.len().saturating_sub(2)..].join("/")
    };
    first.split_whitespace().map(short).collect::<Vec<_>>().join(" ")
}

fn shortened(label: &str, most: usize) -> String {
    if label.chars().count() <= most {
        return label.to_owned();
    }
    let kept: String = label.chars().take(most.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

/// What a row is about: the title that Orca gave it, or its task when the title only names the
/// agent.
pub fn title(row: &Value, most: usize) -> String {
    let (agent, title) = (text(row, "agent"), cleaned(text(row, "title")));
    let lower = title.to_lowercase();
    let empty = title.is_empty() || (!agent.is_empty() && (lower == agent || lower == format!("{agent} code")));
    let task = if empty { task(text(row, "prompt")) } else { String::new() };
    let label = [task.as_str(), title, agent].into_iter().find(|label| !label.is_empty()).unwrap_or("Terminal");
    shortened(&line(label), most)
}

/// One line about all agents: who waits, or how many do what.
fn summary(rows: &[Value], names: bool) -> String {
    let mut waiting: Vec<&Value> = rows.iter().filter(|row| row["state"] == "waiting").collect();
    waiting.sort_by_key(|row| number(row, "since"));
    let long = |text: &str| text.chars().count();
    if names && !waiting.is_empty() {
        let projects = Projects::of(waiting.iter().copied());
        let joined = |labels: Vec<String>| Some(labels.iter().map(|label| format!("❓ {label}")).collect::<Vec<_>>().join(" · ")).filter(|line| long(line) <= SUMMARY);
        let with = |most: usize| joined(waiting.iter().map(|row| format!("{}: {}", projects.name(row), title(row, most))).collect());
        // What the project names and the signs between them take.
        let fixed: usize = waiting.iter().map(|row| 7 + long(&projects.name(row))).sum::<usize>() - 3;
        let room = SUMMARY.saturating_sub(fixed) / waiting.len();
        if let Some(line) = with(TITLE).or_else(|| (room > 6).then(|| with(room)).flatten()) {
            return line;
        }
        let mut places: Vec<String> = vec![];
        for name in waiting.iter().map(|row| projects.name(row)) {
            if !places.contains(&name) {
                places.push(name);
            }
        }
        let some = |kept: usize| Some(format!("{} +{}", joined(places[..kept].to_vec())?, places.len() - kept)).filter(|line| long(line) <= SUMMARY);
        let line = joined(places.clone()).or_else(|| (1..places.len()).rev().find_map(some));
        return line.unwrap_or_else(|| format!("❓ {} waiting", waiting.len()));
    }
    let working = rows.iter().filter(|row| row["state"] == "working").count();
    let done = rows.iter().filter(|row| unseen(row)).count();
    let parts = [(waiting.len(), "waiting"), (working, "working"), (done, "done")];
    parts.iter().filter(|(count, _)| *count > 0).map(|(count, what)| format!("{count} {what}")).collect::<Vec<_>>().join(" · ")
}

fn waited(row: &Value) -> String {
    let since = number(row, "since");
    if row["state"] != "waiting" || since == 0 {
        return String::new();
    }
    match kit::now().saturating_sub(since).max(0) / 60_000 {
        0 => "just now".into(),
        minutes @ 1..=59 => format!("{minutes}m"),
        minutes @ 60..=1439 => format!("{}h {}m", minutes / 60, minutes % 60),
        minutes => format!("{}d", minutes / 1440),
    }
}

fn sign(row: &Value) -> (&'static str, &'static str) {
    match text(row, "state") {
        "waiting" => ("?", kit::RED),
        "done" if unseen(row) => ("✓", kit::GREEN),
        "done" => ("✓", kit::GRAY),
        "working" => ("●", kit::BLUE),
        _ => ("›", kit::GRAY),
    }
}

/// The task, the last answer and the screen of an agent.
fn story(row: &Value, room: usize) -> String {
    let mut parts = vec![];
    for (title, key) in [("Task", "prompt"), ("Last reply", "reply")] {
        if !text(row, key).trim().is_empty() {
            parts.push(format!("**{title}**\n\n{}", super::spoken(kit::plain(text(row, key), room).trim())));
        }
    }
    let screen = text(row, "preview").trim();
    if !screen.is_empty() {
        parts.push(format!("**Terminal**\n\n{}", kit::code(screen, room)));
    } else if row["chat"] != true || parts.is_empty() {
        parts.push("*No recent output.*".into());
    }
    parts.join("\n\n---\n\n")
}

fn facts(row: &Value) -> Vec<(String, String)> {
    let or = |value: &str, other: &str| if value.is_empty() { other.to_owned() } else { value.to_owned() };
    let mut state = or(text(row, "state"), "shell");
    for (key, wanted, word) in [("attached", false, ", detached"), ("orphaned", true, ", orphaned")] {
        if row[key] == wanted {
            state.push_str(word);
        }
    }
    let last = number(row, "last");
    vec![
        kit::fact("State", state),
        kit::fact("Blocked on", text(row, "tool")),
        kit::fact("Waiting for", waited(row)),
        kit::fact("Agent", or(text(row, "agent"), "—")),
        kit::fact("Project", text(row, "project")),
        kit::fact("Branch", text(row, "branch")),
        kit::fact("Path", places::short(text(row, "path"))),
        kit::fact("Host", or(text(row, "host"), "local")),
        kit::fact("Last output", if last > 0 { kit::clock(last) } else { "—".into() }),
        kit::fact("Handle", text(row, "handle")),
    ]
}

fn actions(row: &Value, detail: bool, view: &mut View) -> Vec<String> {
    let (path, handle) = (text(row, "path"), text(row, "handle"));
    let mut ids = vec![if row["chat"] == true { view.action("Open Worktree in Orca", "focus", row["worktree"].clone()) } else { view.action("Switch to Terminal in Orca", "switch", handle) }];
    ids.push(super::toggle(detail, view));
    if row["unread"] == true {
        ids.push(view.action("Mark as Read", "read", row["worktree"].clone()));
        kit::shortcut(view, &["cmd", "shift"], "r");
    }
    if !text(row, "session").is_empty() {
        let screen = json!({"view": "conversation", "session": row["session"], "title": title(row, TITLE), "author": agent_name(text(row, "agent"))});
        ids.push(view.action("Show Conversation", "push", screen));
        kit::shortcut(view, &["cmd", "shift"], "m");
    }
    ids.push(kit::copy(view, if row["chat"] == true { "Copy Agent Address" } else { "Copy Terminal Handle" }, handle, "Copied to clipboard"));
    kit::key(view, "c");
    ids.push(kit::copy(view, "Copy Worktree Path", path, "Path copied"));
    kit::shortcut(view, &["cmd", "shift"], "c");
    ids.push(view.action("Show Folder", "reveal", path));
    ids.push(kit::refresh(view));
    ids
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let (status, kind) = (status(screen), text(screen, "agentFilter"));
    let all = array(&screen["rows"]);
    let detail = screen["detail"] == true;
    let rows = arranged(all.iter().filter(|row| fits(row, status, kind)).cloned().collect(), screen["groupBy"] == "status");
    let name = if screen["summary"].is_string() {
        let rows: Vec<Value> = all.iter().filter(|row| fits(row, "all", kind)).cloned().collect();
        summary(&rows, screen["summary"] != "counts")
    } else {
        String::new()
    };
    let shown = json!({"rows": rows, "query": screen["query"], "shown": screen["shown"]});
    let words = |row: &Value| format!("{} {} {}", ["project", "path", "branch", "state", "title", "prompt"].map(|key| text(row, key)).join(" "), if text(row, "agent").is_empty() { "shell" } else { text(row, "agent") }, title(row, TITLE));
    let (rows, more) = kit::matching(&shown, words);
    let room = kit::room(rows.len()) / 4;
    let build = |row: &Value| {
        let agent = text(row, "agent");
        let project = if row["alone"] == true { "" } else { text(row, "project") };
        let mut title = title(row, TITLE);
        let mut subtitle = String::new();
        let mut accessories = vec![];
        if detail {
            if !project.is_empty() {
                title = format!("{project}: {title}");
            }
        } else {
            let branch = text(row, "branch");
            let branch = if branch.is_empty() { String::new() } else { format!("⎇ {branch}") };
            subtitle = [project, &branch].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
            accessories = vec![
                note(waited(row)),
                tag(if row["orphaned"] == true { "orphaned" } else { "" }, kit::RED),
                tag(if row["attached"] == false { "detached" } else { "" }, kit::YELLOW),
                tag(agent, agent_color(agent)),
            ];
        }
        let (source, color) = sign(row);
        let mut item = Row { id: text(row, "handle"), title: &title, subtitle: &subtitle, icon: kit::tinted(source, color), accessories, actions: actions(row, detail, view) }.build();
        if detail {
            kit::aside(&mut item, &story(row, room), &facts(row));
        }
        (text(row, "section").to_owned(), item)
    };
    let built: Vec<(String, Value)> = rows.into_iter().map(build).collect();
    let mut children = kit::sections(built);
    let none = children.is_empty();
    for section in &mut children {
        let count = array(&section["children"]).len();
        section["props"]["subtitle"] = json!(match text(&section["props"], "title") {
            "Waiting for input" => format!("{count} blocked"),
            "Finished, not seen" => format!("{count} new"),
            _ => kit::count(count, "terminal"),
        });
    }
    if none {
        let (title, message) = match status {
            "waiting" => ("Nobody Is Waiting", "The menu above shows the other agents."),
            "stopped" => ("Nobody Is Waiting or Finished", "The menu above shows the other agents."),
            _ => ("No Agents Running", "Orca has nothing open that matches the Agent Types in the settings."),
        };
        let ids = [kit::refresh(view), view.action("Open Orca", "app", Value::Null)];
        children = kit::rows_or(children, title, message, &ids);
    }
    let mut props = kit::searched("Search agents by title, project or branch", screen, more);
    props["isShowingDetail"] = json!(detail && !none);
    Page::new(if name.is_empty() { "Orca Agents".into() } else { name }, kit::list(children, props))
}

pub fn status(screen: &Value) -> &str {
    Some(text(screen, "status")).filter(|chosen| STATUSES.iter().any(|(value, _)| value == chosen)).unwrap_or("all")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Vec<Value> {
        let terminals = json!([
            {"handle": "t1", "tabId": "a", "leafId": "1", "worktreePath": "/srv/one/app", "worktreeId": "w1", "title": "✳ Claude Code", "connected": true, "lastOutputAt": 50, "agentIdentity": "claude", "branch": "refs/heads/main"},
            {"handle": "t2", "tabId": "pty", "leafId": "2", "worktreePath": "/srv/two/app/", "worktreeId": "w2", "title": "● codex: Тесты", "connected": false, "lastOutputAt": 90, "agentIdentity": "codex"},
            {"handle": "t3", "worktreePath": "/srv/web", "worktreeId": "w3", "title": null, "connected": true, "lastOutputAt": null},
        ]);
        let worktrees = json!([
            {"path": "/srv/one/app", "agents": [{"paneKey": "a:1", "state": "waiting", "stateStartedAt": 5, "prompt": "\nLook at https://example.com/org/repo/pull/7?x=1  now", "toolName": "Bash"}]},
            {"path": "/srv/two/app/", "agents": [{"paneKey": "x:9", "address": "t2", "orcaSessionId": "s2", "state": "done"}]},
            {"path": "/srv/web", "worktreeId": "w3", "unread": true, "agents": [
                {"paneKey": "c:1", "address": "orca_session_id:s3", "orcaSessionId": "s3", "state": "done", "stateStartedAt": 7, "agentType": "claude", "displayName": "Notes"},
                {"paneKey": "c:2", "state": "working", "updatedAt": 70, "agentType": "grok", "activity": {"title": "Busy", "unread": false}},
            ]},
        ]);
        join(array(&terminals), array(&worktrees))
    }

    #[test]
    fn terminals_and_chats_are_joined() {
        let rows = rows();
        assert_eq!(rows.iter().map(|row| text(row, "handle")).collect::<Vec<_>>(), ["t1", "t2", "t3", "orca_session_id:s3", "c:2"]);
        assert_eq!((text(&rows[0], "state"), text(&rows[1], "state"), text(&rows[1], "session")), ("waiting", "", "s2"));
        assert_eq!((unseen(&rows[3]), &rows[4]["unread"], &rows[2]["unread"]), (true, &json!(false), &json!(true)));
        assert_eq!(rows.iter().map(|row| title(row, TITLE)).collect::<Vec<_>>(), ["Look at pull/7 now", "Тесты", "Terminal", "Notes", "Busy"]);
        assert!(join(&[json!(5), json!({"handle": 1})], &[json!([]), json!({"agents": {"a": 1}})]).is_empty());
    }

    #[test]
    fn waiting_agents_come_first() {
        let titles = |rows: Vec<Value>| rows.iter().map(|row| format!("{}|{}", text(row, "section"), text(row, "handle"))).collect::<Vec<_>>();
        assert_eq!(titles(arranged(rows(), false)), ["Waiting for input|t1", "Finished, not seen|orca_session_id:s3", "two/app|t2", "web|c:2", "web|t3"]);
        assert_eq!(titles(arranged(rows(), true)), ["Waiting for input|t1", "Finished, not seen|orca_session_id:s3", "Working|c:2", "Other terminals|t2", "Other terminals|t3"]);
    }

    #[test]
    fn filters_choose_by_state_and_kind() {
        let count = |status: &str, kind: &str| rows().iter().filter(|row| fits(row, status, kind)).count();
        assert_eq!([count("all", "everything"), count("all", "all-agents"), count("all", "claude"), count("waiting", "codex"), count("stopped", "")], [5, 4, 2, 0, 2]);
    }

    #[test]
    fn the_summary_fits_on_one_line() {
        assert_eq!(summary(&rows(), true), "❓ app: Look at pull/7 now");
        assert_eq!(summary(&rows(), false), "1 waiting · 1 working · 1 done");
        assert_eq!(summary(&[], true), "");
        let many = |count: usize, folder: &str| (0..count).map(|n| json!({"state": "waiting", "since": n + 1, "path": format!("/srv/{folder}{n}"), "title": "A rather long title for a row"})).collect::<Vec<_>>();
        assert_eq!(summary(&many(2, "p"), true), "❓ p0: A rather long title… · ❓ p1: A rather long title…");
        assert_eq!(summary(&many(4, "project"), true), "❓ project0 · ❓ project1 · ❓ project2 · ❓ project3");
        assert_eq!(summary(&many(9, "project"), true), "❓ project0 · ❓ project1 · ❓ project2 · ❓ project3 +5");
        assert_eq!(summary(&many(2, &"x".repeat(60)), true), "❓ 2 waiting");
        for count in 1..12 {
            assert!(summary(&many(count, "app"), true).chars().count() <= SUMMARY);
        }
    }
}
