//! Courses, coming work and modules from a Canvas learning site.
use crate::{
    html,
    kit::{self, text, After, App, Fact, Fault, Row, View},
};
use chrono::{DateTime, Local, NaiveDate, SecondsFormat, TimeDelta, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SERVICE: &str = "Canvas";
const COLORS: [&str; 6] = ["red", "orange", "yellow", "green", "blue", "purple"];
const FILTERS: [(&str, &str); 7] = [
    ("all", "All Items"),
    ("todo", "To-do"),
    ("done", "Done"),
    ("missing", "Missing"),
    ("announcement", "Announcements"),
    ("assignment", "Assignments"),
    ("quiz", "Quizzes"),
];
const CODE_FILES: [&str; 19] = [
    ".c", ".cs", ".cpp", ".h", ".hpp", ".css", ".go", ".html", ".java", ".js", ".jsx", ".ts", ".tsx", ".kt", ".sql", ".php", ".py", ".ipynb", ".csv",
];

struct App_;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&App_, ctx, command, op, payload, state).await
}

// ---------------------------------------------------------------- service

#[derive(Clone)]
struct Canvas {
    /// "https://school.instructure.com"
    site: String,
    token: String,
}

/// The start of the address of the site; people paste whole links.
fn site(domain: &str) -> Option<String> {
    let rest = domain.split_once("://").map_or(domain, |(_, rest)| rest).trim();
    let url = url::Url::parse(&format!("https://{}", rest.split('/').next()?)).ok()?;
    let host = url.host_str().filter(|host| host.contains('.') && url.username().is_empty())?;
    Some(match url.port() {
        Some(port) => format!("https://{host}:{port}"),
        None => format!("https://{host}"),
    })
}

/// The address of the next page in a Link header.
fn next_page(header: &str) -> Option<&str> {
    header.split(',').find_map(|link| {
        let (address, kind) = link.trim().strip_prefix('<')?.split_once('>')?;
        kind.contains("rel=\"next\"").then_some(address)
    })
}

impl Canvas {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let site = kit::setting(payload, "domain").and_then(site).ok_or_else(|| Fault::setup("Domain Missing", "Enter the address of your Canvas site in the settings, for example school.instructure.com."))?;
        let token = kit::key(payload, "token").ok_or_else(|| {
            Fault::setup("Token Missing", "Create an access token in Canvas under Account → Settings and enter it in the settings here.").link("Open Canvas Settings", &format!("{site}/profile/settings"))
        })?;
        Ok(Self { token: token.to_owned(), site })
    }

    async fn fetch(&self, url: String) -> Result<(Value, Option<String>), Fault> {
        let reply = Request::get(url).bearer(&self.token).limit(16 << 20).timeout(25).send().await;
        let reply = reply.map_err(|error| Fault::setup("No Connection", format!("{error} Check the domain in the settings.")))?;
        if reply.status == 401 {
            // The same status also says that a course hides something.
            if reply.json().is_ok_and(|answer| answer["status"] == "unauthorized") {
                return Err(Fault::titled("No Access", "Canvas does not let you see this."));
            }
            return Err(Fault::setup("Token Not Accepted", "Canvas did not accept the access token. Create a new one and enter it in the settings.").link("Open Canvas Settings", &format!("{}/profile/settings", self.site)));
        }
        let next = reply.header("link").and_then(next_page).filter(|next| next.starts_with(&format!("{}/api/v1/", self.site))).map(str::to_owned);
        Ok((kit::judge(&reply, SERVICE)?, next))
    }

    async fn one(&self, path: &str) -> Result<Value, Fault> {
        Ok(self.fetch(format!("{}/api/v1{path}", self.site)).await?.0)
    }

    /// A list, with the pages that follow the first.
    async fn all(&self, path: &str) -> Result<Vec<Value>, Fault> {
        let (mut found, mut url) = (vec![], format!("{}/api/v1{path}", self.site));
        for _ in 0..5 {
            let (answer, next) = self.fetch(url).await?;
            match answer {
                Value::Array(rows) => found.extend(rows),
                _ => return Err(Fault::titled("Unknown Answer", "Canvas answered in a format this extension does not know.")),
            }
            match next {
                Some(next) => url = next,
                None => break,
            }
        }
        Ok(found)
    }

    async fn all_of(&self, paths: Vec<String>) -> Vec<Result<Vec<Value>, Fault>> {
        kit::fan_out(paths, 6, |path| {
            let canvas = self.clone();
            async move { canvas.all(&path).await }
        })
        .await
    }

    /// The active courses among the favourites; without favourites Canvas names all of them.
    async fn courses(&self) -> Result<Vec<Value>, Fault> {
        let paths = ["/courses?state[]=available&enrollment_state=active&per_page=100", "/users/self/favorites/courses?per_page=100"];
        let mut answers = self.all_of(paths.map(str::to_owned).into()).await.into_iter();
        let mut next = || match answers.next() {
            Some(answer) => answer.map_err(|fault| Fault { settings: true, ..fault }),
            None => Err("Canvas could not be asked".into()),
        };
        let (courses, favourites) = (next()?, next()?);
        let favourites: Vec<String> = favourites.iter().map(|one| kit::show(&one["id"])).collect();
        let chosen = courses.iter().map(|one| (kit::show(&one["id"]), kit::show(&one["name"]))).filter(|(id, _)| !id.is_empty() && favourites.contains(id));
        Ok(chosen.enumerate().map(|(index, (id, name))| json!({"id": id, "name": name, "color": COLORS[index % COLORS.len()]})).collect())
    }
}

