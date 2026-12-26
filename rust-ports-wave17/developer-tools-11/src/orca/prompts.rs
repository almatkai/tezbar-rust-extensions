//! Saved prompts: each starts an agent in a project of Orca, or goes to one that runs already.
use super::agents::{agent_name, AGENTS};
use super::cli::{call, change, folder};
use crate::kit::{self, array, entry, line, note, tag, text, After, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};

const STORE: &str = "prompts";
/// What was chosen in the form the last time.
const CHOSEN: &str = "prompt-form";
const EXTRAS: [(&str, &str); 4] = [("ask-clipboard", "Ask, prefilled with the clipboard"), ("ask", "Ask, empty"), ("clipboard", "Clipboard"), ("selection", "Selected text")];

fn latin(c: char) -> Option<&'static str> {
    const LETTERS: [&str; 32] = ["a", "b", "v", "g", "d", "e", "zh", "z", "i", "y", "k", "l", "m", "n", "o", "p", "r", "s", "t", "u", "f", "h", "ts", "ch", "sh", "sch", "", "y", "", "e", "yu", "ya"];
    match c {
        'ё' => Some("e"),
        'а'..='я' => LETTERS.get(c as usize - 'а' as usize).copied(),
        _ => None,
    }
}

/// A name that is safe for a branch and a folder: whole words, at most 40 characters.
fn slug(raw: &str) -> String {
    let mut plain = String::new();
    for c in raw.to_lowercase().chars() {
        match latin(c) {
            Some(letters) => plain.push_str(letters),
            None => plain.push(if c.is_ascii_alphanumeric() { c } else { '-' }),
        }
    }
    let mut name = String::new();
    for word in plain.split('-').filter(|word| !word.is_empty()) {
        if !name.is_empty() && name.len() + 1 + word.len() > 40 {
            break;
        }
        if !name.is_empty() {
            name.push('-');
        }
        name.push_str(word);
    }
    name.truncate(40);
    name
}

fn tree_name(prompt: &Value) -> String {
    let given = slug(text(prompt, "treeName"));
    let name = if given.is_empty() { slug(text(prompt, "prompt")) } else { given };
    if name.is_empty() { "prompt".into() } else { name }
}

/// Every repository with its main folder.
fn projects(repos: &Value, worktrees: &Value) -> Vec<Value> {
    let main = |id: &str| array(&worktrees["worktrees"]).iter().rfind(|tree| tree["isMainWorktree"] == true && text(tree, "repoId") == id).map(|tree| text(tree, "path"));
    let known = array(&repos["repos"]).iter().filter(|repo| !text(repo, "id").is_empty());
    known
        .map(|repo| {
            let (id, path, name) = (text(repo, "id"), text(repo, "path"), text(repo, "displayName"));
            json!({"id": id, "name": line(if name.is_empty() { folder(path) } else { name }), "path": main(id).unwrap_or(path)})
        })
        .collect()
}

/// The agent in this folder that said something last and can take a prompt.
fn running<'a>(terminals: &'a Value, path: &str) -> Option<&'a str> {
    let fits = |row: &&Value| text(row, "worktreePath") == path && !text(row, "agentIdentity").is_empty() && row["connected"] != false && row["orphaned"] != true && row["writable"] != false;
    array(&terminals["terminals"]).iter().filter(fits).max_by_key(|row| row["lastOutputAt"].as_i64()).map(|row| text(row, "handle"))
}

pub async fn load(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    if screen["view"] == "prompts" {
        let kept = sdk::read_store(ctx, STORE).await?;
        screen["rows"] = array(&kept["prompts"]).to_vec().into();
        if !array(&screen["rows"]).is_empty() || !screen["no"].is_null() {
            return Ok(());
        }
        // There is nothing to run yet.
        *screen = json!({"view": "prompt", "then": "prompts", "extra": screen["extra"]});
    }
    if screen["view"] == "prompt" && screen["projects"].is_null() {
        let (repos, worktrees) = tokio::join!(call(payload, &["repo", "list"]), call(payload, &["worktree", "list", "--limit", "200"]));
        let found = projects(&repos?, &worktrees?);
        if found.is_empty() {
            return Err(Fault::titled("No Projects", "Add a project in Orca first.").with("Open Orca", "app", Value::Null));
        }
        screen["projects"] = found.into();
        screen["chosen"] = kit::remembered(ctx, CHOSEN).await;
    }
    Ok(())
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    match text(screen, "view") {
        "prompt" => form(screen, view),
        "extra" => {
            let prompt = &screen["prompt"];
            let fields = vec![
                kit::field("TextArea", "extra", "Extra Text", screen, screen["prefill"].clone(), json!({"placeholder": "Added below the prompt"})),
                kit::describe("Prompt", &kit::plain(text(prompt, "prompt"), 2000)),
            ];
            Page::new(text(prompt, "name"), kit::form(fields, vec![view.submit("Run Prompt", "start-extra", Value::Null)]))
        }
        _ => list(screen, view),
    }
}

