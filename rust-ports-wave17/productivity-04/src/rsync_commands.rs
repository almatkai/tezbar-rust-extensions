//! Rsync Commands: saved rsync commands with options, SSH and commands around them.
use crate::{
    kit::{self, Panel, Step, View},
    task::{self, Phase},
};
use entry::Entry;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod entry;
mod options;
mod runner;

const STORE: &str = "entries";
const LIST: &str = "items";
const MISSING: &str = "rsync is not installed";
const SORTS: [(&str, &str); 3] = [("name", "Name"), ("runs", "Use Count"), ("created", "Created At")];

// ---- The store ----

fn read(value: &Value) -> Entry {
    serde_json::from_value(value.clone()).unwrap_or_default()
}

async fn entries(ctx: &ExtensionContext) -> Result<Vec<Entry>, String> {
    Ok(kit::read_list(ctx, STORE, LIST).await?.iter().map(read).filter(|entry| !entry.id.is_empty()).collect())
}

async fn find(ctx: &ExtensionContext, id: &str) -> Result<Entry, String> {
    entries(ctx).await?.into_iter().find(|entry| entry.id == id).ok_or_else(|| "That entry no longer exists".into())
}

/// Adds the entry, or puts it in the place of the one with its id.
async fn store(ctx: &ExtensionContext, mut entry: Entry) -> Result<(), String> {
    let new = entry.id.is_empty();
    if new {
        (entry.id, entry.created) = (kit::new_id()?, kit::now());
    }
    let value = serde_json::to_value(&entry).map_err(|_| "The entry could not be saved")?;
    let done = kit::change_list(ctx, STORE, LIST, move |all| match all.iter_mut().find(|old| old["id"] == value["id"]) {
        Some(old) => {
            *old = value;
            true
        }
        None => {
            if new {
                all.push(value);
            }
            new
        }
    });
    if done.await? { Ok(()) } else { Err("That entry no longer exists".into()) }
}

fn sort(entries: &mut [Entry], by: &str) {
    entries.sort_by(|a, b| {
        let names = a.name.to_lowercase().cmp(&b.name.to_lowercase());
        match by {
            "runs" => b.runs.cmp(&a.runs).then(names),
            "created" => b.created.cmp(&a.created).then(names),
            _ => names,
        }
    });
}

// ---- The form ----
//
// A form screen has the entry as `draft`. Preview and the list of options open above it, so what
// was typed is kept there. `n` is part of the field ids: the app keeps typed text while an id
// stays the same, and would hide what was changed on the other screens.

fn draft(state: &Value) -> Entry {
    kit::list(&state["nav"]).iter().rfind(|screen| screen["draft"].is_object()).map(|screen| read(&screen["draft"])).unwrap_or_default()
}

fn change_draft(state: &mut Value, entry: &Entry) {
    let mut screens = state["nav"].as_array_mut().into_iter().flatten();
    if let Some(screen) = screens.rfind(|screen| screen["draft"].is_object()).and_then(Value::as_object_mut) {
        let number = screen.get("n").and_then(Value::as_i64).unwrap_or(0);
        screen.insert("draft".into(), json!(entry));
        screen.insert("n".into(), json!(number + 1));
    }
}

/// The draft with what is in the form now.
fn typed(payload: &Value, state: &Value) -> Entry {
    let number = kit::top(state)["n"].as_i64().unwrap_or(0);
    let line = |name: &str| kit::entered_line(payload, &format!("{name}-{number}"));
    let text = |name: &str| kit::entered(payload, &format!("{name}-{number}"));
    Entry {
        name: line("name"),
        description: line("description"),
        source: line("source"),
        destination: line("destination"),
        ssh: line("ssh"),
        user: line("user"),
        host: line("host"),
        port: line("port"),
        identity: line("identity"),
        options: entry::read_options(&text("options")),
        before: text("before"),
        after: text("after"),
        ..draft(state)
    }
}

