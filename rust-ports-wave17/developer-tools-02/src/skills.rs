//! Skills: finds, installs and manages skills and plugins of AI agents.
mod cli;
mod inspect;
mod plugins;
mod web;

use crate::shared::{self, ACTION, REFRESH, RUN, SEARCH};
use cli::Cli;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Skills whose text is shown beside the list. A view has a size limit.
const WITH_TEXT: usize = 120;

// ---------------------------------------------------------------- Screens on top of the list

fn push(state: &mut Value, screen: Value) {
    match state["stack"].as_array_mut() {
        Some(stack) => stack.push(screen),
        None => state["stack"] = json!([screen]),
    }
}

fn pop(state: &mut Value) {
    if let Some(stack) = state["stack"].as_array_mut() {
        stack.pop();
    }
}

fn top(state: &Value) -> Option<&Value> {
    state["stack"].as_array()?.last()
}

// ---------------------------------------------------------------- Small texts

fn count_text(count: u64) -> String {
    let short = |unit: u64, letter: &str| format!("{}.{}{letter}", count / unit, count % unit / (unit / 10));
    match count {
        0..=999 => count.to_string(),
        1_000..=999_999 => short(1_000, "K"),
        1_000_000..=999_999_999 => short(1_000_000, "M"),
        _ => short(1_000_000_000, "B"),
    }
}

fn age(date: &str) -> Option<String> {
    let past = chrono::Utc::now().signed_duration_since(chrono::DateTime::parse_from_rfc3339(date).ok()?);
    let (minutes, hours, days) = (past.num_minutes(), past.num_hours(), past.num_days());
    let (count, unit) = match days {
        365.. => (days / 365, "year"),
        30.. => (days / 30, "month"),
        1.. => (days, "day"),
        _ if hours > 0 => (hours, "hour"),
        _ if minutes > 0 => (minutes, "minute"),
        _ => return Some("just now".into()),
    };
    Some(format!("{} ago", shared::plural(usize::try_from(count).ok()?, unit)))
}

fn day(date: &str) -> Option<String> {
    chrono::DateTime::parse_from_rfc3339(date).ok().map(|date| date.format("%b %-d, %Y").to_string())
}

fn and_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

fn token(payload: &Value) -> &str {
    shared::setting(payload, "githubToken")
}

/// One label, or nothing for an empty text.
fn label(kind: &str, title: &str, text: &str) -> Option<Value> {
    (!text.trim().is_empty()).then(|| shared::label(kind, title, &shared::glimpse(text, 500)))
}

/// Joins the groups with a line between them.
fn metadata(kind: &str, groups: Vec<Vec<Option<Value>>>) -> Value {
    let mut rows: Vec<Value> = vec![];
    for group in groups {
        let group: Vec<Value> = group.into_iter().flatten().collect();
        if !group.is_empty() && !rows.is_empty() {
            rows.push(ui::node(&format!("{kind}.Metadata.Separator"), json!({}), vec![]));
        }
        rows.extend(group);
    }
    ui::node(&format!("{kind}.Metadata"), json!({}), rows)
}

// ---------------------------------------------------------------- Search

async fn search(state: &mut Value) {
    let typed = ui::text(state, "typed").trim().to_owned();
    state["results"] = Value::Null;
    state["error"] = Value::Null;
    if typed.chars().count() < 2 {
        return;
    }
    match web::search(&typed).await {
        Ok(rows) => state["results"] = json!(rows),
        Err(reason) => state["error"] = json!(reason),
    }
}

/// `None` if the skill is not installed, else its source, which may be unknown.
fn installed(skill: &Value) -> Option<String> {
    cli::installed_from(ui::text(skill, "skillId"), &cli::lock())
}

fn skill_actions(view: &mut View, skill: &Value) -> Vec<String> {
    let (source, id) = (ui::text(skill, "source"), ui::text(skill, "skillId"));
    let mut ids = vec![];
    if cli::safe_argument(&format!("{source}@{id}")) {
        let other = installed(skill).is_some_and(|from| from != source);
        ids.push(view.action(if other { "Replace Installed Skill" } else { "Install Skill" }, "install", skill.clone()));
        ids.push(view.action("Copy Install Command", "copy", format!("npx skills add {source}@{id}")));
        shared::shortcut(view, &["cmd", "shift"], "i");
    }
    ids.push(view.action("Copy Skill Contents", "contents", skill.clone()));
    ids.push(view.action("Open on skills.sh", "open", web::page(skill)));
    shared::shortcut(view, &["cmd"], "o");
    ids.extend(web::repository(source).map(|link| view.action("Open Repository", "open", link)));
    ids
}