// ---------------------------------------------------------------- entries

fn when(raw: &str) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(raw).ok().map(|time| time.with_timezone(&Local))
}

fn clock(time: &DateTime<Local>) -> String {
    time.format("%-I:%M %p").to_string()
}

fn full_date(raw: &str) -> String {
    when(raw).map(|time| format!("{} at {}", time.format("%a %b %d %Y"), clock(&time))).unwrap_or_default()
}

/// A link that copies a Google document, as teachers put it in an assignment.
fn google_copy(html: &str) -> Option<&str> {
    let start = "https://docs.google.com/document/d/";
    html.match_indices(start).find_map(|(at, _)| {
        let rest = &html[at..];
        let link = &rest[..rest.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>')).unwrap_or(rest.len())];
        Some(&link[..start.len() + link[start.len()..].find("/copy")? + "/copy".len()])
    })
}

/// An assignment, a quiz or an announcement of a course.
fn entry(what: &str, course: &Value, raw: &Value, date: &str) -> Option<Value> {
    let id = kit::show(&raw["id"]);
    let title = raw["title"].as_str().unwrap_or(text(raw, "name"));
    (!id.is_empty()).then(|| {
        json!({
            "what": what, "id": id, "title": ui::clean_line(title, 300), "date": date, "course": course,
            "doc": google_copy(text(raw, "description")), "submitted": raw["submission"]["submitted_at"].is_string(), "missing": raw["submission"]["missing"] == true,
        })
    })
}

/// One line of the planner with the day it belongs to.
fn planned(item: &Value, courses: &[Value]) -> Option<Value> {
    let what = text(item, "plannable_type");
    let raw = &item["plannable"];
    let (due, day, created) = (text(raw, "due_at"), text(item, "plannable_date"), text(raw, "created_at"));
    let first = |dates: [&str; 3]| dates.into_iter().find(|date| !date.is_empty()).unwrap_or_default().to_owned();
    let date = match what {
        "announcement" => created.to_owned(),
        "assignment" => due.to_owned(),
        "quiz" => first([due, day, ""]),
        _ => return None,
    };
    let course = kit::show(&item["course_id"]);
    let course = courses.iter().find(|one| text(one, "id") == course)?;
    let mut entry = entry(what, course, raw, &date)?;
    entry["day"] = json!(when(&first([due, day, created]))?.date_naive().to_string());
    // Without a submission this is `false` instead of an object.
    entry["submitted"] = json!(item["submissions"]["submitted"] == true);
    entry["missing"] = json!(item["submissions"]["missing"] == true);
    Some(entry)
}

fn passes(entry: &Value, filter: &str) -> bool {
    let what = text(entry, "what");
    match filter {
        "todo" => entry["submitted"] != true && what != "announcement",
        "done" => entry["submitted"] == true && what != "announcement",
        "missing" => entry["missing"] == true,
        "announcement" | "assignment" | "quiz" => what == filter,
        _ => true,
    }
}

/// Where Canvas keeps this, for both the API and the browser.
fn place(entry: &Value) -> String {
    let folder = match text(entry, "what") {
        "assignment" => "assignments",
        "quiz" => "quizzes",
        _ => "discussion_topics",
    };
    format!("/courses/{}/{folder}/{}", text(&entry["course"], "id"), text(entry, "id"))
}

fn entry_row(entry: &Value, site: &str, dated: bool, view: &mut View) -> Value {
    let (what, course) = (text(entry, "what"), &entry["course"]);
    let (label, icon) = match what {
        "assignment" => ("View Assignment", "clipboard"),
        "quiz" => ("View Quiz", "quiz"),
        _ => ("View Announcement", "megaphone"),
    };
    let time = when(text(entry, "date"));
    let note = time.map(|time| match (what, dated) {
        ("announcement", true) => time.format("%a %b %-d %Y").to_string(),
        ("announcement", false) => clock(&time),
        (_, true) => format!("Due {}, {}", time.format("%a %b %-d"), clock(&time)),
        (_, false) => format!("Due by {}", clock(&time)),
    });
    let mut accessories = vec![kit::note(note.unwrap_or_default())];
    if entry["submitted"] == true {
        accessories.insert(0, kit::tag("Submitted", "green"));
    } else if entry["missing"] == true {
        accessories.insert(0, kit::tag("Missing", "red"));
    }
    let mut actions = vec![
        view.action(label, "push", json!({"kind": "view", "entry": entry})),
        view.action("Open in Browser", "open", format!("{site}{}", place(entry))),
    ];
    actions.extend(entry["doc"].as_str().map(|doc| view.action("Copy Google Doc", "open", doc)));
    Row { id: &format!("{what}-{}-{}", text(course, "id"), text(entry, "id")), title: text(entry, "title"), subtitle: text(course, "name"), icon: kit::icon(icon, text(course, "color")), accessories, actions }.build()
}

// ---------------------------------------------------------------- one entry

/// 3, 2.5 or 0.33.
fn number(value: &Value) -> Option<String> {
    value.as_f64().map(|n| ((n * 100.0).round() / 100.0).to_string())
}

fn points(value: &str) -> &'static str {
    if value == "1" { "point" } else { "points" }
}