fn form_view(state: &mut Value) -> Value {
    let (entry, number) = (draft(state), kit::top(state)["n"].as_i64().unwrap_or(0));
    let mut view = View::default();
    let title = if entry.id.is_empty() { "Create Entry" } else { "Update Entry" };
    let actions = [
        view.send(title, "save", Value::Null),
        view.send("Choose Options", "options", Value::Null),
        view.send("Preview", "preview-draft", Value::Null),
    ];
    let field = |kind: &str, id: &str, title: &str, value: &str, hint: &str| kit::field(kind, &format!("{id}-{number}"), title, value, hint);
    let line = ui::node("Form.Separator", json!({}), vec![]);
    let port = if entry.port.is_empty() { "22" } else { &entry.port };
    let paths = if cfg!(windows) { "C:\\Photos or /c/Photos" } else { "/path/to/files" };
    let sides = [("none", "None"), ("source", "Source"), ("destination", "Destination")];
    let side = if entry.ssh.is_empty() { "none" } else { &entry.ssh };
    let fields = vec![
        field("TextField", "name", "Name", &entry.name, "Website backup"),
        field("TextField", "description", "Description", &entry.description, "Optional"),
        line.clone(),
        field("TextField", "source", "Source Path", &entry.source, paths),
        field("TextField", "destination", "Destination Path", &entry.destination, paths),
        line.clone(),
        kit::choice(&format!("ssh-{number}"), "Side on Another Computer", side, &sides),
        kit::remark("", "The fields below are used for that side only. SSH has to work without a password, for example with a key."),
        field("TextField", "user", "Username", &entry.user, "admin"),
        field("TextField", "host", "Hostname", &entry.host, "site.dev"),
        field("TextField", "port", "Port", port, "22"),
        field("TextField", "identity", "Identity File", &entry.identity, "Private key, if it is not the usual one"),
        line,
        field("TextArea", "options", "Options", &entry.options.join("\n"), "One per line, like archive or exclude=*.log"),
        field("TextArea", "before", "Command Before", &entry.before, "Runs in your shell. If it fails, nothing is copied."),
        field("TextArea", "after", "Command After", &entry.after, "Runs in your shell when rsync has ended"),
    ];
    kit::finish(state, view, title, kit::form(&actions, fields))
}

// ---- Options ----

fn name_of(option: &str) -> &str {
    option.split_once('=').map_or(option, |(name, _)| name)
}

fn options_view(state: &mut Value) -> Value {
    let (entry, query) = (draft(state), kit::query(state));
    let mut view = View::default();
    let done = view.act("Done", "back", Value::Null);
    let mut rows = vec![];
    for (name, value, about) in options::KNOWN.iter().filter(|(name, _, about)| kit::matches(&query, &[name, about])) {
        let chosen: Vec<&str> = entry.options.iter().map(String::as_str).filter(|option| name_of(option) == *name).collect();
        let mut actions = vec![];
        if !value.is_empty() {
            actions.push(view.act(if chosen.is_empty() { "Set Value" } else { "Add Another Value" }, "push", json!({"screen": "value", "name": name})));
        }
        if !chosen.is_empty() {
            actions.push(view.act("Turn Off", "option-off", *name));
        } else if value.is_empty() {
            actions.push(view.act("Turn On", "option-on", *name));
        }
        actions.push(done.clone());
        let values: Vec<&str> = chosen.iter().filter_map(|option| Some(option.split_once('=')?.1)).collect();
        let shown = if values.is_empty() { (*value).to_owned() } else { kit::line(&values.join(", ")) };
        rows.push(kit::row(name, name, about, if chosen.is_empty() { "⚪" } else { "🟢" }, &[&shown], &actions));
    }
    if rows.is_empty() {
        return kit::notice(state, view, "No Matching Options", "You can also type an option in the form.", &[done]);
    }
    kit::finish(state, view, "Rsync Options", ui::node("List", json!({"searchBarPlaceholder": "Search options"}), rows))
}

