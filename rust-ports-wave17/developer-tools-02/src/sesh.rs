//! Sesh: tmux sessions and windows through the `sesh` command line program.
use crate::{program, shared::{self, ACTION, REFRESH, RUN, SEARCH}, tab};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{tool, ui::{self, View}};

const SITE: &str = "https://github.com/joshmedeski/sesh";
const MISSING: &str = "missing";
const OUTDATED: &str = "outdated";
const READ: Duration = Duration::from_secs(15);
const CHANGE: Duration = Duration::from_secs(60);
/// Sessions and windows shown at once.
const SHOWN: usize = 500;

struct Sesh {
    folders: Vec<PathBuf>,
}

impl Sesh {
    fn new(payload: &Value) -> Self {
        let chosen = shared::setting(payload, "environmentPath");
        let split: Vec<PathBuf> = if cfg!(windows) {
            // The setting is written the Unix way; a Windows folder holds a colon itself.
            chosen.split(';').map(PathBuf::from).collect()
        } else {
            chosen.split(':').map(PathBuf::from).collect()
        };
        Self { folders: program::folders(split) }
    }

    async fn call(&self, name: &str, args: &[&str], limit: Duration) -> Result<program::Output, String> {
        let program = program::find(name, &self.folders).ok_or(if name == "sesh" { MISSING } else { "tmux was not found" })?;
        let locale = [("LANG", "en_US.UTF-8"), ("LC_ALL", "en_US.UTF-8")];
        program::run(&program, args, &self.folders, &locale, limit).await
    }

    async fn act(&self, name: &str, args: &[&str]) -> Result<(), String> {
        let output = self.call(name, args, CHANGE).await.map_err(explain)?;
        if output.ok { Ok(()) } else { Err(output.reason(&format!("{name} reported a problem without a reason"))) }
    }

    /// The sessions sesh knows. `fresh` asks it to look again instead of using its own cache.
    async fn sessions(&self, tmux: bool, fresh: bool) -> Result<Vec<Value>, String> {
        let mut args = vec!["list", "--json", "--hide-duplicates"];
        if tmux {
            args.push("--tmux");
        }
        let mut output = None;
        if fresh {
            let mut fresh = args.clone();
            fresh.push("--no-cache");
            // Older versions do not know the option.
            output = self.call("sesh", &fresh, READ).await.ok().filter(|output| output.ok);
        }
        let output = match output {
            Some(output) => output,
            None => self.call("sesh", &args, READ).await?,
        };
        if !output.ok {
            return Err(OUTDATED.into());
        }
        rows(&output.stdout).ok_or(OUTDATED.into())
    }

    async fn windows(&self, session: &str) -> Result<Vec<Value>, String> {
        let output = self.call("sesh", &["window", "list", "--json", "--target", session], READ).await?;
        if !output.ok {
            return Err(output.reason("sesh could not list the windows"));
        }
        rows(&output.stdout).ok_or("sesh printed a list that cannot be read".into())
    }

    /// Adds the windows of every tmux session. Versions before 2.32 give them one session at a time.
    async fn add_windows(&self, sessions: &mut [Value]) {
        let tmux: Vec<&mut Value> = sessions.iter_mut().filter(|session| session["Src"] == "tmux").take(100).collect();
        for session in tmux {
            if session["TmuxWindows"].is_array() {
                continue;
            }
            let Some(row) = session.as_object_mut() else { continue };
            let name = row.get("Name").and_then(Value::as_str).unwrap_or_default().to_owned();
            match self.windows(&name).await {
                Ok(windows) => row.insert("TmuxWindows".into(), Value::Array(windows)),
                Err(reason) => row.insert("WindowsError".into(), json!(explain(reason))),
            };
        }
    }

    async fn connect(&self, session: &str) -> Result<(), String> {
        if session.starts_with('-') {
            return Err("sesh would read this session name as an option".into());
        }
        self.act("sesh", &["connect", "--switch", session]).await
    }

