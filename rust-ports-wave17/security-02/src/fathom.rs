//! Fathom: search the meetings that Fathom recorded, read and export them, and look up the team.
mod api;
mod export;
mod library;
mod media;

use crate::kit::{self, array, detail, list, note, searching, shortcut, tag, text, After, App, Call, Fact, Fault, Page, Row, View};
use api::{Meeting, Member, Pick, Task};
use chrono::{DateTime, Datelike, Days, Local, NaiveDate};
use library::From;
use media::{Order, Stage};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const ROWS: usize = 100;

fn colour(name: &str) -> &'static str {
    let sum = name.bytes().fold(7u32, |sum, byte| sum.wrapping_mul(31).wrapping_add(byte.into()));
    ["blue", "green", "magenta", "orange", "purple", "red", "yellow"][sum as usize % 7]
}

fn short(at: DateTime<Local>) -> String {
    at.format("%b %-d, %Y").to_string()
}

fn long(at: DateTime<Local>) -> String {
    at.format("%A, %B %-d, %Y").to_string()
}

fn lasting(seconds: i64) -> String {
    let minutes = (seconds + 30) / 60;
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

/// The heading a meeting stands under: weeks start on Monday.
fn period(day: Option<NaiveDate>, today: NaiveDate) -> usize {
    let monday = today.checked_sub_days(Days::new(today.weekday().num_days_from_monday().into())).unwrap_or(today);
    let before = monday.checked_sub_days(Days::new(7)).unwrap_or(monday);
    let month = today.with_day(1).and_then(|first| first.pred_opt()).and_then(|last| last.with_day(1)).unwrap_or(before);
    match day {
        Some(day) if day >= monday => 0,
        Some(day) if day >= before => 1,
        Some(day) if day >= month => 2,
        _ => 3,
    }
}

const PERIODS: [&str; 4] = ["This Week", "Last Week", "Previous Month", "Older"];

/// "Older · 12 meetings", or how much of it is shown.
fn heading(title: &str, shown: usize, all: usize, thing: &str) -> String {
    if shown == all { format!("{title} · {}", kit::count(all, thing)) } else { format!("{title} · first {shown} of {all} {thing}s") }
}

fn copies(tasks: &[&Task]) -> String {
    let line = |(index, it): (usize, &&Task)| format!("{}. [{}] {} - {} ({})", index + 1, if it.done { "x" } else { " " }, it.words, it.who, it.at);
    tasks.iter().enumerate().map(line).collect::<Vec<_>>().join("\n")
}

fn missing() -> Fault {
    Fault::titled("Meeting Not Found", "This meeting is no longer in the list. Go back and refresh it.")
}

fn meeting(id: &str) -> Result<Meeting, Fault> {
    library::lock().find(id).cloned().ok_or_else(missing)
}

/// The summary or the transcript, fetched when the list came without it.
async fn words(key: &str, id: &str, kind: &str) -> Result<String, Fault> {
    let it = meeting(id)?;
    let have = if kind == "summary" { it.summary } else { it.transcript };
    if !have.is_empty() {
        return Ok(have);
    }
    let found = if kind == "summary" { api::summary(key, id).await? } else { api::transcript(key, id).await? };
    library::fill(id, |it| {
        let place = if kind == "summary" { &mut it.summary } else { &mut it.transcript };
        place.clone_from(&found);
    });
    Ok(found)
}

fn copying(view: &mut View, it: &Meeting) -> Vec<String> {
    let mut ids = vec![];
    let share = if it.share.is_empty() { &it.url } else { &it.share };
    if !share.is_empty() {
        ids.push(view.action("Copy Share Link", "copy", share.as_str()));
    }
    if !it.invitees.is_empty() {
        ids.push(view.action("Copy Calendar Invitees Emails", "copy", it.invitees.join(", ")));
    }
    ids
}

fn opening(view: &mut View, it: &Meeting) -> Vec<String> {
    let mut ids = vec![];
    if !it.url.is_empty() {
        ids.push(view.action("Open in Fathom", "fathom", it.id.as_str()));
        shortcut(view, "o");
    }
    if !it.share.is_empty() && it.share != it.url {
        ids.push(view.action("Open Share Link", "open", it.share.as_str()));
    }
    ids
}

/// Copying, opening, exporting and downloading a meeting.
fn using(view: &mut View, it: &Meeting, screen: &Value) -> Vec<String> {
    let mut ids = copying(view, it);
    ids.extend(opening(view, it));
    for (title, kind, ending) in [
        ("Export Summary as Markdown", "summary", "md"),
        ("Export Summary as Text", "summary", "txt"),
        ("Export Transcript as Markdown", "transcript", "md"),
        ("Export Transcript as Text", "transcript", "txt"),
    ] {
        ids.push(view.action(title, "export", json!({"id": it.id, "kind": kind, "ending": ending})));
    }
    ids.push(view.action("Download Recording", "download", it.id.as_str()));
    ids.push(view.action("Copy Download Link", "link", it.id.as_str()));
    ids.extend(exported(view, screen));
    ids
}

fn exported(view: &mut View, screen: &Value) -> Option<String> {
    screen["saved"].is_string().then(|| view.action("Show Exported File", "show", screen["saved"].clone()))
}

fn reading(view: &mut View, id: &str, except: &str) -> Vec<String> {
    let mut ids = vec![];
    for (title, at, key) in [("View Summary", "summary", ""), ("View Action Items", "tasks", "i"), ("View Transcript", "transcript", "t")] {
        if at != except {
            ids.push(view.action(title, "push", json!({"at": at, "id": id})));
            if !key.is_empty() {
                shortcut(view, key);
            }
        }
    }
    ids
}

fn row(view: &mut View, it: &Meeting, screen: &Value, common: &[String]) -> Value {
    let mut actions = reading(view, &it.id, "");
    actions.extend(using(view, it, screen));
    actions.extend(common.iter().cloned());
    let tasks = if it.tasks.is_empty() { String::new() } else { format!("✓ {}", it.tasks.len()) };
    let accessories = vec![note(it.date().map(short).unwrap_or_default()), tag(it.team.as_str(), colour(&it.team)), note(tasks), note(it.seconds.map(lasting).unwrap_or_default())];
    Row { id: &it.id, title: &it.title, icon: json!("🎥"), accessories, actions, ..Row::default() }.build()
}

struct Fathom {
    people: bool,
}

impl Fathom {
    async fn load_list(call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        let key = api::key(call.preferences())?;
        library::open(call.ctx, &key).await;
        let never = {
            let all = library::lock();
            all.at == 0 && all.meetings.is_empty()
        };
        if never {
            library::first(call.ctx, &key).await?;
            if library::lock().cursor.is_some() {
                library::more(call.ctx, &key, From::Cursor, library::PAGES - 1)?;
            }
        } else if screen["begun"] != true && library::stale() {
            library::more(call.ctx, &key, From::Start, library::PAGES)?;
        }
        screen["begun"] = json!(true);
        Self::note_teams(screen);
        Ok(())
    }

    fn note_teams(screen: &mut Value) {
        let all = library::lock();
        let teams = all.teams.iter().map(|name| json!([format!("team:{name}"), name]));
        screen["kinds"] = std::iter::once(json!(["all", "All Meetings"])).chain(teams).collect();
        screen["version"] = json!(all.version);
    }

    fn draw_list(screen: &Value, view: &mut View) -> Page {
        let all = library::lock();
        let words: Vec<String> = text(screen, "query").split_whitespace().map(str::to_lowercase).collect();
        let team = text(screen, "kind").strip_prefix("team:").unwrap_or_default();
        let found: Vec<&Meeting> = all.meetings.iter().filter(|it| (team.is_empty() || it.team == team) && it.has(&words)).collect();
        let mut common = vec![];
        if all.cursor.is_some() && !all.fetching {
            common.push(view.action("Search Older Meetings", "older", Value::Null));
            shortcut(view, "l");
        }
        common.push(if all.fetching { view.action("Stop Fetching", "stop", Value::Null) } else { view.action("Refresh Cache", "renew", Value::Null) });
        shortcut(view, "r");
        let mut children = vec![];
        if let Some(problem) = &all.problem {
            let item = Row { id: "problem", title: "These are the meetings from last time", subtitle: problem, icon: json!("⚠️"), actions: common.clone(), ..Row::default() };
            children.push(ui::section("Not Up to Date", vec![item.build()]));
        }
        if found.is_empty() {
            let hint = if !team.is_empty() && words.is_empty() {
                format!("No meetings found for {team}")
            } else if words.is_empty() {
                if all.fetching { "Fetching your meetings".into() } else { "Your recent meetings will appear here".into() }
            } else if all.cursor.is_some() {
                "Nothing in the meetings loaded so far. Use Search Older Meetings to look further back.".into()
            } else {
                "No meetings match your search.".into()
            };
            children = vec![ui::empty("List.EmptyView", "No Meetings Found", &hint, &common)];
        } else if !words.is_empty() || !team.is_empty() {
            let title = if words.is_empty() { team } else { "Search Results" };
            let rows: Vec<Value> = found.iter().take(ROWS).map(|it| row(view, it, screen, &common)).collect();
            children.push(ui::section(&heading(title, rows.len(), found.len(), "meeting"), rows));
        } else {
            let today = Local::now().date_naive();
            let mut left = ROWS;
            for (index, title) in PERIODS.iter().enumerate() {
                let part: Vec<&&Meeting> = found.iter().filter(|it| period(it.date().map(|at| at.date_naive()), today) == index).collect();
                let rows: Vec<Value> = part.iter().take(left).map(|it| row(view, it, screen, &common)).collect();
                left -= rows.len();
                if !rows.is_empty() {
                    children.push(ui::section(&heading(title, rows.len(), part.len(), "meeting"), rows));
                }
            }
        }
        let mut root = list(children, searching(text(screen, "query"), "Search meetings by title, summary, or transcript..."));
        root["props"]["isLoading"] = json!(all.fetching);
        root["props"]["searchBarAccessory"] = choice(view, "Filter by Team", screen);
        Page::new(if team.is_empty() { "Search Meetings".to_owned() } else { format!("Meetings: {team}") }, root)
    }

    fn draw_text(screen: &Value, view: &mut View) -> Result<Page, Fault> {
        let (it, kind) = (meeting(text(screen, "id"))?, text(screen, "at"));
        let summary = kind == "summary";
        let body = if summary { &it.summary } else { &it.transcript };
        let mut actions = vec![];
        if !body.is_empty() {
            actions.push(view.action(if summary { "Copy Summary" } else { "Copy Transcript" }, "copy-text", json!({"id": it.id, "kind": kind})));
            shortcut(view, "c");
        }
        actions.extend(reading(view, &it.id, kind));
        actions.extend(using(view, &it, screen));
        let none = format!("Fathom has no {kind} for this meeting.");
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(&it.title), if body.is_empty() { &none } else { body });
        let mut facts = vec![];
        if summary {
            let tasks = if it.tasks.is_empty() { String::new() } else { it.tasks.len().to_string() };
            facts = vec![
                Fact::label("Date", it.date().map(long).unwrap_or_default()),
                Fact::label("Duration", it.seconds.map(|s| format!("{} minutes", (s + 30) / 60)).unwrap_or_default()),
                Fact::label("Action Items", tasks),
                Fact::label("Team", it.team.as_str()),
                Fact::label("Recorded By", it.by.as_str()),
            ];
        }
        Ok(Page::new(if summary { it.title.clone() } else { format!("{} - Transcript", it.title) }, detail(&markdown, facts, actions)))
    }

    fn draw_tasks(screen: &Value, view: &mut View) -> Result<Page, Fault> {
        let it = meeting(text(screen, "id"))?;
        let mut people: Vec<&str> = it.tasks.iter().map(|task| task.who.as_str()).collect();
        people.sort_unstable();
        people.dedup();
        let who = text(screen, "kind").strip_prefix("who:").filter(|who| people.contains(who));
        let shown: Vec<&Task> = it.tasks.iter().filter(|task| who.is_none_or(|who| task.who == who)).collect();
        let (all, about) = (copies(&shown), [copying(view, &it), opening(view, &it)].concat());
        let copy_all = view.action("Copy All Action Items", "copy", all);
        let mut children = vec![];
        for (title, done) in [("Pending", false), ("Completed", true)] {
            let mut rows = vec![];
            for (index, task) in it.tasks.iter().enumerate().filter(|(_, task)| task.done == done && who.is_none_or(|who| task.who == who)) {
                let mut actions = vec![view.action("View Details", "push", json!({"at": "task", "id": it.id, "index": index}))];
                if !task.link.is_empty() {
                    actions.push(view.action("Jump to Timestamp", "open", task.link.as_str()));
                }
                actions.extend([view.action("Copy Action Item", "copy", task.words.as_str()), copy_all.clone()]);
                actions.extend(about.iter().cloned());
                let accessories = vec![note(if task.by_user { "" } else { "✨" }), note(task.at.as_str()), tag(task.team.as_str(), colour(&task.team)), note(task.who.as_str())];
                rows.push(Row { id: &format!("task-{index}"), title: &task.words, icon: json!(if done { "✅" } else { "⭕" }), accessories, actions, ..Row::default() }.build());
            }
            if !rows.is_empty() {
                children.push(ui::section(&heading(title, rows.len(), rows.len(), "item"), rows));
            }
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Action Items", "No action items for this meeting", &about));
        }
        let mut root = list(children, json!({"filtering": true, "searchBarPlaceholder": "Search action items..."}));
        let options: Vec<(String, &str)> = std::iter::once(("all".to_owned(), "All Assignees")).chain(people.iter().map(|name| (format!("who:{name}"), *name))).collect();
        let chosen = who.map_or("all".to_owned(), |who| format!("who:{who}"));
        root["props"]["searchBarAccessory"] = view.dropdown("Filter by Assignee", &chosen, "kind", options.iter().map(|(value, title)| (value.as_str(), *title)));
        Ok(Page::new(format!("{} - Action Items", it.title), root))
    }

    fn draw_task(screen: &Value, view: &mut View) -> Result<Page, Fault> {
        let it = meeting(text(screen, "id"))?;
        let task = screen["index"].as_u64().and_then(|index| it.tasks.get(usize::try_from(index).ok()?)).ok_or_else(missing)?;
        let mut actions = vec![];
        if !task.link.is_empty() {
            actions.push(view.action("Jump to Timestamp", "open", task.link.as_str()));
        }
        actions.push(view.action("Copy Description", "copy", task.words.as_str()));
        shortcut(view, "c");
        actions.extend(copying(view, &it));
        actions.extend(opening(view, &it));
        let time = if task.link.is_empty() { Fact::label("Timestamp", task.at.as_str()) } else { Fact::link("Timestamp", &task.at, task.link.as_str()) };
        let facts = vec![
            Fact::label("Status", if task.done { "✅ Completed" } else { "⭕ Pending" }),
            Fact::Line,
            Fact::label("Assigned to", task.who.as_str()),
            Fact::Tags("Team".into(), if task.team.is_empty() { vec![] } else { vec![task.team.clone()] }),
            Fact::Line,
            time,
            Fact::Line,
            Fact::label("Source", if task.by_user { "User-generated" } else { "AI-generated" }),
            Fact::Line,
            Fact::label("Meeting", it.title.as_str()),
            Fact::label("Date", it.date().map(long).unwrap_or_default()),
        ];
        Ok(Page::new("Action Item", detail(&format!("# {}", ui::escape_markdown(&task.words)), facts, actions)))
    }

    fn draw_person(screen: &Value, view: &mut View) -> Page {
        let (name, kind) = (text(screen, "name"), text(screen, "kind"));
        let all = library::lock();
        let common = [kit::refresh(view)];
        let mut children = vec![];
        for (title, list, hidden) in [(format!("Recorded by {name}"), "recorded", "invited"), ("Invited To".to_owned(), "invited", "recorded")] {
            let ids = array(&screen[list]);
            let found: Vec<&Meeting> = ids.iter().filter_map(|id| all.find(id.as_str()?)).collect();
            if kind == hidden || found.is_empty() {
                continue;
            }
            let mut rows: Vec<Value> = found.iter().take(ROWS / 2).map(|it| row(view, it, screen, &common)).collect();
            for (row, it) in rows.iter_mut().zip(&found) {
                // One meeting can stand in both lists.
                row["props"]["id"] = json!(format!("{list}-{}", it.id));
            }
            children.push(ui::section(&heading(&title, rows.len(), found.len(), "meeting"), rows));
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Meetings Found", &format!("No meetings found for {name}"), &common));
        }
        let mut root = list(children, json!({"filtering": true, "searchBarPlaceholder": "Search meetings by title..."}));
        root["props"]["searchBarAccessory"] = choice(view, "Filter Meeting Type", screen);
        Page::new(format!("Meetings: {name}"), root)
    }

    async fn load_people(call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        let key = api::key(call.preferences())?;
        if screen["loaded"].is_string() && screen["loaded"] == screen["kind"] {
            return Ok(());
        }
        let team = text(screen, "kind").strip_prefix("team:").unwrap_or_default();
        let known = array(&screen["kinds"]).len() > 1;
        let teams = async { if known { None } else { Some(api::teams(&key).await) } };
        let (members, teams) = tokio::join!(api::members(&key, team), teams);
        if let Some(teams) = teams {
            let teams = teams?.into_iter().map(|name| json!([format!("team:{name}"), name]));
            screen["kinds"] = std::iter::once(json!(["all", "All Teams"])).chain(teams).collect();
        }
        screen["members"] = members?.into_iter().take(2000).map(|it| json!(it)).collect();
        screen["loaded"] = screen["kind"].clone();
        Ok(())
    }

    fn draw_people(screen: &Value, view: &mut View) -> Page {
        let query = text(screen, "query").trim().to_lowercase();
        let team = text(screen, "kind").strip_prefix("team:").unwrap_or_default();
        let found = shown_members(screen);
        let renew = view.action("Refresh", "renew", Value::Null);
        shortcut(view, "r");
        let spaced = if team.is_empty() { String::new() } else { format!("{team} ") };
        let mut common = vec![
            view.action(&format!("Export All {spaced}Members as vCard"), "all", "vcf"),
            view.action(&format!("Export All {spaced}Members as CSV"), "all", "csv"),
            renew.clone(),
        ];
        common.extend(exported(view, screen));
        let mut rows = vec![];
        for (index, it) in found.iter().take(ROWS * 2).enumerate() {
            let person = json!({"at": "person", "email": it.email, "name": it.name, "kind": "all", "kinds": [["all", "All Meetings"], ["recorded", "Recorded By"], ["invited", "Invited To"]]});
            let mut actions = vec![view.action("View Member's Meetings", "push", person)];
            actions.push(view.action("Send Email", "mail", it.email.as_str()));
            actions.push(view.action("Copy Name", "copy", it.name.as_str()));
            actions.push(view.action("Copy Email Address", "copy", it.email.as_str()));
            shortcut(view, "c");
            actions.push(view.action("Copy All Details", "copy", export::pretty(&export::facts(it))));
            actions.push(view.action("Export Member as vCard", "one", json!({"ending": "vcf", "email": it.email})));
            actions.push(view.action("Export Member as JSON", "one", json!({"ending": "json", "email": it.email})));
            actions.extend(common.iter().cloned());
            let accessories = vec![tag(it.domain(), "secondary"), note(it.since().unwrap_or_default())];
            rows.push(Row { id: &format!("member-{index}"), title: &it.name, subtitle: &it.email, icon: json!("👤"), accessories, actions, ..Row::default() }.build());
        }
        let child = if rows.is_empty() {
            let hint = if query.is_empty() { "You may not be on a team, or your organization may not have teams set up.".to_owned() } else { format!("No team members match “{}”", ui::clean_line(text(screen, "query"), 200)) };
            ui::empty("List.EmptyView", "No Team Members Found", &hint, &[renew])
        } else {
            ui::section(&heading(if team.is_empty() { "All Members" } else { team }, rows.len(), found.len(), "member"), rows)
        };
        let mut root = list(vec![child], searching(text(screen, "query"), "Search team members by name or email…"));
        if array(&screen["kinds"]).len() > 1 {
            root["props"]["searchBarAccessory"] = choice(view, "Filter by Team", screen);
        }
        Page::new("Search Team Members", root)
    }

    fn draw_job(screen: &Value, view: &mut View) -> Page {
        let title = ui::escape_markdown(text(screen, "title"));
        let job = screen["job"].as_u64().and_then(media::look);
        let stage = job.as_ref().map_or(Stage::Stopped, |job| job.stage.clone());
        let mut actions = vec![];
        if job.as_ref().is_some_and(media::Job::running) {
            actions.push(view.action("Cancel", "cancel", Value::Null));
        }
        let (heading, body) = match stage {
            Stage::Preparing => {
                let seconds = job.map_or(0, |job| job.seconds());
                let time = if seconds < 5 { String::new() } else { format!(" ({seconds} s)") };
                ("Preparing the Recording", format!("Fathom is making the file{time}. This can take a minute."))
            }
            Stage::Loading(done, total) => {
                let part = total.filter(|total| *total > 0).map(|total| format!(" of {} ({} %)", media::size(total), (done.min(total) as f64 * 100.0 / total as f64) as u64));
                ("Downloading", format!("{}{}\n\nThe download goes on while this command is open.", media::size(done), part.unwrap_or_default()))
            }
            Stage::Link(_) => {
                actions.push(view.action("Copy Link Again", "copy-link", Value::Null));
                ("Download Link Copied", "The link works for about 24 hours. Whoever has it can download the recording.".into())
            }
            Stage::Saved(path) => {
                let place = path.to_string_lossy().into_owned();
                actions.extend([view.action("Open File", "open-file", place.as_str()), view.action("Show in Folder", "show", place)]);
                ("Recording Saved", ui::escape_markdown(&path.file_name().unwrap_or_default().to_string_lossy()))
            }
            Stage::Failed(fault) => {
                actions.push(view.action("Try Again", "again", Value::Null));
                if fault.settings {
                    actions.push(view.action("Open Settings", "settings", Value::Null));
                }
                return Page::new(fault.title.clone(), detail(&format!("# {}\n\n{title}\n\n{}", ui::escape_markdown(&fault.title), ui::escape_markdown(&fault.message)), vec![], actions));
            }
            Stage::Stopped => {
                actions.push(view.action("Try Again", "again", Value::Null));
                ("Stopped", "Nothing was saved.".into())
            }
        };
        Page::new(heading, detail(&format!("# {heading}\n\n{title}\n\n{body}"), vec![], actions))
    }
}