fn search_list(state: &mut Value) -> Value {
    let mut view = View::default();
    let typed = ui::text(state, "typed").trim().to_owned();
    let wanted = ui::text(state, "owner").to_owned();
    let rows = state["results"].as_array().cloned().unwrap_or_default();
    let owner = |row: &Value| ui::text(row, "source").split('/').next().unwrap_or_default().to_owned();
    let mut owners: Vec<(String, usize)> = vec![];
    for row in &rows {
        let name = owner(row);
        match owners.iter_mut().find(|(known, _)| *known == name) {
            Some((_, count)) => *count += 1,
            None => owners.push((name, 1)),
        }
    }
    // A filter from an earlier search would hide everything.
    let wanted = if owners.iter().any(|(name, _)| *name == wanted) { wanted } else { String::new() };
    let titles: Vec<(String, String)> = owners.iter().map(|(name, count)| (name.clone(), format!("{name} ({count})"))).collect();
    let options = [("", "All Owners")].into_iter().chain(titles.iter().map(|(name, title)| (name.as_str(), title.as_str())));
    let accessory = view.dropdown("Filter by Owner", &wanted, "owner", options);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    shared::shortcut(&mut view, &["cmd"], "r");
    let error = ui::text(state, "error").to_owned();
    let child = if !error.is_empty() {
        ui::empty("List.EmptyView", "The search did not work", &error, &[refresh])
    } else if state["results"].is_null() {
        ui::empty("List.EmptyView", "Search Skills", "Type at least 2 characters to search skills.sh.", &[])
    } else if rows.is_empty() {
        ui::empty("List.EmptyView", "No Results", &format!("There is no skill for \"{}\". Try other words.", shared::glimpse(&typed, 100)), &[refresh])
    } else {
        let lock = cli::lock();
        let shown: Vec<Value> = rows
            .iter()
            .filter(|row| wanted.is_empty() || owner(row) == wanted)
            .map(|skill| {
                let (source, id) = (ui::text(skill, "source"), ui::text(skill, "skillId"));
                let mut ids = vec![view.action("View Details", "details", skill.clone())];
                ids.extend(skill_actions(&mut view, skill));
                ids.push(refresh.clone());
                let mut row = ui::list_item(&format!("{source}/{id}"), &ui::clean_line(ui::text(skill, "name"), 200), &ui::clean_line(source, 200), None, ids);
                let mut accessories = vec![json!({"icon": "Download", "text": count_text(skill["installs"].as_u64().unwrap_or_default()), "tooltip": "Installs"})];
                match cli::installed_from(id, &lock) {
                    Some(from) if from == source => accessories.insert(0, json!({"tag": {"value": "Installed", "color": "raycast-green"}})),
                    Some(_) => accessories.insert(0, json!({"tag": {"value": "Other source", "color": "raycast-orange"}, "tooltip": "A skill of this name is installed from another source"})),
                    None => {}
                }
                row["props"]["accessories"] = json!(accessories);
                row["props"]["icon"] = shared::icon("Hammer", "raycast-blue");
                row
            })
            .collect();
        ui::section(&format!("Results for \"{}\"", shared::glimpse(&typed, 100)), shown)
    };
    let props = json!({"filtering": false, "__hasServerSearch": true, "searchBarPlaceholder": "Search skills"});
    let mut root = ui::node("List", props, vec![child]);
    root["props"]["searchBarAccessory"] = accessory;
    shared::finish(view, state, "Search Skills", root)
}

fn audit_rows(kind: &str, audits: &Value) -> Vec<Option<Value>> {
    let rows = audits["rows"].as_array().cloned().unwrap_or_default();
    if rows.is_empty() {
        let text = if audits["state"] == "pending" { "Not audited yet" } else { "Could not be loaded" };
        return vec![label(kind, "Security Audits", text)];
    }
    let word = |status: &str| match status {
        "pass" => "Pass",
        "warn" => "Warning",
        "fail" => "Fail",
        _ => "Unknown",
    };
    rows.iter().map(|row| label(kind, &format!("{} Audit", ui::text(row, "label")), word(ui::text(row, "status")))).collect()
}