fn facts(entry: &Value, detail: &Value) -> Vec<Fact> {
    let (what, date) = (text(entry, "what"), text(entry, "date"));
    let course = Fact::Tags("Course", vec![(text(&entry["course"], "name").to_owned(), color_of(entry))]);
    let mut facts = vec![Fact::Label(if what == "announcement" { "Posted" } else { "Due Date" }, full_date(date))];
    let possible = number(&detail["points_possible"]).unwrap_or_default();
    let sent = &detail["submission"];
    if what == "assignment" && sent.is_object() {
        let due = when(date);
        let mut tags = vec![match when(text(sent, "submitted_at")) {
            Some(time) if due.is_some_and(|due| time > due) => ("Late".to_owned(), "red"),
            Some(_) => ("Submitted".to_owned(), "green"),
            None if entry["missing"] == true && due.is_none_or(|due| Local::now() > due) => ("Missing".to_owned(), "red"),
            None => ("No Submission".to_owned(), "secondary"),
        }];
        if sent["graded_at"].is_string() {
            tags.push(("Graded".into(), "blue"));
        }
        let graded = tags.len() > 1;
        facts.push(Fact::Tags("Status", tags));
        let score = if sent["grade"] == "complete" { Some("Complete".into()) } else { number(&sent["score"]) };
        if let Some(score) = score.filter(|_| graded) {
            facts.push(Fact::Label("Score", format!("{score}/{possible} {}", points(&possible))));
        }
    }
    if what == "quiz" {
        let attempt = &detail["attempt"];
        match (number(&attempt["kept_score"]), number(&attempt["quiz_points_possible"])) {
            (Some(score), Some(all)) if all != "0" => facts.push(Fact::Label("Score", format!("{score}/{all} {}", points(&all)))),
            (Some(score), _) => facts.push(Fact::Label("Score", format!("{score} {}", points(&score)))),
            _ if !possible.is_empty() => facts.push(Fact::Label("No Score Yet", format!("{possible} possible {}", points(&possible)))),
            _ => {}
        }
    }
    facts.push(course);
    facts
}

fn color_of(entry: &Value) -> &'static str {
    COLORS.into_iter().find(|color| entry["course"]["color"] == *color).unwrap_or("secondary")
}

async fn load_entry(canvas: &Canvas, screen: &mut Value) -> Result<(), Fault> {
    let entry = &screen["entry"];
    let (what, place) = (text(entry, "what"), place(entry));
    let include = if what == "assignment" { "?include[]=submission" } else { "" };
    let link = format!("{}{place}", canvas.site);
    let raw = canvas.one(&format!("{place}{include}")).await.map_err(|fault| if fault.link.is_none() { fault.link("Open in Browser", &link) } else { fault })?;
    let mut detail = json!({"points_possible": raw["points_possible"], "submission": raw["submission"]});
    if what == "quiz" {
        // A quiz without a visible result is still worth reading.
        let answer = canvas.one(&format!("{place}/submissions")).await.unwrap_or_default();
        detail["attempt"] = answer["quiz_submissions"][0].clone();
    }
    let body = text(&raw, if what == "announcement" { "message" } else { "description" });
    detail["title"] = json!(raw["title"].as_str().unwrap_or(text(&raw, "name")));
    detail["body"] = json!(html::markdown(body, &format!("{}/", canvas.site), &[]));
    detail["doc"] = json!(google_copy(body));
    screen["detail"] = detail;
    Ok(())
}