fn form(screen: &Value, view: &mut View) -> Page {
    let (projects, chosen) = (array(&screen["projects"]), &screen["chosen"]);
    let projects: Vec<Value> = projects.iter().map(|project| json!([project["id"], project["name"]])).collect();
    let agents: Vec<Value> = AGENTS.iter().map(|(id, name)| json!([id, name])).collect();
    let extras: Vec<Value> = EXTRAS.iter().map(|(id, name)| json!([id, name])).collect();
    // A choice of the last time that is still on offer.
    let pick = |key: &str, options: &[Value], or: usize| options.iter().find(|option| option[0] == chosen[key]).or(options.get(or)).map_or(Value::Null, |option| option[0].clone());
    let targets = [json!(["new", "A new agent"]), json!(["last", "The agent already running"])];
    let fields = vec![
        kit::input("name", "Name", screen, "", "Fix the report export"),
        kit::field("Dropdown", "project", "Project", screen, pick("project", &projects, 0), json!({"options": projects})),
        kit::field("Dropdown", "agent", "Agent", screen, pick("agent", &agents, 0), json!({"options": agents})),
        kit::field("Checkbox", "createWorktree", "", screen, json!(chosen["createWorktree"] == true), json!({"label": "Create a worktree for every run"})),
        kit::field("Dropdown", "target", "Run In", screen, pick("target", &targets, 0), json!({"options": targets})),
        kit::input("worktreeName", "Worktree Name", screen, "", "Taken from the prompt"),
        kit::describe("", "Run In counts without a worktree, Worktree Name only with one."),
        kit::field("TextArea", "prompt", "Prompt", screen, json!(""), json!({"placeholder": "What the agent should do…"})),
        kit::field("Checkbox", "askExtra", "", screen, json!(chosen["askExtra"] != false), json!({"label": "Add extra text when run"})),
        kit::field("Dropdown", "extraSource", "Extra Text", screen, pick("extraSource", &extras, 0), json!({"options": extras})),
        kit::describe("", "Saved prompts are listed in the command Run Prompt."),
    ];
    Page::new("Add Prompt", kit::form(fields, vec![view.submit("Save Prompt", "save", Value::Null)]))
}

fn list(screen: &Value, view: &mut View) -> Page {
    let (rows, more) = kit::matching(screen, |row| format!("{} {}", ["name", "agent", "path", "prompt"].map(|key| text(row, key)).join(" "), agent_name(text(row, "agent"))));
    let build = |row: &Value| {
        let mut actions = vec![view.action("Run Prompt", "start", row["id"].clone()), view.action("Add Prompt", "push", json!({"view": "prompt"}))];
        kit::key(view, "n");
        actions.push(kit::copy(view, "Copy Prompt", text(row, "prompt"), "Prompt copied"));
        actions.push(kit::danger(view, "Delete Prompt", "forget", row["id"].clone()));
        let place = if row["tree"] == true { "new worktree" } else if row["last"] == true { "running agent" } else { "" };
        let subtitle = format!("{} · {}", agent_name(text(row, "agent")), folder(text(row, "path")));
        let id = row["id"].to_string();
        Row { id: &id, title: text(row, "name"), subtitle: &subtitle, icon: json!({"source": "💬"}), accessories: vec![note(kit::line(text(row, "prompt")).chars().take(60).collect::<String>()), tag(place, kit::BLUE)], actions }.build()
    };
    let rows: Vec<Value> = rows.into_iter().map(build).collect();
    let ids = [view.action("Add Prompt", "push", json!({"view": "prompt"}))];
    let rows = kit::rows_or(rows, "No Prompts", "No saved prompt matches.", &ids);
    Page::new("Run Prompt", kit::list(rows, kit::searched("Search saved prompts", screen, more)))
}

/// The prompt with the extra text below it. `{clipboard}` and `{selection}` stand for what is there.
async fn composed(ctx: &ExtensionContext, prompt: &str, extra: &str) -> Result<String, Fault> {
    let mut extra = extra.to_owned();
    if extra.contains("{clipboard}") {
        extra = extra.replace("{clipboard}", &kit::clipboard(ctx).await?);
    }
    if extra.contains("{selection}") {
        extra = extra.replace("{selection}", &selection(ctx).await);
    }
    let extra = extra.trim();
    Ok(if extra.is_empty() { prompt.to_owned() } else { format!("{prompt}\n\n{extra}") })
}