/// The page of a skill on the web.
fn detail(state: &mut Value, screen: &Value) -> Value {
    const KIND: &str = "Detail";
    let mut view = View::default();
    let (skill, about) = (&screen["skill"], &screen["about"]);
    let (name, source, id) = (ui::text(skill, "name").to_owned(), ui::text(skill, "source"), ui::text(skill, "skillId"));
    let back = view.callback("back", Value::Null);
    let mut ids = skill_actions(&mut view, skill);
    for row in about["audits"]["rows"].as_array().into_iter().flatten() {
        ids.push(view.action(&format!("Open {} Audit", ui::text(row, "label")), "open", ui::text(row, "url")));
    }
    ids.push(view.action("Refresh", "refresh", Value::Null));
    shared::shortcut(&mut view, &["cmd"], "r");
    let (head, stats) = (&about["head"], &about["stats"]);
    let body = ui::text(head, "body");
    let markdown = if body.is_empty() {
        format!("# {}\n\nThe text of this skill could not be loaded. Open its page, or refresh.", ui::escape_markdown(&name))
    } else {
        body.to_owned()
    };
    let from = installed(skill);
    let state_text = match &from {
        None => "",
        Some(from) if from == source => "Installed",
        Some(_) => "Installed from another source",
    };
    let stars = if stats["limited"] == true { "GitHub limits requests at the moment".into() } else { stats["stars"].as_u64().map(count_text).unwrap_or_default() };
    let groups = vec![
        vec![label(KIND, "Installation", state_text), label(KIND, "Installed Source", from.as_deref().filter(|from| *from != source).unwrap_or_default())],
        vec![
            label(KIND, "Description", ui::text(head, "description")),
            label(KIND, "License", ui::text(head, "license")),
            label(KIND, "Compatibility", ui::text(head, "compatibility")),
            label(KIND, "Allowed Tools", &shared::strings(&head["tools"]).join(", ")),
        ],
        vec![
            label(KIND, "Installs", &skill["installs"].as_u64().filter(|count| *count > 0).map(count_text).unwrap_or_default()),
            label(KIND, "GitHub Stars", &stars),
            label(KIND, "Last Change", &age(ui::text(stats, "pushed")).unwrap_or_default()),
            label(KIND, "Source", source),
        ],
        audit_rows(KIND, &about["audits"]),
        vec![label(KIND, "Install Command", &format!("npx skills add {source}@{id}"))],
    ];
    let mut root = ui::node("Detail", json!({"navigationTitle": name, "backActionId": back, "markdown": markdown, "actionIds": ids}), vec![]);
    root["metadata"] = metadata(KIND, groups);
    shared::finish(view, state, &name, root)
}

// ---------------------------------------------------------------- Install

/// Opens the form with the agents to choose.
async fn open_install(payload: &Value, state: &mut Value, skill: Value) {
    let mut agents = cli::agent_names();
    let mut have = vec![];
    // The names are known without the program, so its failure only hides what is installed.
    if let Ok(cli) = Cli::find(payload) {
        let limit = std::time::Duration::from_secs(20);
        if let Ok(Ok(rows)) = tokio::time::timeout(limit, cli.list()).await {
            for row in &rows {
                let own = shared::strings(&row["agents"]);
                if row["name"] == skill["skillId"] {
                    have.clone_from(&own);
                }
                agents.extend(own);
            }
        }
    }
    agents.sort_by_key(|name| name.to_lowercase());
    agents.dedup();
    push(state, json!({"screen": "install", "skill": skill, "agents": agents, "have": have}));
}