fn entry_page(screen: &Value, view: &mut View) -> (String, Value) {
    let (entry, detail) = (&screen["entry"], &screen["detail"]);
    let title = Some(text(detail, "title")).filter(|title| !title.is_empty()).unwrap_or(text(entry, "title"));
    let body = match text(detail, "body") {
        "" => "_There are no further details._",
        body => body,
    };
    let mut actions = vec![view.action("Open in Browser", "open", format!("{}{}", text(screen, "site"), place(entry)))];
    actions.extend(detail["doc"].as_str().map(|doc| view.action("Copy Google Doc", "open", doc)));
    actions.push(kit::refresh(view));
    (title.into(), kit::detail(&format!("# {}\n\n{body}", ui::escape_markdown(title)), facts(entry, detail), actions))
}

// ---------------------------------------------------------------- modules

/// The title without remarks in brackets or after a colon.
fn short_title(title: &str) -> String {
    let bracket = title.char_indices().zip(title.chars().skip(1)).find(|((_, space), next)| space.is_whitespace() && *next == '(').map(|((at, _), _)| at);
    let title = &title[..bracket.unwrap_or(title.len())];
    let title = title.split(':').next().unwrap_or_default();
    ui::clean_line(&title.replace("PM", "pm"), 300)
}

/// The code of a recorded meeting, which teachers write into the title.
fn passcode(title: &str) -> Option<String> {
    let code: String = title.split_once("Passcode: ")?.1.chars().take_while(|c| !c.is_whitespace()).take(10).collect();
    (code.chars().count() >= 9).then_some(code)
}

fn module_item(raw: &Value, section: usize) -> Option<Value> {
    let (id, title) = (kit::show(&raw["id"]), text(raw, "title"));
    let file = if raw["type"] == "File" { kit::show(&raw["content_id"]) } else { String::new() };
    (!id.is_empty()).then(|| {
        json!({"id": id, "title": short_title(title), "type": kit::show(&raw["type"]), "url": text(raw, "html_url"), "file": file, "passcode": passcode(title), "section": section})
    })
}

async fn load_modules(ctx: &ExtensionContext, canvas: &Canvas, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let course = text(&screen["course"], "id").to_owned();
    let home = format!("{}/courses/{course}", canvas.site);
    let linked = |fault: Fault| if fault.link.is_none() { fault.link("Open Home Page", &home) } else { fault };
    let modules = canvas.all(&format!("/courses/{course}/modules?include[]=items&per_page=100")).await.map_err(linked)?;
    // Canvas leaves the items out when there are many.
    let without: Vec<usize> = (0..modules.len()).filter(|index| !modules[*index]["items"].is_array()).collect();
    let paths = without.iter().map(|index| format!("/courses/{course}/modules/{}/items?per_page=100", kit::show(&modules[*index]["id"]))).collect();
    let mut late = canvas.all_of(paths).await.into_iter();
    let (mut names, mut items) = (vec![], vec![]);
    for (index, module) in modules.iter().enumerate() {
        names.push(kit::show(&module["name"]));
        let rows = match module["items"].as_array() {
            Some(rows) => rows.clone(),
            None => late.next().unwrap_or(Ok(vec![])).map_err(linked)?,
        };
        items.extend(rows.iter().filter_map(|raw| module_item(raw, index)));
    }
    let store = sdk::read_store(ctx, "modules").await?;
    screen["saved"] = store[format!("{} {course}", canvas.site)].clone();
    screen["recents"] = json!(payload["preferences"]["showRecent"] != false);
    (screen["names"], screen["items"]) = (json!(names), json!(items));
    Ok(())
}

fn module_icon(item: &Value) -> Value {
    let title = text(item, "title").to_lowercase();
    let name = if CODE_FILES.iter().any(|end| title.ends_with(end)) {
        "code"
    } else if item["passcode"].is_string() {
        "key"
    } else {
        match text(item, "type") {
            "File" => "document",
            "Page" => "text",
            "Assignment" => "clipboard",
            "Quiz" => "quiz",
            "ExternalUrl" => "link",
            _ => "info",
        }
    };
    kit::icon(name, "secondary")
}