/// The text that is selected in the app behind Tezbar, or nothing.
async fn selection(ctx: &ExtensionContext) -> String {
    if ctx.host("host.window.visibility", json!({"visible": false})).await.is_err() {
        return String::new();
    }
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await.unwrap_or_default();
    let _ = ctx.host("host.window.visibility", json!({"visible": true})).await;
    reply.as_str().or(reply["text"].as_str()).unwrap_or_default().to_owned()
}

/// Asks, then starts the agent once. `None` when the answer was no.
async fn run(ctx: &ExtensionContext, payload: &Value, saved: &Value, extra: &str) -> Result<Option<String>, Fault> {
    let prompt = composed(ctx, text(saved, "prompt"), extra).await?;
    let (agent, path) = (text(saved, "agent"), text(saved, "path"));
    let (name, place) = (agent_name(agent), folder(path));
    let tree = tree_name(saved);
    let terminals = if saved["last"] == true && saved["tree"] != true { call(payload, &["terminal", "list", "--limit", "100"]).await? } else { Value::Null };
    let handle = running(&terminals, path);
    let what = match handle {
        _ if saved["tree"] == true => format!("{name} starts in a new worktree “{tree}” of {place}."),
        Some(_) => format!("The agent that runs in {place} gets this prompt."),
        None => format!("{name} starts in {place}."),
    };
    if !kit::confirm(ctx, &format!("Run “{}”?", text(saved, "name")), &format!("{what}\n\n{}", kit::plain(&prompt, 1000)), "Run").await? {
        return Ok(None);
    }
    // Each in one argument, because a text that starts with dashes would be taken for a flag.
    let (asked, typed) = (format!("--prompt={prompt}"), format!("--text={prompt}"));
    let (repo, folder) = (format!("id:{}", text(saved, "repo")), format!("path:{path}"));
    let args = match handle {
        _ if saved["tree"] == true => vec!["worktree", "create", "--repo", &repo, "--name", &tree, "--agent", agent, &asked],
        Some(handle) => vec!["terminal", "send", "--terminal", handle, &typed, "--enter"],
        None => vec!["agent", "launch", "--agent", agent, "--worktree", &folder, &asked],
    };
    change(payload, &args).await?;
    Ok(Some(if handle.is_some() { format!("The prompt went to the agent in {place}.") } else { format!("{name} started in {place}.") }))
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let find = |screen: &Value| array(&screen["rows"]).iter().find(|row| row["id"] == *data).cloned().ok_or_else(Fault::unknown);
    match verb {
        "save" => save(ctx, payload, screen).await,
        "start" => {
            let saved = find(screen)?;
            let given = text(screen, "extra").trim().to_owned();
            let extra = match text(&saved, "extra") {
                _ if !given.is_empty() => given,
                "ask" => return Ok(After::Push(json!({"view": "extra", "prompt": saved, "prefill": ""}))),
                "ask-clipboard" => return Ok(After::Push(json!({"view": "extra", "prompt": saved, "prefill": kit::plain(kit::clipboard(ctx).await?.trim(), 20_000)}))),
                "clipboard" => "{clipboard}".into(),
                "selection" => "{selection}".into(),
                _ => String::new(),
            };
            Ok(run(ctx, payload, &saved, &extra).await?.map_or(After::Stay, |said| After::Said("Prompt Sent".into(), said)))
        }
        "start-extra" => {
            kit::typed(screen, payload, &[]);
            let saved = screen["prompt"].clone();
            Ok(run(ctx, payload, &saved, text(&payload["formValues"], "extra")).await?.map_or(After::Stay, |said| After::Done("Prompt Sent".into(), said)))
        }
        "forget" => {
            let saved = find(screen)?;
            if !kit::confirm(ctx, &format!("Delete “{}”?", text(&saved, "name")), "The saved prompt is removed. Agents that it has started stay.", "Delete").await? {
                return Ok(After::Stay);
            }
            edit(ctx, move |prompts| prompts.retain(|row| row["id"] != saved["id"])).await?;
            Ok(After::Changed("Prompt Deleted".into(), String::new()))
        }
        _ => Err(Fault::unknown()),
    }
}