fn choice(view: &mut View, title: &str, screen: &Value) -> Value {
    let options = array(&screen["kinds"]).iter().filter_map(|pair| Some((pair[0].as_str()?, pair[1].as_str()?)));
    view.dropdown(title, text(screen, "kind"), "kind", options)
}

fn shown_members(screen: &Value) -> Vec<Member> {
    let query = text(screen, "query").trim().to_lowercase();
    let members = array(&screen["members"]).iter().filter_map(|it| serde_json::from_value::<Member>(it.clone()).ok());
    members.filter(|it| it.name.to_lowercase().contains(&query) || it.email.to_lowercase().contains(&query)).collect()
}

async fn open_target(ctx: &ExtensionContext, target: &str) -> Result<(), String> {
    ui::checked(ctx.host("host.shell.open", json!({"target": target})).await?, "Tezbar could not open this").map(|_| ())
}

/// Starts fetching the file or its address and describes the page that follows it.
fn begin(call: Call<'_>, id: &str, link: bool) -> Result<Value, Fault> {
    let it = meeting(id)?;
    let order = Order {
        key: api::key(call.preferences())?,
        recording: it.id.clone(),
        stem: export::recording_stem(&it),
        folder: if link { None } else { Some(export::folder(call.preferences())?) },
        notify: call.preferences()["notifyOnDownloadFinish"] != false,
    };
    let job = media::start(call.ctx, order)?;
    Ok(json!({"at": "job", "id": it.id, "title": it.title, "link": link, "job": job}))
}