fn install_form(payload: &Value, state: &mut Value, screen: &Value) -> Value {
    let mut view = View::default();
    let (skill, agents, have) = (&screen["skill"], shared::strings(&screen["agents"]), shared::strings(&screen["have"]));
    let (name, source) = (shared::glimpse(ui::text(skill, "name"), 100), ui::text(skill, "source"));
    let from = installed(skill).filter(|from| from != source);
    let back = view.callback("back", Value::Null);
    let title = if from.is_some() { "Replace Installed Skill" } else { "Install Skill" };
    let submit = view.submit(title, "add", Value::Null);
    let mut fields = vec![shared::description("", &format!("Choose the agents that get \"{name}\"."))];
    if let Some(from) = &from {
        let from = if from.is_empty() { "an unknown source" } else { from };
        fields.push(shared::description("", &format!("A skill of this name is installed from {from}. It is replaced by the one from {source}.")));
    }
    if !have.is_empty() {
        fields.push(shared::description("Installed for", &and_list(&have)));
    }
    let chosen: Vec<String> = shared::setting(payload, "defaultAgents").split(',').map(|name| name.trim().to_lowercase()).collect();
    fields.push(shared::checkbox("all", "", "All agents", false));
    fields.push(ui::node("Form.Separator", json!({}), vec![]));
    let rows = agents.iter().enumerate().filter(|(_, agent)| !have.contains(agent));
    fields.extend(rows.map(|(at, agent)| shared::checkbox(&format!("agent-{at}"), "", agent, chosen.contains(&agent.to_lowercase()))));
    let root = ui::node("Form", json!({"navigationTitle": format!("{title}: {name}"), "backActionId": back, "actionIds": [submit]}), fields);
    shared::finish(view, state, title, root)
}

/// The question before an install, which says what the audits have found.
fn question(name: &str, audits: &Value, agents: &[String], replaces: bool) -> (String, String, String) {
    let failed: Vec<String> = audits["rows"].as_array().into_iter().flatten().filter(|row| row["status"] == "fail").map(|row| ui::text(row, "label").to_owned()).collect();
    let verb = if replaces { "Replace" } else { "Install" };
    let (tail, warning) = match ui::text(audits, "state") {
        _ if !failed.is_empty() => (" despite failed security audits", format!("The security audits by {} failed for this skill. Read its text first.", and_list(&failed))),
        "available" => ("", String::new()),
        "pending" => (" without security audits", "Nobody has audited this skill yet, so its safety is not known. Read its text first.".into()),
        _ => (" without checked security audits", "The security audits of this skill could not be loaded. Read its text first.".into()),
    };
    let target = if agents.len() > 3 { format!("{} agents", agents.len()) } else { and_list(agents) };
    let work = format!("It is {} for {target}.", if replaces { "replaced" } else { "installed" });
    let button = if tail.is_empty() { verb.to_owned() } else { format!("{verb} Anyway") };
    (format!("{verb} \"{name}\"{tail}?"), [warning, work].iter().filter(|text| !text.is_empty()).cloned().collect::<Vec<_>>().join("\n\n"), button)
}

async fn install(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let screen = top(state).filter(|screen| screen["screen"] == "install").cloned().ok_or("Open the skill again")?;
    let (skill, have) = (&screen["skill"], shared::strings(&screen["have"]));
    let source = ui::text(skill, "source");
    let replaces = installed(skill).is_some_and(|from| from != source);
    let sent = &payload["formValues"];
    let marked = |at: usize, agent: &String| if have.contains(agent) { replaces } else { sent["all"] == true || sent[format!("agent-{at}")] == true };
    let agents: Vec<String> = shared::strings(&screen["agents"]).into_iter().enumerate().filter(|(at, agent)| marked(*at, agent)).map(|(_, agent)| agent).collect();
    if agents.is_empty() {
        return Err("Choose at least one agent".into());
    }
    let cli = Cli::find(payload)?;
    let audits = web::audits(skill).await;
    let (title, message, button) = question(&shared::glimpse(ui::text(skill, "name"), 100), &audits, &agents, replaces);
    if !shared::confirm(ctx, &title, &format!("{message}\n\nSource: {source}"), &button).await? {
        return Ok(sdk::unchanged());
    }
    cli.add(source, ui::text(skill, "skillId"), &agents).await?;
    pop(state);
    Ok(shared::with_notice(draw(payload, state), "Skill installed", true))
}

// ---------------------------------------------------------------- Installed skills