    /// sesh takes the first window of a name, so a repeated name is chosen by its number.
    async fn connect_window(&self, target: &Value) -> Result<(), String> {
        let (session, name) = (ui::text(target, "session"), ui::text(target, "name"));
        if target["repeated"] == true {
            let window = format!("={session}:{}", target["index"].as_i64().unwrap_or_default());
            self.act("tmux", &["select-window", "-t", &window]).await?;
            return self.connect(session).await;
        }
        let mut args = vec!["window", "connect", "--switch", "--target", session];
        if target["create"] == true {
            args.push("--new");
        }
        args.extend(["--", name]);
        self.act("sesh", &args).await
    }
}

/// The JSON list a command prints. An empty list is written as `null`.
fn rows(text: &str) -> Option<Vec<Value>> {
    match serde_json::from_str(text.trim()).ok()? {
        Value::Null => Some(vec![]),
        Value::Array(rows) => Some(rows.into_iter().filter(|row| row["Name"].is_string()).collect()),
        _ => None,
    }
}

fn explain(reason: String) -> String {
    match reason.as_str() {
        MISSING => "sesh is not installed, or its folder is not in the Environment Path of the extension settings".into(),
        OUTDATED => "This version of sesh is too old. Upgrade it and try again.".into(),
        _ => reason,
    }
}

/// Brings the terminal to the front.
async fn raise(payload: &Value) -> Result<(), String> {
    let app = &payload["preferences"]["openWithApp"];
    let app = app.as_str().or_else(|| app["name"].as_str()).unwrap_or_default().trim();
    if !cfg!(target_os = "macos") || app.is_empty() {
        return Ok(());
    }
    let open = tool::system("/usr/bin/open");
    let output = program::run(&open, &["-a", app], &[], &[], READ).await?;
    if output.ok { Ok(()) } else { Err(format!("Connected, but {app} could not be opened. Choose another app in the extension settings.")) }
}

// ---------------------------------------------------------------- Views

fn short_path(path: &str) -> String {
    let home = program::home().map(|home| home.to_string_lossy().into_owned()).unwrap_or_default();
    match path.strip_prefix(&home).filter(|rest| !home.is_empty() && (rest.is_empty() || rest.starts_with(['/', '\\']))) {
        Some(rest) => format!("~{rest}"),
        None => path.to_owned(),
    }
}

fn session_icon(session: &Value) -> Value {
    let own = ui::text(session, "Icon");
    // sesh can print Nerd Font signs, which only a patched font shows.
    let private = |c: char| matches!(u32::from(c), 0xe000..=0xf8ff | 0xf0000..=0x10ffff);
    if !own.is_empty() && own.len() < 32 && !own.contains(private) && !own.is_ascii() {
        return json!(own);
    }
    match ui::text(session, "Src") {
        "tmux" => shared::icon("Bolt", if session["Attached"].as_i64().is_some_and(|n| n > 0) { "raycast-green" } else { "raycast-blue" }),
        "tmuxinator" => shared::icon("Box", "raycast-magenta"),
        "config" | "config_wildcard" => shared::icon("Cog", "raycast-secondary-text"),
        _ => shared::icon("Folder", "raycast-secondary-text"),
    }
}

fn worktree_link(worktree: &Value) -> Option<String> {
    let number = worktree["Number"].as_u64()?;
    let repo = ui::text(worktree, "Repo");
    let plain = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    let (owner, name) = repo.split_once('/')?;
    (plain(owner) && plain(name)).then(|| format!("https://github.com/{repo}/issues/{number}"))
}