async fn copy_link(ctx: &ExtensionContext, screen: &Value) -> Result<bool, String> {
    match screen["job"].as_u64().and_then(media::look).map(|job| job.stage) {
        Some(Stage::Link(url)) => kit::copy(ctx, &url).await.map(|()| true),
        _ => Ok(false),
    }
}

impl App for Fathom {
    fn home(&self, _: Call) -> Value {
        json!({"at": if self.people { "people" } else { "list" }, "server": true, "query": "", "kind": "all"})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "at") {
            "list" => Self::load_list(call, screen).await,
            "people" => Self::load_people(call, screen).await,
            "summary" | "transcript" => {
                let key = api::key(call.preferences())?;
                words(&key, text(screen, "id"), text(screen, "at")).await.map(|_| ())
            }
            "person" => {
                let key = api::key(call.preferences())?;
                library::open(call.ctx, &key).await;
                let email = text(screen, "email");
                let (recorded, invited) = tokio::join!(api::meetings(&key, Pick::RecordedBy(email), None), api::meetings(&key, Pick::Invited(email), None));
                let (recorded, invited) = (recorded?.0, invited?.0);
                let ids = |found: &[Meeting]| found.iter().map(|it| json!(it.id)).collect::<Value>();
                let (one, two) = (ids(&recorded), ids(&invited));
                (screen["recorded"], screen["invited"]) = (one, two);
                library::remember(&recorded);
                library::remember(&invited);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    async fn tick(&self, call: Call<'_>, screen: &mut Value) -> Result<bool, Fault> {
        let version = match text(screen, "at") {
            "list" => library::lock().version,
            "job" => match screen["job"].as_u64().and_then(media::look) {
                Some(job) => job.version,
                None => return Ok(false),
            },
            _ => return Ok(false),
        };
        if screen["version"] == version {
            return Ok(false);
        }
        screen["version"] = json!(version);
        if screen["at"] == "list" {
            Self::note_teams(screen);
        } else {
            copy_link(call.ctx, screen).await?;
        }
        Ok(true)
    }

    fn draw(&self, _: Call, screen: &Value, view: &mut View) -> Page {
        let page = match text(screen, "at") {
            "list" => Ok(Self::draw_list(screen, view)),
            "people" => Ok(Self::draw_people(screen, view)),
            "person" => Ok(Self::draw_person(screen, view)),
            "job" => Ok(Self::draw_job(screen, view)),
            "tasks" => Self::draw_tasks(screen, view),
            "task" => Self::draw_task(screen, view),
            _ => Self::draw_text(screen, view),
        };
        page.unwrap_or_else(|fault| Page::new(fault.title.clone(), detail(&format!("# {}\n\n{}", fault.title, fault.message), vec![], vec![])))
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        let word = data.as_str().unwrap_or_default();
        match verb {
            "kind" => {
                let chosen = call.field("value");
                if chosen.is_empty() || text(screen, "kind") == chosen {
                    return Ok(After::Stay);
                }
                screen["kind"] = json!(chosen);
                return Ok(if screen["at"] == "people" { After::Reload } else { After::Redraw });
            }
            "renew" if screen["at"] == "people" => {
                screen["loaded"] = Value::Null;
                return Ok(After::Reload);
            }
            "renew" | "older" => {
                let from = if verb == "older" { From::Cursor } else { From::Start };
                library::more(call.ctx, &api::key(call.preferences())?, from, library::PAGES)?;
            }
            "stop" => library::stop(),
            "fathom" => {
                let it = meeting(word)?;
                let desktop = if text(call.preferences(), "openMeetingsIn") == "web" { None } else { media::desktop_link(&it.url) };
                match desktop {
                    Some(link) if media::desktop_app().await => open_target(call.ctx, &link).await?,
                    _ => open_target(call.ctx, &it.url).await?,
                }
                return Ok(After::Stay);
            }
            "mail" => {
                if !word.contains('@') || word.contains(char::is_whitespace) {
                    return Err(Fault::titled("Address Not Valid", "Fathom gave no usable email address for this person."));
                }
                open_target(call.ctx, &format!("mailto:{}", sdk::encode_component(word).replace("%40", "@"))).await?;
                return Ok(After::Stay);
            }
            "copy-text" => {
                let it = meeting(text(&data, "id"))?;
                let summary = data["kind"] == "summary";
                kit::copy(call.ctx, if summary { &it.summary } else { &it.transcript }).await?;
                return Ok(After::Hud("Copied"));
            }
            "export" => {
                let (id, kind) = (text(&data, "id"), text(&data, "kind"));
                let body = words(&api::key(call.preferences())?, id, kind).await?;
                if body.is_empty() {
                    return Err(Fault::titled("Nothing to Export", format!("Fathom has no {kind} for this meeting.")));
                }
                let stem = export::meeting_stem(&meeting(id)?, kind);
                let ending = if data["ending"] == "txt" { "txt" } else { "md" };
                let path = export::write(call.preferences(), stem, ending, body).await?;
                return Ok(saved(screen, &path));
            }
            "one" | "all" => {
                let mut members = shown_members(screen);
                let team = text(screen, "kind").strip_prefix("team:").unwrap_or_default().to_owned();
                let ending = if verb == "one" { text(&data, "ending") } else { word };
                if verb == "one" {
                    members.retain(|it| it.email == text(&data, "email"));
                }
                let Some(first) = members.first() else { return Err(Fault::titled("Nothing to Export", "There are no members in this list.")) };
                let organization = if team.is_empty() { "Team" } else { &team };
                let (stem, ending, body) = match (verb, ending) {
                    ("one", "vcf") => (export::safe(&first.name, 80, "contact"), "vcf", export::card(first, "")),
                    ("one", _) => (export::team_stem(&first.name, "details", true), "json", export::pretty(&export::facts(first))),
                    (_, "vcf") => (export::team_stem(organization, "contacts", false), "vcf", members.iter().map(|it| export::card(it, organization)).collect()),
                    _ => (export::team_stem(organization, "members", true), "csv", export::table(&members)),
                };
                let path = export::write(call.preferences(), stem, ending, body).await?;
                return Ok(saved(screen, &path));
            }
            "show" => {
                export::show(call.ctx, word).await?;
                return Ok(After::Stay);
            }
            "open-file" => {
                open_target(call.ctx, word).await?;
                return Ok(After::Stay);
            }
            "download" | "link" => return Ok(After::Push(begin(call, word, verb == "link")?)),
            "again" => *screen = begin(call, text(screen, "id"), screen["link"] == true)?,
            "cancel" => {
                if let Some(job) = screen["job"].as_u64() {
                    media::stop(job);
                }
            }
            "copy-link" => {
                copy_link(call.ctx, screen).await?;
                return Ok(After::Hud("Copied"));
            }
            _ => return Ok(After::Stay),
        }
        Ok(After::Redraw)
    }
}

fn saved(screen: &mut Value, path: &std::path::Path) -> After {
    screen["saved"] = json!(path.to_string_lossy());
    After::Said(format!("Saved {}", path.file_name().unwrap_or_default().to_string_lossy()))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Fathom { people: command == "search-team-members" }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weeks_start_on_monday() {
        let day = |text: &str| text.parse::<NaiveDate>().unwrap();
        // A Sunday belongs to the week that began six days before.
        let today = day("2026-03-15");
        for (date, expected) in [("2026-03-09", 0), ("2026-03-15", 0), ("2026-03-08", 1), ("2026-03-02", 1), ("2026-03-01", 2), ("2026-02-01", 2), ("2026-01-31", 3)] {
            assert_eq!(period(Some(day(date)), today), expected, "{date}");
        }
        assert_eq!(period(None, today), 3);
    }

    #[test]
    fn numbers_become_words() {
        assert_eq!([59, 3570, 3600, 5400].map(lasting), ["1m", "1h", "1h", "1h 30m"]);
        assert_eq!((heading("Older", 1, 1, "meeting"), heading("Older", 5, 9, "meeting")), ("Older · 1 meeting".into(), "Older · first 5 of 9 meetings".into()));
        let task = |words: &str, done| Task { words: words.into(), done, at: "00:01:00".into(), who: "Ann".into(), ..Task::default() };
        assert_eq!(copies(&[&task("A", false), &task("B", true)]), "1. [ ] A - Ann (00:01:00)\n2. [x] B - Ann (00:01:00)");
    }
}