async fn load_installed(payload: &Value, state: &mut Value) {
    let result = async {
        let cli = Cli::find(payload)?;
        let lock = shared::compute(cli::lock).await?;
        let (rows, outdated) = tokio::join!(cli.list(), web::outdated(&lock, token(payload)));
        let rows = rows?;
        shared::compute(move || {
            let mut rows: Vec<Value> = rows.into_iter().map(|row| cli::described(row, &lock)).collect();
            for (at, row) in rows.iter_mut().enumerate() {
                let update = row["managed"] == true && outdated.contains(ui::text(row, "name"));
                if let Some(row) = row.as_object_mut() {
                    row.insert("update".into(), json!(update));
                    if at >= WITH_TEXT {
                        row.remove("body");
                    }
                }
            }
            rows
        })
        .await
    };
    match result.await {
        Ok(rows) => {
            state["skills"] = json!(rows);
            state["error"] = Value::Null;
        }
        Err(reason) => {
            state["skills"] = Value::Null;
            state["error"] = json!(reason);
        }
    }
}

fn installed_row(view: &mut View, skill: &Value, beside: bool) -> Value {
    const KIND: &str = "List.Item.Detail";
    let name = ui::text(skill, "name");
    let (source, path, link) = (ui::text(skill, "source"), ui::text(skill, "path"), ui::text(skill, "sourceUrl"));
    let agents = shared::strings(&skill["agents"]);
    let (managed, local, update) = (skill["managed"] == true, skill["sourceType"] == "local", skill["update"] == true);
    let mut ids = vec![view.action("Show in File Manager", "reveal", path)];
    // skills.sh lists the main version only.
    if skill["sourceType"] == "github" && skill["ref"].is_null() {
        let remote = json!({"source": source, "skillId": name, "name": name, "installs": 0});
        ids.push(view.action("View Online Details and Audits", "details", remote.clone()));
        ids.push(view.action("Open on skills.sh", "open", web::page(&remote)));
        shared::shortcut(view, &["cmd"], "o");
    }
    if !link.is_empty() {
        ids.push(view.action("Open Repository", "open", link));
    }
    ids.push(view.action("Copy Skill Contents", "file", path));
    ids.push(view.action("Copy Skill Name", "copy", name));
    ids.push(view.action("Copy Install Path", "copy", path));
    if !link.is_empty() {
        ids.push(view.action("Copy Source URL", "copy", link));
    }
    if !shared::strings(&skill["removable"]).is_empty() {
        ids.push(view.action("Remove Skill", "remove", json!({"name": name, "agents": agents, "removable": skill["removable"]})));
        shared::shortcut(view, &["ctrl"], "x");
    }
    ids.push(view.action(if beside { "Hide Detail Panel" } else { "Show Detail Panel" }, "panel", Value::Null));
    shared::shortcut(view, &["cmd"], "d");
    ids.push(view.action("Refresh Installed Skills", "refresh", Value::Null));
    shared::shortcut(view, &["cmd"], "r");
    let mut row = ui::list_item(&format!("skill-{name}"), &ui::clean_line(name, 200), if beside { "" } else { source }, None, ids);
    row["props"]["icon"] = shared::icon("Hammer", if update { "raycast-orange" } else { "raycast-purple" });
    row["props"]["keywords"] = json!([agents.join(" "), source]);
    if !beside {
        let mut accessories = vec![json!({"icon": "ComputerChip", "text": agents.len().to_string(), "tooltip": agents.join(", ")})];
        if update {
            accessories.insert(0, json!({"tag": {"value": "Update available", "color": "raycast-orange"}}));
        }
        row["props"]["accessories"] = json!(accessories);
        return row;
    }
    let body = ui::text(skill, "body");
    let markdown = if body.is_empty() { format!("# {}\n\nThis skill has no text to show here.", ui::escape_markdown(name)) } else { body.to_owned() };
    let managed_by = if managed {
        "Skills program"
    } else if local {
        "Local source, read only"
    } else {
        "By hand or by another program"
    };
    let groups = vec![
        vec![label(KIND, "Status", if update { "Update available" } else { "" })],
        vec![label(KIND, "Description", ui::text(skill, "description")), label(KIND, "License", ui::text(skill, "license"))],
        vec![
            label(KIND, "Managed", managed_by),
            label(KIND, "Source", source),
            label(KIND, "Installed", &day(ui::text(skill, "installedAt")).unwrap_or_default()),
            label(KIND, "Updated", &day(ui::text(skill, "updatedAt")).unwrap_or_default()),
            label(KIND, "Agents", &agents.join(", ")),
            label(KIND, "Path", path),
        ],
    ];
    let mut panel = ui::node(KIND, json!({"markdown": markdown}), vec![]);
    panel["metadata"] = metadata(KIND, groups);
    if let Some(children) = row["children"].as_array_mut() {
        children.push(panel);
    }
    row
}