// ---- Other screens ----

fn list_view(state: &mut Value, payload: &Value, mut entries: Vec<Entry>, by: &str) -> Value {
    let query = kit::query(state);
    entries.retain(|entry| kit::matches(&query, &[&entry.name, &entry.description]));
    sort(&mut entries, by);
    entries.truncate(kit::MAX_ROWS);
    let mut view = View::default();
    let create = view.act("Create Entry", "push", json!({"screen": "form", "n": 0, "draft": Entry::default()}));
    let mut first = vec![];
    if task::run(payload).is_some_and(|run| run.working()) {
        let actions = [view.act("Show Output", "push", json!({"screen": "run", "live": true}))];
        first.push(kit::row("running", "A Command Is Running", "", "🟢", &[], &actions));
    }
    first.push(kit::row("create", "Create New Entry…", "", "➕", &[], &[create]));
    let (mut pinned, mut others) = (vec![], vec![]);
    for entry in &entries {
        let id = entry.id.as_str();
        let actions = [
            view.act("Run", "run", id),
            view.act("Edit", "push", json!({"screen": "form", "n": 0, "draft": entry})),
            view.act("Duplicate", "push", json!({"screen": "form", "n": 0, "draft": entry.duplicate()})),
            view.act("Copy to Clipboard", "copy-line", id),
            view.act("Preview", "push", json!({"screen": "preview", "id": id})),
            view.act(if entry.pinned { "Unpin" } else { "Pin" }, "pin", id),
            view.danger("Delete", "delete", id),
        ];
        let used = kit::count(usize::try_from(entry.runs).unwrap_or(usize::MAX), "run");
        let row = kit::row(id, &kit::line(&entry.name), &kit::line(&entry.description), "🔁", &[&used], &actions);
        if entry.pinned { pinned.push(row) } else { others.push(row) }
    }
    let menu = kit::menu(&mut view, "Sort by", if SORTS.iter().any(|(value, _)| *value == by) { by } else { "name" }, "sort", &SORTS);
    let sections = [("", first), ("Pinned Entries", pinned), ("Entries", others)];
    let sections = sections.into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| ui::section(title, rows)).collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search entries", "searchBarAccessory": menu}), sections);
    kit::finish(state, view, "Rsync Commands", root)
}

fn preview_view(state: &mut Value, entry: &Entry) -> Value {
    let mut view = View::default();
    let problems = entry.problems(false);
    let done = view.act("Done", "back", Value::Null);
    if problems.is_empty() {
        let script = entry.script();
        let actions = [view.act("Copy to Clipboard", "copy", script.as_str()), done];
        return kit::finish(state, view, "Preview", kit::detail(&format!("# Command\n\n{}", kit::code_block(&script)), vec![], &actions));
    }
    let markdown = format!("# This Has to Be Fixed\n\n{}", problems.iter().map(|text| format!("- {}\n", ui::escape_markdown(text))).collect::<String>());
    kit::finish(state, view, "Preview", kit::detail(&markdown, vec![], &[done]))
}