/// A row in the group "pinned", "recent" or "item"; `place` is its position there and how many there are.
fn module_row(item: &Value, group: &str, place: (usize, usize), home: &str, view: &mut View) -> Value {
    let (id, title) = (text(item, "id"), text(item, "title"));
    if text(item, "url").is_empty() {
        let actions = vec![kit::copy(view, "Copy Title", title, "Title Copied")];
        return Row { id: &format!("{group}-{id}"), title, actions, ..Row::default() }.build();
    }
    let mut act = |title: &str, verb: &str| view.action(title, verb, id);
    let mut actions = vec![act("Open in Browser", "visit")];
    if !text(item, "file").is_empty() {
        actions.push(act("Download File", "download"));
    }
    if item["passcode"].is_string() {
        actions.extend([act("Copy Passcode", "copy-code"), act("Paste Passcode", "paste-code")]);
    }
    if group == "pinned" {
        if place.0 > 0 {
            actions.push(act("Move Up in Pinned", "up"));
        }
        if place.0 + 1 < place.1 {
            actions.push(act("Move Down in Pinned", "down"));
        }
        actions.extend([act("Remove Pinned Item", "unpin"), act("Clear Pinned Items", "unpin-all")]);
    } else {
        actions.push(act("Pin Item", "pin"));
    }
    if group == "recent" {
        actions.extend([act("Remove Recent Item", "forget"), act("Clear Recent Items", "forget-all")]);
    }
    actions.extend([view.action("Open Home Page", "open", home), kit::refresh(view)]);
    Row { id: &format!("{group}-{id}"), title, icon: module_icon(item), actions, ..Row::default() }.build()
}

/// The item as loaded, which also knows its passcode, or as it was saved.
fn find_item(screen: &Value, id: &str) -> Option<Value> {
    let saved = &screen["saved"];
    [&screen["items"], &saved["pinned"], &saved["recent"]].into_iter().flat_map(kit::array).find(|item| text(item, "id") == id).cloned()
}

fn modules_page(screen: &Value, view: &mut View) -> (String, Value) {
    let course = &screen["course"];
    let home = format!("{}/courses/{}", text(screen, "site"), text(course, "id"));
    let items = kit::array(&screen["items"]);
    let mut children = vec![];
    if text(screen, "query").is_empty() {
        for (title, group) in [("Pinned", "pinned"), ("Recent", "recent")] {
            let saved = kit::array(&screen["saved"][group]);
            if group == "recent" && screen["recents"] != true {
                continue;
            }
            let rows = saved.iter().enumerate().map(|(index, item)| {
                let item = find_item(screen, text(item, "id")).unwrap_or_default();
                module_row(&item, group, (index, saved.len()), &home, view)
            });
            children.extend(kit::section(title, "", rows.collect()));
        }
    }
    let (found, more) = kit::visible(screen, items.iter(), |item| text(item, "title").to_owned());
    for part in found.chunk_by(|a, b| a["section"] == b["section"]) {
        let name = part[0]["section"].as_u64().and_then(|index| screen["names"][index as usize].as_str()).unwrap_or_default();
        children.extend(kit::section(name, "", part.iter().map(|item| module_row(item, "item", (0, 0), &home, view)).collect()));
    }
    if children.is_empty() {
        let title = if items.is_empty() { "This course does not have any modules" } else { "No Match" };
        let actions = [view.action("Open Home Page", "open", home), kit::refresh(view)];
        children.push(ui::empty("List.EmptyView", title, "", &actions));
    }
    (text(course, "name").into(), kit::list(children, kit::props(screen, "Search modules", more)))
}

/// Changes the pinned and recent items of a course and answers with the new ones.
async fn save(ctx: &ExtensionContext, screen: &mut Value, edit: impl FnOnce(&mut Vec<Value>, &mut Vec<Value>) + Send + 'static) -> Result<(), Fault> {
    let place = format!("{} {}", text(screen, "site"), text(&screen["course"], "id"));
    let key = place.clone();
    sdk::update_store(ctx, "modules", move |store| {
        let old = &store[key.as_str()];
        let (mut pinned, mut recent) = (kit::array(&old["pinned"]).to_vec(), kit::array(&old["recent"]).to_vec());
        edit(&mut pinned, &mut recent);
        store.as_object_mut().ok_or("The pinned items are damaged")?.insert(key, json!({"pinned": pinned, "recent": recent}));
        Ok(())
    })
    .await?;
    screen["saved"] = sdk::read_store(ctx, "modules").await?[place].clone();
    Ok(())
}