fn installed_list(state: &mut Value) -> Value {
    const TITLE: &str = "Manage Skills";
    let mut view = View::default();
    let error = ui::text(state, "error").to_owned();
    if !error.is_empty() {
        let ids = [view.action("Refresh", "refresh", Value::Null), view.action("Open Settings", "settings", Value::Null)];
        let empty = ui::empty("List.EmptyView", "The installed skills could not be loaded", &error, &ids);
        return shared::finish(view, state, TITLE, ui::node("List", json!({"navigationTitle": TITLE}), vec![empty]));
    }
    let skills = state["skills"].as_array().cloned().unwrap_or_default();
    let mut agents: Vec<(String, usize)> = vec![];
    for agent in skills.iter().flat_map(|skill| shared::strings(&skill["agents"])) {
        match agents.iter_mut().find(|(known, _)| *known == agent) {
            Some((_, count)) => *count += 1,
            None => agents.push((agent, 1)),
        }
    }
    agents.sort();
    let wanted = ui::text(state, "agent").to_owned();
    let wanted = if agents.iter().any(|(name, _)| *name == wanted) { wanted } else { String::new() };
    let titles: Vec<(String, String)> = agents.iter().map(|(name, count)| (name.clone(), format!("{name} ({count})"))).collect();
    let all = format!("All Agents ({})", skills.len());
    let options = [("", all.as_str())].into_iter().chain(titles.iter().map(|(name, title)| (name.as_str(), title.as_str())));
    let accessory = view.dropdown("Filter by Agent", &wanted, "agent", options);
    let beside = state["narrow"] != true;
    let shown: Vec<&Value> = skills.iter().filter(|skill| wanted.is_empty() || shared::strings(&skill["agents"]).contains(&wanted)).take(400).collect();
    let mut children = vec![];
    for (title, own) in [("Updates Available", 0), ("Installed by the Skills Program", 1), ("Local or from Elsewhere", 2)] {
        let group = |skill: &Value| if skill["update"] == true { 0 } else if skill["managed"] == true { 1 } else { 2 };
        let rows: Vec<Value> = shown.iter().filter(|skill| group(skill) == own).map(|skill| installed_row(&mut view, skill, beside)).collect();
        if !rows.is_empty() {
            children.push(ui::section(title, rows));
        }
    }
    let empty = children.is_empty();
    if empty {
        let refresh = view.action("Refresh Installed Skills", "refresh", Value::Null);
        children.push(ui::empty("List.EmptyView", "No Installed Skills", "The Skills program knows no skills on this computer.", &[refresh]));
    }
    let props = json!({"navigationTitle": TITLE, "searchBarPlaceholder": "Search installed skills", "filtering": true, "isShowingDetail": beside && !empty});
    let mut root = ui::node("List", props, children);
    root["props"]["searchBarAccessory"] = accessory;
    shared::finish(view, state, TITLE, root)
}

fn remove_form(state: &mut Value, screen: &Value) -> Value {
    let mut view = View::default();
    let name = shared::glimpse(ui::text(screen, "name"), 100);
    let (back, submit) = (view.callback("back", Value::Null), view.submit("Remove Skill", "take", Value::Null));
    let mut fields = vec![shared::description("", &format!("Choose the agents that lose \"{name}\"."))];
    fields.extend(shared::strings(&screen["removable"]).iter().enumerate().map(|(at, agent)| shared::checkbox(&format!("agent-{at}"), "", agent, false)));
    let title = "Remove Skill";
    let root = ui::node("Form", json!({"navigationTitle": title, "backActionId": back, "actionIds": [submit]}), fields);
    shared::finish(view, state, title, root)
}