async fn edit(ctx: &ExtensionContext, change: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), Fault> {
    let change = move |store: &mut Value| {
        let mut prompts = array(&store["prompts"]).to_vec();
        change(&mut prompts);
        *store = json!({"prompts": prompts});
        Ok(())
    };
    Ok(sdk::update_store(ctx, STORE, change).await.map(drop)?)
}

async fn save(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload, &[]);
    let (name, prompt) = (line(entry(payload, "name")), text(&payload["formValues"], "prompt").trim());
    let project = array(&screen["projects"]).iter().find(|project| project["id"] == entry(payload, "project")).cloned();
    let agent = AGENTS.iter().find(|(id, _)| *id == entry(payload, "agent"));
    let mut errors = vec![];
    for (field, missing, message) in [
        ("name", name.is_empty(), "Enter a name"),
        ("project", project.is_none(), "Choose a project"),
        ("agent", agent.is_none(), "Choose an agent"),
        ("prompt", prompt.is_empty(), "Enter what the agent should do"),
    ] {
        if missing {
            errors.push((field.to_owned(), message.to_owned()));
        }
    }
    kit::check(screen, errors)?;
    let (tree, extra, project) = (kit::ticked(payload, "createWorktree"), kit::ticked(payload, "askExtra"), project.unwrap_or_default());
    let saved = json!({
        "id": kit::now(), "name": name, "repo": project["id"], "path": project["path"], "agent": entry(payload, "agent"), "tree": tree,
        "treeName": entry(payload, "worktreeName"), "last": !tree && entry(payload, "target") == "last", "prompt": prompt,
        "extra": if extra { entry(payload, "extraSource") } else { "" },
    });
    let mut chosen = payload["formValues"].clone();
    if let Some(chosen) = chosen.as_object_mut() {
        chosen.retain(|key, _| !matches!(key.as_str(), "name" | "prompt" | "worktreeName"));
    }
    edit(ctx, move |prompts| prompts.insert(0, saved)).await?;
    kit::remember(ctx, CHOSEN, chosen).await?;
    if screen["then"] == "prompts" {
        // The command was opened to run something, and now there is something.
        *screen = json!({"view": "prompts", "local": true, "extra": screen["extra"]});
        return Ok(After::Changed("Prompt Saved".into(), name));
    }
    screen["chosen"] = Value::Null;
    screen["projects"] = Value::Null;
    Ok(After::Done("Prompt Saved".into(), name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktrees_get_safe_names() {
        assert_eq!(slug("Почини экспорт отчёта, щас!"), "pochini-eksport-otcheta-schas");
        assert_eq!(slug("--Fix the report export so that it works with every locale"), "fix-the-report-export-so-that-it-works");
        assert_eq!(slug(&"x".repeat(60)).len(), 40);
        assert_eq!(slug("объём 日本"), "obem");
        assert_eq!(tree_name(&json!({"treeName": " My Tree ", "prompt": "x"})), "my-tree");
        assert_eq!(tree_name(&json!({"treeName": "", "prompt": "日本"})), "prompt");
    }

    #[test]
    fn projects_use_their_main_folder() {
        let repos = json!({"repos": [{"id": "r", "path": "/srv/app"}, {"id": "s", "path": "/srv/web", "displayName": "Веб"}, {"path": "/x"}]});
        let trees = json!({"worktrees": [{"repoId": "r", "path": "/srv/main", "isMainWorktree": true}, {"repoId": "s", "path": "/srv/side"}]});
        assert_eq!(projects(&repos, &trees), [json!({"id": "r", "name": "app", "path": "/srv/main"}), json!({"id": "s", "name": "Веб", "path": "/srv/web"})]);
    }

    #[test]
    fn a_prompt_goes_only_to_an_agent_that_can_take_it() {
        let row = |handle: &str, last: i64, more: Value| {
            let mut row = json!({"handle": handle, "worktreePath": "/srv/app", "agentIdentity": "claude", "lastOutputAt": last});
            for (key, value) in more.as_object().unwrap() {
                row[key] = value.clone();
            }
            row
        };
        let all = json!({"terminals": [
            row("old", 1, json!({})), row("new", 5, json!({})), row("gone", 9, json!({"connected": false})), row("locked", 9, json!({"writable": false})),
            row("lost", 9, json!({"orphaned": true})), row("shell", 9, json!({"agentIdentity": null})), row("other", 9, json!({"worktreePath": "/srv/web"})),
        ]});
        assert_eq!((running(&all, "/srv/app"), running(&all, "/srv/x"), running(&Value::Null, "/srv/app")), (Some("new"), None, None));
    }
}