/// What is kept on disk of an item: everything but the passcode.
fn kept(item: &Value) -> Value {
    json!({"id": item["id"], "title": item["title"], "type": item["type"], "url": item["url"], "file": item["file"]})
}

async fn use_item(ctx: &ExtensionContext, verb: &str, item: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let code = text(item, "passcode");
    let said = match verb {
        "visit" => {
            ui::open_url(ctx, text(item, "url")).await?;
            None
        }
        "download" => {
            ui::open_url(ctx, &format!("{}/courses/{}/files/{}/download?download_frd=1", text(screen, "site"), text(&screen["course"], "id"), text(item, "file"))).await?;
            Some("Download Started")
        }
        "copy-code" => {
            kit::copy_text(ctx, code).await?;
            Some("Passcode Copied")
        }
        _ => {
            kit::paste(ctx, code).await?;
            None
        }
    };
    let limit = kit::setting(payload, "numRecent").and_then(|n| n.parse().ok()).unwrap_or(3usize).min(100);
    let item = kept(item);
    let remember = move |pinned: &mut Vec<Value>, recent: &mut Vec<Value>| {
        recent.retain(|one| one["id"] != item["id"]);
        if !pinned.iter().any(|one| one["id"] == item["id"]) {
            recent.insert(0, item);
        }
        recent.truncate(limit);
    };
    save(ctx, screen, remember).await?;
    Ok(said.map_or(After::Redraw, |said| After::Said(said.into())))
}

// ---------------------------------------------------------------- screens

async fn load_overview(canvas: &Canvas, screen: &mut Value) -> Result<(), Fault> {
    let courses = canvas.courses().await?;
    let paths = courses.iter().flat_map(|course| {
        let id = text(course, "id");
        [
            format!("/courses/{id}/assignments?order_by=due_at&bucket=future&include[]=submission&per_page=100"),
            format!("/announcements?context_codes[]=course_{id}&per_page=100"),
        ]
    });
    let answers = canvas.all_of(paths.collect()).await;
    let (asked, mut failed) = (answers.len(), vec![]);
    let (mut assignments, mut announcements) = (vec![], vec![]);
    for (index, answer) in answers.into_iter().enumerate() {
        let course = &courses[index / 2];
        match answer {
            Ok(rows) if index % 2 == 0 => {
                let coming = rows.iter().filter(|raw| when(text(raw, "due_at")).is_some_and(|due| due > Local::now()));
                assignments.extend(coming.filter_map(|raw| entry("assignment", course, raw, text(raw, "due_at"))));
            }
            Ok(rows) => announcements.extend(rows.iter().filter_map(|raw| {
                let date = raw["posted_at"].as_str().unwrap_or(text(raw, "created_at"));
                entry("announcement", course, raw, date)
            })),
            Err(fault) => failed.push(fault),
        }
    }
    screen["partly"] = json!(!failed.is_empty());
    if let Some(fault) = failed.pop().filter(|_| failed.len() + 1 >= asked) {
        return Err(fault);
    }
    (screen["courses"], screen["assignments"], screen["announcements"]) = (json!(courses), json!(assignments), json!(announcements));
    Ok(())
}

fn overview(screen: &Value, view: &mut View) -> (String, Value) {
    let site = text(screen, "site");
    let of = |group: &str, course: &str| -> Vec<&Value> { kit::array(&screen[group]).iter().filter(|entry| text(&entry["course"], "id") == course).collect() };
    let courses = kit::array(&screen["courses"]).iter().map(|course| {
        let (id, name) = (text(course, "id"), text(course, "name"));
        let actions = vec![
            view.action("See Modules", "push", json!({"kind": "modules", "search": "here", "course": course})),
            view.action("Open in Browser", "open", format!("{site}/courses/{id}")),
            view.action("See Assignments", "push", json!({"kind": "part", "title": "Assignments", "rows": of("assignments", id)})),
            view.action("See Announcements", "push", json!({"kind": "part", "title": "Announcements", "rows": of("announcements", id)})),
            kit::refresh(view),
        ];
        Row { id: &format!("course-{id}"), title: name, icon: kit::icon("book", text(course, "color")), actions, ..Row::default() }.build()
    });
    let note = if screen["partly"] == true { "Some courses did not answer completely" } else { "" };
    let mut children: Vec<Value> = kit::section("Courses", note, courses.collect()).into_iter().collect();
    for (title, group) in [("Assignments", "assignments"), ("Announcements", "announcements")] {
        let rows = kit::array(&screen[group]).iter().map(|entry| entry_row(entry, site, true, view)).collect();
        children.extend(kit::section(title, "", rows));
    }
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Courses", "Canvas names no active course for you.", &[kit::refresh(view)]));
    }
    ("Canvas".into(), kit::list(children, json!({"searchBarPlaceholder": "Search courses, assignments and announcements"})))
}