/// `about` has the name, all agents and the ones the skill can be removed from.
async fn remove(ctx: &ExtensionContext, payload: &Value, state: &mut Value, about: &Value, chosen: &[String]) -> CoreResult {
    let name = ui::text(about, "name");
    if chosen.is_empty() {
        return Err("Choose at least one agent".into());
    }
    let cli = Cli::find(payload)?;
    let title = format!("Remove \"{}\"?", shared::glimpse(name, 100));
    if !shared::confirm(ctx, &title, &format!("It is removed for {}.", and_list(chosen)), "Remove").await? {
        return Ok(sdk::unchanged());
    }
    cli.remove(name, chosen).await?;
    if top(state).is_some_and(|screen| screen["screen"] == "remove") {
        pop(state);
    }
    load_installed(payload, state).await;
    Ok(shared::with_notice(draw(payload, state), "Skill removed", true))
}

// ---------------------------------------------------------------- Package

fn package_form(state: &mut Value) -> Value {
    const TITLE: &str = "Inspect Agent Package";
    let mut view = View::default();
    let submit = view.submit("Inspect Package", "inspect", Value::Null);
    let fields = vec![
        shared::field("Form.TextField", "path", "Package Folder", ui::text(state, "path"), "~/path/to/skill-or-plugin"),
        shared::description("", "The folder of a skill or plugin on this computer. It is only read, never installed or run."),
    ];
    shared::finish(view, state, TITLE, ui::node("Form", json!({"navigationTitle": TITLE, "actionIds": [submit]}), fields))
}

async fn package_report(state: &mut Value) -> Value {
    const TITLE: &str = "Package Report";
    let mut view = View::default();
    let path = ui::text(state, "path").to_owned();
    let typed = path.clone();
    let result = shared::compute(move || inspect::inspect(&typed).map(|report| (inspect::shown(&report.root), report.markdown()))).await;
    let (folder, markdown) = match result.and_then(|result| result) {
        Ok((folder, markdown)) => (folder, ui::bounded(&markdown, 400_000)),
        Err(reason) => (path, format!("# The package could not be inspected\n\n{}", ui::escape_markdown(&reason))),
    };
    let ids = [view.action("Inspect Again", "again", Value::Null), view.action("Copy Package Path", "copy", folder)];
    let back = view.callback("back", Value::Null);
    let root = ui::node("Detail", json!({"navigationTitle": TITLE, "backActionId": back, "markdown": markdown, "actionIds": ids}), vec![]);
    shared::finish(view, state, TITLE, root)
}

async fn package(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            *state = json!({"path": ""});
            Ok(package_form(state))
        }
        REFRESH if state["open"] == true => Ok(package_report(state).await),
        REFRESH => Ok(package_form(state)),
        ACTION => match ui::route(state, payload).unwrap_or_default() {
            (verb, _) if verb == "inspect" => {
                state["path"] = json!(ui::text(&payload["formValues"], "path").trim());
                state["open"] = json!(true);
                Ok(package_report(state).await)
            }
            (verb, _) if verb == "again" => Ok(package_report(state).await),
            (verb, data) if verb == "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied to the clipboard").await,
            _ => {
                state["open"] = json!(false);
                Ok(package_form(state))
            }
        },
        _ => Ok(sdk::unchanged()),
    }
}

// ---------------------------------------------------------------- Both lists

fn draw(payload: &Value, state: &mut Value) -> Value {
    let screen = top(state).cloned().unwrap_or_default();
    match ui::text(&screen, "screen") {
        "detail" => detail(state, &screen),
        "install" => install_form(payload, state, &screen),
        "remove" => remove_form(state, &screen),
        _ if state["manage"] == true => installed_list(state),
        _ => search_list(state),
    }
}