fn session_row(view: &mut View, at: usize, session: &Value, refresh: &str, with_windows: bool) -> Value {
    let name = ui::text(session, "Name");
    let mut ids = vec![view.action("Connect to Session", "connect", name)];
    if session["Src"] == "tmux" {
        ids.push(view.action("Search Windows", "windows", name));
    }
    let mut accessories = vec![];
    let alias = ui::text(session, "Alias");
    if !alias.is_empty() {
        accessories.push(json!({"tag": alias, "tooltip": "Alias"}));
    }
    let worktree = &session["Worktree"];
    if let Some(number) = worktree["Number"].as_u64() {
        let about = [ui::text(worktree, "Title"), ui::text(worktree, "Repo")].into_iter().find(|text| !text.is_empty());
        accessories.push(json!({"tag": format!("#{number}"), "tooltip": about.unwrap_or("Worktree")}));
        if let Some(link) = worktree_link(worktree) {
            ids.push(view.action("Open Issue or Pull Request", "open", link));
            shared::shortcut(view, &["cmd"], "o");
        }
    }
    ids.push(refresh.to_owned());
    let windows = session["TmuxWindows"].as_array();
    let names: Vec<&str> = windows.into_iter().flatten().map(|window| ui::text(window, "Name")).collect();
    if session["Src"] == "tmux" && (with_windows || windows.is_none()) {
        let count = windows.map(|all| all.len() as u64).or(session["Windows"].as_u64()).unwrap_or_default();
        accessories.push(json!({"icon": "AppWindow", "text": count.to_string(), "tooltip": if count == 1 { "Window" } else { "Windows" }}));
    }
    let subtitle = if with_windows { String::new() } else { shared::shorten(&names.join("  "), 200) };
    let mut row = ui::list_item(&format!("session-{at}"), &ui::clean_line(name, 300), &subtitle, None, ids);
    row["props"]["icon"] = session_icon(session);
    row["props"]["accessories"] = json!(accessories);
    row["props"]["keywords"] = json!([alias]);
    row
}

fn window_rows(view: &mut View, session: &str, windows: &[Value], refresh: &str) -> Vec<Value> {
    let row = |window: &Value| {
        let (name, index) = (ui::text(window, "Name"), window["Index"].as_i64().unwrap_or_default());
        let repeated = windows.iter().filter(|other| other["Name"] == window["Name"]).count() > 1;
        let target = json!({"session": session, "name": name, "index": index, "repeated": repeated});
        let ids = vec![view.action("Connect to Window", "window", target), refresh.to_owned()];
        let mut row = ui::list_item(&format!("window-{session}-{index}"), &ui::clean_line(name, 300), &short_path(ui::text(window, "Path")), None, ids);
        let active = window["Active"] == true;
        row["props"]["icon"] = shared::icon("AppWindow", if active { "raycast-green" } else { "raycast-secondary-text" });
        let mut accessories = vec![json!({"text": format!("#{index}"), "tooltip": "Window index"})];
        if active {
            accessories.insert(0, json!({"icon": "Checkmark", "tooltip": "Current window"}));
        }
        row["props"]["accessories"] = json!(accessories);
        row["props"]["keywords"] = json!([index.to_string(), session]);
        row
    };
    windows.iter().take(SHOWN).map(row).collect()
}

fn setup_view(view: &mut View, reason: &str, refresh: &str, what: &str) -> Value {
    let (title, about, brew) = match reason {
        MISSING => (
            "sesh isn't installed",
            "Install the sesh command line program, or add its folder to the Environment Path in the settings. Then refresh.",
            "brew install joshmedeski/sesh/sesh",
        ),
        OUTDATED => ("sesh needs an upgrade", "This version cannot list sessions the way this extension needs. Upgrade sesh, then refresh.", "brew upgrade joshmedeski/sesh/sesh"),
        _ => return ui::empty("List.EmptyView", &format!("The {what} could not be loaded"), reason, &[refresh.to_owned()]),
    };
    let mut ids = vec![refresh.to_owned()];
    if cfg!(target_os = "macos") {
        ids.push(view.action("Copy Homebrew Command", "copy", brew));
    }
    ids.push(view.action("Open Sesh on GitHub", "open", SITE));
    ids.push(view.action("Open Settings", "settings", Value::Null));
    ui::empty("List.EmptyView", title, about, &ids)
}