fn run_view(state: &mut Value, payload: &Value) -> CoreResult {
    let now = task::run(payload).ok_or("Open the command again")?.snapshot();
    let mut view = View::default();
    let (title, text, first) = match &now.phase {
        Phase::Working => ("Copying Files…", "", view.act("Stop", "stop", Value::Null)),
        Phase::Done => ("Files Copied", "", view.act("Done", "back", Value::Null)),
        Phase::Stopped => ("Stopped", "Files that were already copied stay.", view.act("Done", "back", Value::Null)),
        Phase::Failed(fault) => ("Copying Failed", fault.text.as_str(), view.act("Retry", "again", Value::Null)),
    };
    let mut actions = vec![first];
    let missing = text == MISSING;
    if missing {
        let how = if cfg!(windows) { "https://www.msys2.org" } else { "https://formulae.brew.sh/formula/rsync" };
        actions.push(view.act("Get rsync", "open", how));
    }
    if now.phase != Phase::Working {
        if !matches!(now.phase, Phase::Failed(_)) {
            actions.push(view.act("Run Again", "again", Value::Null));
        } else {
            actions.push(view.act("Done", "back", Value::Null));
        }
    }
    let output = now.text.trim_end();
    // The end is what matters; the whole output can be copied.
    let skip = output.chars().count().saturating_sub(20_000);
    let shown: String = output.chars().skip(skip).collect();
    if !output.is_empty() {
        actions.push(view.act("Copy Output", "copy-output", Value::Null));
    }
    let note = if missing && cfg!(windows) { "Install it with MSYS2 or Cygwin, so that rsync is in the search path." } else { "" };
    let mut markdown = format!("# {title}\n\n{}\n\n{note}\n\n", ui::escape_markdown(text));
    if !shown.is_empty() {
        markdown += &kit::code_block(&shown);
    }
    let mut root = kit::detail(&markdown, vec![], &actions);
    root["props"]["isLoading"] = json!(now.phase == Phase::Working);
    Ok(kit::finish(state, view, title, root))
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let screen = kit::top(state);
    match ui::text(&screen, "screen") {
        "form" => Ok(form_view(state)),
        "options" => Ok(options_view(state)),
        "value" => {
            let mut view = View::default();
            let name = ui::text(&screen, "name");
            let (_, value, about) = options::KNOWN.iter().find(|(known, ..)| *known == name).ok_or("This option does not exist")?;
            let actions = [view.send("Add Option", "option-value", name)];
            let fields = vec![kit::remark(name, about), kit::field("TextField", "value", "Value", "", value)];
            Ok(kit::finish(state, view, name, kit::form(&actions, fields)))
        }
        "preview" if screen["id"].is_string() => {
            let entry = find(ctx, ui::text(&screen, "id")).await?;
            Ok(preview_view(state, &entry))
        }
        "preview" => {
            let entry = draft(state);
            Ok(preview_view(state, &entry))
        }
        "run" => run_view(state, payload),
        _ => {
            let by = sdk::read_store(ctx, STORE).await?["sort"].as_str().unwrap_or("name").to_owned();
            Ok(list_view(state, payload, entries(ctx).await?, &by))
        }
    }
}