async fn refresh(payload: &Value, state: &mut Value) {
    if let Some(skill) = top(state).filter(|screen| screen["screen"] == "detail").map(|screen| screen["skill"].clone()) {
        let about = web::about(&skill, token(payload)).await;
        pop(state);
        push(state, json!({"screen": "detail", "skill": skill, "about": about}));
    } else if top(state).is_none() && state["manage"] == true {
        load_installed(payload, state).await;
    } else if top(state).is_none() {
        search(state).await;
    }
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "refresh" => refresh(payload, state).await,
        "back" => pop(state),
        "owner" | "agent" => state[&verb] = json!(ui::text(&payload["formValues"], "value")),
        "panel" => state["narrow"] = json!(state["narrow"] != true),
        "details" => {
            let about = web::about(&data, token(payload)).await;
            push(state, json!({"screen": "detail", "skill": data, "about": about}));
        }
        "install" => open_install(payload, state, data).await,
        "add" => return install(ctx, payload, state).await,
        "remove" => {
            let agents = shared::strings(&data["removable"]);
            if agents.len() == 1 {
                return remove(ctx, payload, state, &data, &agents).await;
            }
            push(state, json!({"screen": "remove", "name": data["name"], "removable": agents}));
        }
        "take" => {
            let screen = top(state).cloned().unwrap_or_default();
            let marked = |(at, _): &(usize, String)| payload["formValues"][format!("agent-{at}")] == true;
            let agents: Vec<String> = shared::strings(&screen["removable"]).into_iter().enumerate().filter(marked).map(|(_, agent)| agent).collect();
            return remove(ctx, payload, state, &screen, &agents).await;
        }
        "contents" => {
            let content = web::content(&data, token(payload)).await.ok_or("The text of this skill could not be loaded. Try again in a moment.")?;
            return ui::copy_text(ctx, &content, "Copied to the clipboard").await;
        }
        "file" => {
            let path = std::path::Path::new(text).join("SKILL.md");
            let content = tokio::fs::read_to_string(path).await.map_err(|_| "This skill has no readable SKILL.md")?;
            return ui::copy_text(ctx, &content, "Copied to the clipboard").await;
        }
        "copy" => return ui::copy_text(ctx, text, "Copied to the clipboard").await,
        "open" => return ui::open_url(ctx, text).await,
        "settings" => return shared::open_settings(ctx).await,
        "reveal" => {
            ctx.host("host.shell.reveal", json!({"path": text})).await?;
            return Ok(sdk::unchanged());
        }
        _ => {}
    }
    Ok(draw(payload, state))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "manage-plugins" => return plugins::handle(ctx, op, payload, state).await,
        "inspect-agent-package" => return package(ctx, op, payload, state).await,
        _ => {}
    }
    match op {
        RUN => {
            let manage = command == "manage-skills";
            *state = json!({"stack": [], "manage": manage, "typed": ui::text(payload, "searchText")});
            refresh(payload, state).await;
            Ok(draw(payload, state))
        }
        SEARCH if state["manage"] != true && top(state).is_none() => {
            state["typed"] = json!(ui::text(payload, "searchText"));
            search(state).await;
            Ok(draw(payload, state))
        }
        REFRESH => {
            refresh(payload, state).await;
            Ok(draw(payload, state))
        }
        ACTION => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_dates_are_short() {
        assert_eq!([0, 999, 1_000, 15_360, 999_999, 2_500_000, 3_000_000_000].map(count_text), ["0", "999", "1.0K", "15.3K", "999.9K", "2.5M", "3.0B"]);
        let ago = |days: i64| age(&(chrono::Utc::now() - chrono::Duration::days(days)).to_rfc3339()).unwrap();
        assert_eq!([0, 1, 45, 800].map(ago), ["just now", "1 day ago", "1 month ago", "2 years ago"]);
        assert_eq!((age("soon"), day("2026-01-05T10:00:00Z").as_deref()), (None, Some("Jan 5, 2026")));
    }

    #[test]
    fn the_question_names_the_risk() {
        let agents = ["Codex".to_owned(), "Cursor".to_owned()];
        let ask = |audits: Value, replaces: bool| question("x", &audits, &agents, replaces);
        let (title, message, button) = ask(json!({"state": "available", "rows": [{"label": "Snyk", "status": "pass"}]}), false);
        assert_eq!((title.as_str(), message.as_str(), button.as_str()), ("Install \"x\"?", "It is installed for Codex and Cursor.", "Install"));
        let (title, message, button) = ask(json!({"state": "available", "rows": [{"label": "Snyk", "status": "fail"}]}), true);
        assert!(title.contains("failed") && message.contains("Snyk") && button == "Replace Anyway");
        assert_eq!(ask(json!({"state": "pending", "rows": []}), false).2, "Install Anyway");
        assert_eq!(ask(Value::Null, false).2, "Install Anyway");
    }
}