async fn load_feed(ctx: &ExtensionContext, canvas: &Canvas, screen: &mut Value) -> Result<(), Fault> {
    let courses = canvas.courses().await?;
    let day = |days: i64| Utc::now().checked_add_signed(TimeDelta::days(days)).unwrap_or_default().to_rfc3339_opts(SecondsFormat::Secs, true);
    let items = canvas.all(&format!("/planner/items?per_page=100&start_date={}&end_date={}", day(-3), day(20))).await?;
    let mut entries: Vec<Value> = items.iter().filter_map(|item| planned(item, &courses)).collect();
    let order = |entry: &Value| (text(entry, "day").to_owned(), text(&entry["course"], "name").to_lowercase(), when(text(entry, "date")));
    entries.sort_by_cached_key(order);
    screen["entries"] = json!(entries);
    let store = sdk::read_store(ctx, "feed").await?;
    screen["filter"] = json!(FILTERS.iter().map(|(value, _)| *value).find(|value| store["filter"] == *value).unwrap_or("all"));
    Ok(())
}

fn feed(screen: &Value, view: &mut View) -> (String, Value) {
    let filter = text(screen, "filter");
    let entries = kit::array(&screen["entries"]);
    let mut children = vec![view.dropdown("Filter", filter, "filter", FILTERS.into_iter())];
    let today = Local::now().date_naive();
    let chosen: Vec<&Value> = entries.iter().filter(|entry| passes(entry, filter)).collect();
    for part in chosen.chunk_by(|a, b| a["day"] == b["day"]) {
        let Ok(day) = text(part[0], "day").parse::<NaiveDate>() else { continue };
        let rows = part.iter().map(|entry| entry_row(entry, text(screen, "site"), false, view)).collect();
        children.extend(kit::section(&day.format("%A, %B %-d").to_string(), if day == today { "Today" } else { "" }, rows));
    }
    if children.len() == 1 {
        let title = if entries.is_empty() { "Nothing Is Planned" } else { "No Match" };
        children.push(ui::empty("List.EmptyView", title, "The feed covers the last 3 and the next 20 days.", &[kit::refresh(view)]));
    }
    ("Canvas Feed".into(), kit::list(children, json!({"searchBarPlaceholder": "Search the feed"})))
}