/// Starts the entry, after a question when it is new or was changed.
async fn run(ctx: &ExtensionContext, payload: &Value, state: &mut Value, id: &str) -> Result<bool, String> {
    let mut entry = find(ctx, id).await?;
    if let Some(problem) = entry.problems(true).first() {
        return Err(format!("{problem} Edit the entry first."));
    }
    if task::run(payload).is_some_and(|run| run.working()) {
        return Err("Another command is still running".into());
    }
    if !entry.confirmed && !kit::checked(payload, "noVerifyCommands") {
        let text = format!("rsync can replace and delete files. New and changed entries are shown before their first run.\n\n{}", kit::clip(&entry.script(), 1200));
        if !kit::confirm(ctx, "Run this command?", &text, "Run").await? {
            return Ok(false);
        }
    }
    (entry.confirmed, entry.runs) = (true, entry.runs.saturating_add(1));
    store(ctx, entry.clone()).await?;
    task::start(ctx, payload, |ctx, run| runner::execute(ctx, run, entry))?;
    if kit::top(state)["screen"] != "run" {
        kit::push(state, json!({"screen": "run", "live": true}));
    }
    kit::change_top(state, &json!({"id": id}));
    Ok(true)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match kit::step(ctx, op, payload, state, json!({"screen": "list", "q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => return show(ctx, payload, state).await,
        Step::Verb(verb, data) => (verb, data),
    };
    let id = data.as_str().unwrap_or_default().to_owned();
    match verb.as_str() {
        "sort" => {
            let by = kit::chosen(payload).unwrap_or_default();
            let change = move |saved: &mut Value| {
                if let Some(saved) = saved.as_object_mut() {
                    saved.insert("sort".into(), json!(by));
                }
                Ok(())
            };
            sdk::update_store(ctx, STORE, change).await.map_err(|_| "Could not save the choice on this computer")?;
        }
        "run" | "again" => {
            let id = if verb == "run" { id } else { ui::text(&kit::top(state), "id").to_owned() };
            if !run(ctx, payload, state, &id).await? {
                return Ok(sdk::unchanged());
            }
        }
        "stop" => {
            if let Some(run) = task::run(payload) {
                run.stop().await;
            }
        }
        "copy-output" => {
            let text = task::run(payload).map(|run| run.snapshot().text).unwrap_or_default();
            return ui::copy_text(ctx, text.trim_end(), "Output copied").await;
        }
        "copy-line" => {
            let entry = find(ctx, &id).await?;
            if let Some(problem) = entry.problems(false).first() {
                return Err(problem.clone());
            }
            return ui::copy_text(ctx, &entry.script(), "Command copied").await;
        }
        "pin" => {
            let mut entry = find(ctx, &id).await?;
            entry.pinned = !entry.pinned;
            store(ctx, entry).await?;
        }
        "delete" => {
            let entry = find(ctx, &id).await?;
            if !kit::confirm(ctx, &format!("Delete \"{}\"?", kit::line(&entry.name)), "Only the saved command is deleted, no files.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            kit::change_list(ctx, STORE, LIST, move |all| all.retain(|entry| entry["id"] != id.as_str())).await?;
            return Ok(kit::say(show(ctx, payload, state).await?, "Entry deleted"));
        }
        "save" => {
            let mut entry = typed(payload, state);
            let problems = entry.problems(true);
            if !problems.is_empty() {
                return Err(problems.join(" "));
            }
            entry.confirmed = false;
            store(ctx, entry).await?;
            kit::pop(state);
            return Ok(kit::say(show(ctx, payload, state).await?, "Entry saved"));
        }
        "options" | "preview-draft" => {
            let entry = typed(payload, state);
            change_draft(state, &entry);
            kit::push(state, if verb == "options" { json!({"screen": "options", "q": ""}) } else { json!({"screen": "preview"}) });
        }
        "option-on" | "option-off" | "option-value" => {
            let mut entry = draft(state);
            match verb.as_str() {
                "option-on" => entry.options.push(id),
                "option-off" => entry.options.retain(|option| name_of(option) != id),
                _ => {
                    let value = kit::entered_line(payload, "value");
                    if value.is_empty() {
                        return Err("Enter a value".into());
                    }
                    entry.options.push(format!("{id}={value}"));
                    kit::pop(state);
                }
            }
            change_draft(state, &entry);
        }
        _ => {}
    }
    show(ctx, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_are_sorted() {
        let entry = |name: &str, runs, created| Entry { name: name.into(), runs, created, ..Entry::default() };
        let mut all = vec![entry("b", 1, 3), entry("A", 1, 1), entry("ж", 5, 2)];
        for (by, expected) in [("name", ["A", "b", "ж"]), ("runs", ["ж", "A", "b"]), ("created", ["b", "ж", "A"]), ("odd", ["A", "b", "ж"])] {
            sort(&mut all, by);
            assert_eq!(all.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(), expected, "{by}");
        }
    }

    #[test]
    fn a_draft_survives_other_screens() {
        let mut state = json!({"nav": [{"screen": "list"}, {"screen": "form", "n": 0, "draft": {"name": "x"}}, {"screen": "options"}]});
        let mut entry = draft(&state);
        entry.options.push("archive".into());
        change_draft(&mut state, &entry);
        assert_eq!((draft(&state).options, &state["nav"][1]["n"], draft(&json!({})).name), (vec!["archive".to_owned()], &json!(1), String::new()));
    }

    #[test]
    fn every_option_is_listed_once() {
        let mut names: Vec<&str> = options::KNOWN.iter().map(|(name, ..)| *name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), options::KNOWN.len());
    }
}
