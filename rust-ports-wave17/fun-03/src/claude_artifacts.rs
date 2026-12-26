//! Search the artifacts published with Claude Code, and check that they are recorded.
//!
//! Everything is read from files below `~/.claude`; nothing is asked from claude.ai.
mod doctor;
mod hooks;
mod index;
mod transcripts;

use crate::kit::{self, text, After, App, Fault, View, ASIDE};
use chrono::Local;
use hooks::Status;
use index::Index;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const PINS: &str = "pins";
const FILTER: &str = "filter";
/// Stands for no choice of a project.
const ALL: &str = "__all__";
/// More missing artifacts than this are counted but not listed.
const LISTED: usize = 200;

struct Tracker(&'static str);

/// Both galleries on claude.ai; every row offers them.
fn galleries(view: &mut View) -> Vec<String> {
    vec![
        view.action("View Claude Code Artifacts", "open", "https://claude.ai/code/artifacts"),
        view.action("View Claude Artifacts", "open", "https://claude.ai/artifacts"),
    ]
}

fn setup(view: &mut View) -> Vec<String> {
    vec![view.action("Set Up Artifact Tracking", "push", json!({"screen": "setup"})), kit::copy(view, "Copy Setup Prompt", &hooks::prompt(), "Prompt copied")]
}

fn show_settings(view: &mut View) -> String {
    let [path, _] = hooks::settings();
    view.action("Show Settings File", "reveal", path.to_string_lossy())
}

/// What the list says when it has nothing to show.
fn nothing(screen: &Value, view: &mut View) -> Value {
    let path = index::path().to_string_lossy().into_owned();
    let copy_path = |view: &mut View| kit::copy(view, "Copy Index Path", &path, "Path copied");
    let (title, message, mut ids) = match (text(screen, "index"), text(screen, "hook")) {
        ("missing", hook) if hook != "registered" => {
            let mut ids = vec![view.action("View Setup Instructions", "open", hooks::DOCS)];
            ids.extend(setup(view));
            ids.push(copy_path(view));
            ("Artifact Index Not Found", "Install the hook for Claude Code to record artifacts when you publish them.", ids)
        }
        ("broken", _) => {
            let why = kit::copy(view, "Copy Error", &format!("{path}: {}", text(screen, "why")), "Error copied");
            let ids = vec![view.action("Show Index File", "reveal", path.as_str()), why, copy_path(view)];
            ("Artifact Index Unreadable", "The file with your artifacts is there but cannot be read.", ids)
        }
        _ => ("No Artifacts Recorded Yet", "Publish an artifact in Claude Code and it appears here.", vec![view.action("View Setup Instructions", "open", hooks::DOCS)]),
    };
    ids.extend(galleries(view));
    ids.push(kit::refresh(view));
    ui::empty("List.EmptyView", title, message, &ids)
}

fn draw_search(screen: &Value, view: &mut View) -> (String, Value) {
    let rows = kit::array(&screen["rows"]);
    let mut projects: Vec<&str> = rows.iter().map(|row| text(row, "project")).filter(|name| !name.is_empty()).collect();
    projects.sort_by_cached_key(|name| name.to_lowercase());
    projects.dedup();
    // A stored project may be gone; then all are shown.
    let chosen = projects.iter().copied().find(|name| *name == text(screen, "project"));
    let today = Local::now().date_naive();
    let galleries = galleries(view);
    let show_index = view.action("Show Index File", "reveal", index::path().to_string_lossy());
    kit::key(view, &["cmd", "shift"], "i");
    let refresh = kit::refresh(view);
    let (mut pinned, mut others) = (vec![], vec![]);
    for row in rows.iter().filter(|row| chosen.is_none_or(|name| text(row, "project") == name)) {
        let (id, title, url) = (text(row, "id"), text(row, "title"), text(row, "url"));
        let pin = kit::array(&screen["pins"]).iter().any(|known| known == id);
        let mut ids = vec![view.action("Open", "open", url), kit::copy(view, "Copy Link", url, "Link copied")];
        kit::key(view, &["cmd", "shift"], "c");
        ids.push(kit::copy(view, "Copy Title", title, "Title copied"));
        kit::key(view, &["cmd", "shift"], ".");
        if !text(row, "cwd").is_empty() {
            ids.push(view.action("Open Folder", "reveal", text(row, "cwd")));
            kit::key(view, &["cmd"], "o");
        }
        ids.push(view.action(if pin { "Unpin Artifact" } else { "Pin Artifact" }, "pin", id));
        kit::key(view, &["cmd", "shift"], "p");
        ids.extend(galleries.iter().cloned());
        ids.extend([show_index.clone(), refresh.clone()]);
        let shared = if row["shared"] == true { "Shared with you" } else { "" };
        let mut item = kit::row(id, title, text(row, "project"), kit::tinted("raycast-document", "raycast-primary-text"), &[shared, &index::age(text(row, "updated"), today)], ids);
        item["props"]["keywords"] = json!([text(row, "project")]);
        if pin { pinned.push(item) } else { others.push(item) }
    }
    let mut parts = vec![];
    let warn = matches!(text(screen, "hook"), "missing" | "disabled") && screen["index"] == "ready";
    if warn {
        let disabled = screen["hook"] == "disabled";
        let mut ids = setup(view);
        // With hooks switched off, the settings file is where the solution is.
        ids.insert(if disabled { 0 } else { ids.len() }, show_settings(view));
        ids.extend(galleries.iter().cloned());
        let (why, note) = if disabled { ("Hooks are switched off in the settings of Claude Code", "Hooks Disabled") } else { ("New artifacts are not recorded", "Set Up Tracking") };
        parts.push(kit::row("tracking-off", "Artifact Tracking Is Off", why, kit::tinted("raycast-warning", "raycast-orange"), &[note], ids));
    }
    if rows.is_empty() && !warn {
        parts.push(nothing(screen, view));
    }
    let heading = if pinned.is_empty() { "" } else { "Artifacts" };
    if !pinned.is_empty() {
        parts.push(kit::section("Pinned", "", pinned));
    }
    if !others.is_empty() {
        parts.push(kit::section(heading, "", others));
    }
    let mut root = ui::node("List", json!({"searchBarPlaceholder": "Search artifacts by title or project"}), parts);
    if projects.len() > 1 {
        let options = std::iter::once((ALL, "All Projects")).chain(projects.iter().map(|name| (*name, *name)));
        root["props"]["searchBarAccessory"] = view.dropdown("Filter by Project", chosen.unwrap_or(ALL), "project", options);
    }
    ("Search Artifacts".into(), root)
}

fn state_icon(state: &str) -> Value {
    match state {
        "ok" => kit::tinted("raycast-checkmark", "raycast-green"),
        "warn" => kit::tinted("raycast-warning", "raycast-yellow"),
        "fail" => kit::tinted("raycast-xmark", "raycast-red"),
        _ => kit::tinted("raycast-circle", "raycast-secondary-text"),
    }
}

fn draw_doctor(screen: &Value, view: &mut View) -> (String, Value) {
    let found = &screen["diagnosis"];
    let (checks, missing) = (kit::array(&found["checks"]), kit::array(&found["missing"]));
    let open = checks.iter().filter(|check| check["state"] != "ok").count();
    let mut always = vec![];
    if open == 0 {
        always.push(view.action("Search Artifacts", "search", Value::Null));
    }
    if !missing.is_empty() && found["broken"] != true {
        always.push(view.action(&format!("Backfill {}", kit::count(missing.len(), "Missing Artifact")), "backfill", Value::Null));
        kit::key(view, &["cmd", "shift"], "r");
    }
    always.push(view.action("Run Checks Again", "refresh", Value::Null));
    kit::key(view, &["cmd"], "r");
    always.push(kit::copy(view, "Copy Diagnostics Report", &doctor::report(found), "Report copied"));
    kit::key(view, &["cmd", "shift"], "c");
    if found["log"] == true {
        always.push(view.action("Show Hook Log", "reveal", doctor::log().to_string_lossy()));
    }
    let path = index::path().to_string_lossy().into_owned();
    always.push(kit::copy(view, "Copy Index Path", &path, "Path copied"));
    always.extend(galleries(view));
    let add = |first: Vec<String>, id: String, title: &str, icon: Value, keywords: Value, markdown: String| {
        let mut item = kit::row(&id, title, "", icon, &[], first.into_iter().chain(always.iter().cloned()).collect());
        item["props"]["keywords"] = keywords;
        item["children"] = json!([ui::node(ASIDE, json!({"markdown": markdown}), vec![])]);
        item
    };
    let mut rows = vec![];
    for check in checks {
        let first = match text(check, "action") {
            "setup" => setup(view),
            // A setup would register the recorder a second time and leave the switch as it is.
            "unblock" => vec![show_settings(view), kit::copy(view, "Copy Settings Path", &hooks::settings()[0].to_string_lossy(), "Path copied")],
            "update" => vec![kit::copy(view, "Copy Hook Update Prompt", &hooks::repair_prompt(text(found, "script")), "Prompt copied")],
            "show-index" => vec![view.action("Show Index File", "reveal", path.as_str())],
            _ => vec![],
        };
        let mut markdown = format!("## {}\n\n{}\n", text(check, "title"), kit::quoted(text(check, "detail")));
        if !text(check, "fix").is_empty() {
            markdown.push_str(&format!("\n**What to do:** {}\n", kit::quoted(text(check, "fix"))));
        }
        let state = text(check, "state");
        let words = match state {
            "ok" => json!(["ok", "passing", "healthy"]),
            "warn" => json!(["warning", "attention"]),
            "fail" => json!(["failing", "broken", "error"]),
            _ => json!(["unknown", "undetermined"]),
        };
        rows.push(add(first, text(check, "id").to_owned(), text(check, "title"), state_icon(state), words, markdown));
    }
    let mut parts = vec![kit::section("Checks", &if open == 0 { "All passing".into() } else { format!("{open} to look at") }, rows)];
    let rows = missing.iter().take(LISTED).map(|row| {
        let (title, url, date, cwd) = (text(row, "title"), text(row, "url"), text(row, "updated"), text(row, "cwd"));
        let from = if cwd.is_empty() { String::new() } else { format!(" from {}", kit::quoted(cwd)) };
        let markdown = format!("## {}\n\n{}\n\nPublished {}{from}.\n", kit::quoted(title), kit::quoted(url), if date.is_empty() { "on an unknown date" } else { date });
        add(vec![view.action("Open Artifact", "open", url)], format!("missing-{}", text(row, "id")), title, kit::tinted("raycast-plus", "raycast-yellow"), json!([]), markdown)
    });
    let rows: Vec<Value> = rows.collect();
    if !rows.is_empty() {
        parts.push(kit::section("Not Indexed", &missing.len().to_string(), rows));
    }
    ("Claude Artifacts Doctor".into(), ui::node("List", json!({"searchBarPlaceholder": "Filter checks", "isShowingDetail": true}), parts))
}

impl App for Tracker {
    fn home(&self) -> Value {
        json!({"screen": self.0})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "screen") {
            "doctor" => kit::set(screen, "diagnosis", doctor::diagnose().await?),
            "search" => {
                let (index, status) = kit::blocking(|| Ok((index::read(), hooks::read().0))).await?;
                let (state, rows, why) = match index {
                    Index::Missing => ("missing", vec![], String::new()),
                    Index::Broken(why) => ("broken", vec![], why),
                    Index::Ready(rows) => ("ready", rows, String::new()),
                };
                let hook = match status {
                    Status::Registered => "registered",
                    Status::Missing => "missing",
                    Status::Disabled => "disabled",
                    Status::Unknown => "unknown",
                };
                for (name, value) in [("index", json!(state)), ("rows", json!(rows)), ("why", json!(why)), ("hook", json!(hook))] {
                    kit::set(screen, name, value);
                }
                kit::set(screen, "pins", sdk::read_store(ctx, PINS).await?["ids"].clone());
                kit::set(screen, "project", sdk::read_store(ctx, FILTER).await?["project"].clone());
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "screen") {
            "doctor" => draw_doctor(screen, view),
            "search" => draw_search(screen, view),
            _ => {
                let ids = vec![
                    kit::copy(view, "Copy Setup Prompt", &hooks::prompt(), "Prompt copied"),
                    kit::copy(view, "Copy Hook Configuration", hooks::ENTRY, "Configuration copied"),
                    view.action("View Setup Instructions", "open", hooks::DOCS),
                    show_settings(view),
                ];
                ("Set Up Artifact Tracking".into(), kit::detail(&hooks::guide(), vec![], ids))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "pin" => {
                kit::change(ctx, PINS, move |store| {
                    let mut ids = kit::array(&store["ids"]).to_vec();
                    let before = ids.len();
                    ids.retain(|id| *id != data);
                    if ids.len() == before {
                        ids.insert(0, data);
                    }
                    *store = json!({"ids": ids});
                    Ok(())
                })
                .await?;
                kit::set(screen, "pins", sdk::read_store(ctx, PINS).await?["ids"].clone());
                Ok(After::Redraw)
            }
            "project" => {
                let chosen = text(&payload["formValues"], "value").to_owned();
                kit::set(screen, "project", chosen.as_str());
                kit::change(ctx, FILTER, move |store| {
                    *store = json!({"project": chosen});
                    Ok(())
                })
                .await?;
                Ok(After::Redraw)
            }
            "search" => {
                let launch = json!({"commandName": "search-artifacts"});
                ui::checked(ctx.host("host.window.launchCommand", launch).await?, "Tezbar could not open Search Artifacts")?;
                Ok(After::Stay)
            }
            _ => {
                let missing = kit::array(&screen["diagnosis"]["missing"]).to_vec();
                let many = kit::count(missing.len(), "artifact");
                let message = format!("{many} from your Claude Code transcripts will be added to {}. Nothing in the file is changed or removed, and a copy of it is kept.", index::path().display());
                if missing.is_empty() || !kit::confirm(ctx, "Add the missing artifacts?", &message, "Add").await? {
                    return Ok(After::Stay);
                }
                let (added, copy) = kit::blocking(move || index::add(&missing)).await.map_err(|error| Fault::titled("Backfill Failed", error))?;
                let copy = copy.map(|path| format!("The index as it was is kept in {}", path.display())).unwrap_or_default();
                Ok(After::Changed(format!("Added {}", kit::count(added, "Artifact")), copy))
            }
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Tracker(if command == "doctor" { "doctor" } else { "search" }), ctx, op, payload, state).await
}