/// What a search text that is an alias leaves in the list, and the session to connect to at once.
fn by_alias<'a>(sessions: &'a [Value], typed: &str) -> (Vec<&'a Value>, Option<&'a str>) {
    let alias = |session: &Value| ui::text(session, "Alias").to_lowercase();
    let (prefixed, query) = match typed.strip_prefix('/') {
        Some(rest) => (true, rest.to_lowercase()),
        None => (false, typed.to_lowercase()),
    };
    let named = !prefixed && sessions.iter().any(|session| ui::text(session, "Name").to_lowercase() == query);
    let exact = sessions.iter().find(|session| !named && !query.is_empty() && alias(session) == query);
    let starting: Vec<&Value> = sessions.iter().filter(|session| !alias(session).is_empty() && alias(session).starts_with(&query)).collect();
    let direct = exact.filter(|session| starting.len() == 1 && (prefixed || session["AliasAutoConnect"] == true));
    let shown = match exact {
        _ if prefixed => starting,
        Some(session) => vec![session],
        None => sessions.iter().filter(|session| shows(session, &query)).collect(),
    };
    (shown, direct.map(|session| ui::text(session, "Name")))
}

/// Every typed word is somewhere in the name, the alias or the names of the windows.
fn shows(session: &Value, query: &str) -> bool {
    let windows = session["TmuxWindows"].as_array().into_iter().flatten().map(|window| ui::text(window, "Name"));
    let all = [ui::text(session, "Name"), ui::text(session, "Alias")].into_iter().chain(windows).collect::<Vec<_>>().join("\n").to_lowercase();
    query.split_whitespace().all(|word| all.contains(word))
}

fn draw(command: &str, state: &mut Value) -> Value {
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    shared::shortcut(&mut view, &["cmd"], "r");
    let error = ui::text(state, "error").to_owned();
    let sessions = state["sessions"].as_array().cloned().unwrap_or_default();
    let typed = ui::text(state, "typed").trim().to_owned();
    let opened = ui::text(state, "session").to_owned();
    let mut props = json!({"filtering": true});
    let mut children = vec![];
    if !opened.is_empty() {
        // One session: its windows, and a new window with the typed name.
        let back = view.callback("back", Value::Null);
        props = json!({
            "backActionId": back,
            "navigationTitle": opened,
            "searchBarPlaceholder": format!("Search windows in {opened}"),
            "filtering": false,
            "__hasServerSearch": true,
        });
        let windows = state["windows"].as_array().cloned().unwrap_or_default();
        if error.is_empty() {
            let needle = typed.to_lowercase();
            let number = needle.parse::<i64>().ok();
            let found: Vec<Value> = windows
                .iter()
                .filter(|window| ui::text(window, "Name").to_lowercase().contains(&needle) || number.is_some_and(|number| window["Index"] == number))
                .cloned()
                .collect();
            // Whether a name repeats depends on all windows, not on the found ones.
            let mut rows = window_rows(&mut view, &opened, &windows, &refresh);
            let kept = |row: &Value| found.iter().any(|window| row["props"]["id"] == format!("window-{opened}-{}", window["Index"].as_i64().unwrap_or_default()));
            rows.retain(kept);
            children.push(ui::section("Windows", rows));
            if !typed.is_empty() && !windows.iter().any(|window| window["Name"] == typed) {
                let target = json!({"session": opened, "name": typed, "create": true});
                let ids = vec![view.action("Create Window", "window", target), refresh.clone()];
                let mut row = ui::list_item("new", &format!("Create Window \"{}\"", shared::shorten(&typed, 100)), "", None, ids);
                row["props"]["icon"] = json!("Plus");
                children.push(ui::section("New", vec![row]));
            }
        } else {
            children.push(ui::empty("List.EmptyView", "The windows could not be loaded", &error, &[refresh]));
        }
    } else if !error.is_empty() {
        let what = if command == "cmd-connect-window" { "windows" } else { "sessions" };
        children.push(setup_view(&mut view, &error, &refresh, what));
    } else {
        if command == "cmd-connect" {
            props = json!({"filtering": false, "__hasServerSearch": true, "searchBarPlaceholder": "Search sessions, or type / and an alias"});
            let (shown, _) = by_alias(&sessions, &typed);
            children.extend(shown.into_iter().take(SHOWN).enumerate().map(|(at, session)| session_row(&mut view, at, session, &refresh, false)));
        } else {
            props["searchBarPlaceholder"] = json!(if command == "cmd-search" { "Search sessions and windows" } else { "Search windows or sessions" });
            if command == "cmd-search" && !sessions.is_empty() {
                let rows = sessions.iter().take(SHOWN).enumerate().map(|(at, session)| session_row(&mut view, at, session, &refresh, true)).collect();
                children.push(ui::section("Sessions", rows));
            }
            for session in sessions.iter().filter(|session| session["Src"] == "tmux") {
                let name = ui::text(session, "Name");
                let reason = ui::text(session, "WindowsError");
                let rows = if reason.is_empty() {
                    window_rows(&mut view, name, session["TmuxWindows"].as_array().map_or(&[], Vec::as_slice), &refresh)
                } else {
                    let mut row = ui::list_item(&format!("failed-{name}"), "Couldn't load windows", reason, None, vec![refresh.clone()]);
                    row["props"]["icon"] = shared::icon("Warning", "raycast-red");
                    row["props"]["keywords"] = json!([name]);
                    vec![row]
                };
                if !rows.is_empty() {
                    children.push(ui::section(name, rows));
                }
            }
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "Nothing found", "Start a tmux session, or refresh the list.", &[refresh]));
        }
    }
    let title = match command {
        "cmd-connect" => "Connect to Session",
        "cmd-connect-window" => "Connect to Window",
        _ => "Search Sessions and Windows",
    };
    shared::finish(view, state, title, ui::node("List", props, children))
}