impl App for App_ {
    fn home(&self, command: &str) -> Value {
        json!({"kind": command})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let canvas = Canvas::new(payload)?;
        screen["site"] = json!(canvas.site);
        match text(screen, "kind") {
            "index" => load_overview(&canvas, screen).await,
            "feed" => load_feed(ctx, &canvas, screen).await,
            "view" => load_entry(&canvas, screen).await,
            "modules" => load_modules(ctx, &canvas, payload, screen).await,
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "index" => overview(screen, view),
            "feed" => feed(screen, view),
            "view" => entry_page(screen, view),
            "modules" => modules_page(screen, view),
            _ => {
                let title = text(screen, "title");
                let mut rows: Vec<Value> = kit::array(&screen["rows"]).iter().map(|entry| entry_row(entry, text(screen, "site"), true, view)).collect();
                if rows.is_empty() {
                    rows.push(ui::empty("List.EmptyView", &format!("No {title}"), "This course has none at the moment.", &[]));
                }
                (title.into(), kit::list(rows, json!({"searchBarPlaceholder": "Search"})))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "filter" {
            let filter = text(&payload["formValues"], "value").to_owned();
            screen["filter"] = json!(filter);
            sdk::update_store(ctx, "feed", move |store| {
                *store = json!({"filter": filter});
                Ok(())
            })
            .await?;
            return Ok(After::Redraw);
        }
        let id = data.as_str().unwrap_or_default().to_owned();
        let Some(item) = find_item(screen, &id) else { return Ok(After::Stay) };
        let said = match verb {
            "visit" | "download" | "copy-code" | "paste-code" => return use_item(ctx, verb, &item, payload, screen).await,
            "pin" => {
                let item = kept(&item);
                let pin = move |pinned: &mut Vec<Value>, recent: &mut Vec<Value>| {
                    recent.retain(|one| text(one, "id") != id);
                    pinned.retain(|one| text(one, "id") != id);
                    pinned.insert(0, item);
                };
                save(ctx, screen, pin).await?;
                "Item Pinned"
            }
            "up" | "down" => {
                let up = verb == "up";
                let step = move |pinned: &mut Vec<Value>, _: &mut Vec<Value>| {
                    let place = pinned.iter().position(|one| text(one, "id") == id);
                    let first = place.and_then(|place| if up { place.checked_sub(1) } else { Some(place) });
                    if let Some(first) = first.filter(|first| first + 1 < pinned.len()) {
                        pinned.swap(first, first + 1);
                    }
                };
                save(ctx, screen, step).await?;
                return Ok(After::Redraw);
            }
            "unpin" => {
                save(ctx, screen, move |pinned, _| pinned.retain(|one| text(one, "id") != id)).await?;
                "Pinned Item Removed"
            }
            "unpin-all" => {
                if !kit::confirm(ctx, "Clear the pinned items?", "All pins of this course are removed.", "Clear").await? {
                    return Ok(After::Stay);
                }
                save(ctx, screen, |pinned, _| pinned.clear()).await?;
                "Pinned Items Cleared"
            }
            "forget" => {
                save(ctx, screen, move |_, recent| recent.retain(|one| text(one, "id") != id)).await?;
                "Recent Item Removed"
            }
            "forget-all" => {
                save(ctx, screen, |_, recent| recent.clear()).await?;
                "Recent Items Cleared"
            }
            _ => return Ok(After::Stay),
        };
        Ok(After::Said(said.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_site_is_found_in_what_people_paste() {
        for raw in ["school.example.com", "https://school.example.com/courses/1", " http://School.example.com/ "] {
            assert_eq!(site(raw.trim()).as_deref(), Some("https://school.example.com"), "{raw}");
        }
        for bad in ["", "https://", "school", "a@b.example", "a b.example"] {
            assert_eq!(site(bad), None, "{bad}");
        }
        let header = "<https://a.example/x?page=1>; rel=\"current\",<https://a.example/x?page=2>; rel=\"next\"";
        assert_eq!((next_page(header), next_page("rel=next"), next_page("")), (Some("https://a.example/x?page=2"), None, None));
    }

    #[test]
    fn titles_of_modules() {
        assert_eq!(short_title("Lecture 3 PM (Zoom) x: y"), "Lecture 3 pm");
        assert_eq!(short_title("Лекция 👋: Passcode: abc123!@#"), "Лекция 👋");
        assert_eq!((short_title("(a) b"), short_title("")), ("(a) b".into(), String::new()));
        assert_eq!(passcode("R (Passcode: abc123!@#x)").as_deref(), Some("abc123!@#x"));
        assert_eq!((passcode("Passcode: short"), passcode("x")), (None, None));
    }

    #[test]
    fn planner_items_become_entries() {
        let courses = [json!({"id": "7", "name": "Физика", "color": "red"})];
        let item = |kind: &str, course: u64| json!({"plannable_type": kind, "course_id": course, "plannable_date": "2024-03-04T12:00:00Z", "submissions": false, "plannable": {"id": 5, "title": "T"}});
        let quiz = planned(&item("quiz", 7), &courses).unwrap();
        assert_eq!((text(&quiz, "day"), text(&quiz, "date"), place(&quiz)), ("2024-03-04", "2024-03-04T12:00:00Z", "/courses/7/quizzes/5".into()));
        assert!(planned(&item("quiz", 8), &courses).is_none() && planned(&item("wiki_page", 7), &courses).is_none() && planned(&json!(1), &courses).is_none());
        assert!(passes(&quiz, "todo") && passes(&quiz, "quiz") && !passes(&quiz, "done") && !passes(&quiz, "missing") && passes(&quiz, "all"));
    }

    #[test]
    fn the_copy_link_of_a_google_document() {
        let link = "https://docs.google.com/document/d/abc/copy";
        assert_eq!(google_copy(&format!("<a href=\"https://docs.google.com/document/d/x/edit\">x</a> <a href=\"{link}?usp=1\">y</a>")), Some(link));
        assert_eq!(google_copy("https://docs.google.com/document/d/x\" /copy"), None);
    }

    #[test]
    fn numbers_and_points() {
        let shown = [json!(10.0), json!(2.456), json!(1), Value::Null].map(|n| number(&n));
        assert_eq!(shown, [Some("10".into()), Some("2.46".into()), Some("1".into()), None]);
        assert_eq!((points("1"), points("0")), ("point", "points"));
    }
}