/// Reads the lists again. A failure is kept for the view to show.
async fn load(command: &str, payload: &Value, state: &mut Value, fresh: bool) {
    let sesh = Sesh::new(payload);
    state["error"] = json!("");
    let session = ui::text(state, "session").to_owned();
    if !session.is_empty() {
        match sesh.windows(&session).await {
            Ok(windows) => state["windows"] = json!(windows),
            Err(reason) => state["error"] = json!(explain(reason)),
        }
        return;
    }
    match sesh.sessions(command == "cmd-connect-window", fresh).await {
        Ok(mut sessions) => {
            if command != "cmd-connect" {
                sesh.add_windows(&mut sessions).await;
            }
            state["sessions"] = json!(sessions);
        }
        Err(reason) => state["error"] = json!(reason),
    }
}

/// Connects, shows the terminal and leaves.
async fn connected(ctx: &ExtensionContext, payload: &Value, work: Result<(), String>) -> CoreResult {
    work?;
    raise(payload).await?;
    ctx.host("host.window.visibility", json!({"visible": false})).await?;
    Ok(ui::hud("Connected"))
}

async fn act(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else { return Ok(draw(command, state)) };
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "connect" => {
            let work = Sesh::new(payload).connect(text).await;
            connected(ctx, payload, work).await
        }
        "window" => {
            let work = Sesh::new(payload).connect_window(&data).await;
            connected(ctx, payload, work).await
        }
        "windows" => {
            (state["session"], state["typed"]) = (json!(text), json!(""));
            load(command, payload, state, false).await;
            Ok(draw(command, state))
        }
        "back" => {
            (state["session"], state["typed"], state["error"]) = (json!(""), json!(""), json!(""));
            Ok(draw(command, state))
        }
        "open" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Copied").await,
        "settings" => shared::open_settings(ctx).await,
        _ => {
            load(command, payload, state, true).await;
            Ok(draw(command, state))
        }
    }
}

/// Whether a text is the address of a GitHub issue or pull request.
fn is_reference(text: &str) -> bool {
    shared::rx!(r"^https://github\.com/[\w.-]+/[\w.-]+/(?:issues|pull)/\d+(?:[/?#]\S*)?$").is_match(text)
}

/// The two commands without a view. sesh reads the browser or the clipboard itself; the address
/// is looked at first so that a wrong one gives a clear answer.
async fn worktree(ctx: &ExtensionContext, payload: &Value, source: &str) -> CoreResult {
    let sesh = Sesh::new(payload);
    if program::find("sesh", &sesh.folders).is_none() {
        return Err(explain(MISSING.into()));
    }
    let address = if source == "--browser" { tab::current().await? } else { shared::clipboard_text(ctx).await? };
    if !is_reference(address.trim()) {
        let place = if source == "--browser" { "The open browser tab" } else { "The clipboard" };
        return Err(format!("{place} does not hold the link of a GitHub issue or pull request"));
    }
    sesh.act("sesh", &["worktree", "connect", source, "--switch"]).await?;
    raise(payload).await?;
    Ok(sdk::no_view("Connected to worktree"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let source = match command {
        "cmd-connect-browser-worktree" => "--browser",
        "cmd-connect-clipboard-worktree" => "--clipboard",
        _ => "",
    };
    if !source.is_empty() {
        return if op == RUN { worktree(ctx, payload, source).await } else { Ok(sdk::unchanged()) };
    }
    match op {
        RUN => {
            *state = json!({"typed": ui::text(payload, "searchText")});
            load(command, payload, state, false).await;
            Ok(draw(command, state))
        }
        REFRESH => {
            load(command, payload, state, true).await;
            Ok(draw(command, state))
        }
        SEARCH => {
            state["typed"] = json!(ui::text(payload, "searchText"));
            if command == "cmd-connect" && ui::text(state, "session").is_empty() {
                let sessions = state["sessions"].as_array().cloned().unwrap_or_default();
                let target = by_alias(&sessions, ui::text(state, "typed").trim()).1;
                if let Some(target) = target {
                    // The text is cleared, so a late second key press does not connect again.
                    state["typed"] = json!("");
                    let work = Sesh::new(payload).connect(target).await;
                    return connected(ctx, payload, work).await;
                }
            }
            Ok(draw(command, state))
        }
        ACTION => act(ctx, command, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sessions() -> Vec<Value> {
        vec![
            json!({"Name": "api", "Alias": "a", "Src": "tmux", "TmuxWindows": [{"Name": "logs"}]}),
            json!({"Name": "dotfiles", "Alias": "dot", "AliasAutoConnect": true}),
            json!({"Name": "Документы", "Alias": "doc"}),
        ]
    }

    #[test]
    fn an_alias_finds_and_connects() {
        let all = sessions();
        let names = |typed: &str| by_alias(&all, typed).0.iter().map(|s| ui::text(s, "Name").to_owned()).collect::<Vec<_>>();
        assert_eq!(names(""), ["api", "dotfiles", "Документы"]);
        assert_eq!(names("/do"), ["dotfiles", "Документы"]);
        assert_eq!(names("DOC"), ["Документы"]);
        assert_eq!(names("logs"), ["api"]);
        assert_eq!(names("док"), ["Документы"]);
        assert_eq!(by_alias(&all, "dot").1, Some("dotfiles"));
        assert_eq!(by_alias(&all, "/doc").1, Some("Документы"));
        // Only with the slash or with the setting, and never for a session name or half an alias.
        for typed in ["doc", "/do", "api", "", "/", "/zz"] {
            assert_eq!(by_alias(&all, typed).1, None, "{typed}");
        }
    }

    #[test]
    fn lists_are_read_with_care() {
        assert_eq!(rows("null"), Some(vec![]));
        assert_eq!(rows("[{\"Name\":\"a\"},{\"x\":1},5]").unwrap().len(), 1);
        assert!(rows("").is_none() && rows("{}").is_none() && rows("Usage: sesh").is_none());
    }

    #[test]
    fn worktree_links_lead_to_github_only() {
        assert_eq!(worktree_link(&json!({"Repo": "a/b.c", "Number": 5})).as_deref(), Some("https://github.com/a/b.c/issues/5"));
        assert!(worktree_link(&json!({"Repo": "../x", "Number": 5})).is_none() || worktree_link(&json!({"Repo": "a/b/c", "Number": 5})).is_none());
        assert!(is_reference("https://github.com/a/b/pull/12/files") && is_reference("https://github.com/a/b/issues/1#x"));
        for bad in ["https://github.com/a/b", "https://evil.example/https://github.com/a/b/pull/1", "", "привет"] {
            assert!(!is_reference(bad), "{bad}");
        }
    }
}
