//! Dida365: add tasks, look through open ones, complete and postpone them.
use crate::{
    kit::{self, array, field, id, refresh, text, After, App, Fault, Page, Row, View},
    time::{self, Zone},
};
use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime};
use regex::Regex;
use reqwest::Method;
use serde_json::{json, Value};
use std::sync::OnceLock;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.dida365.com/open/v1";
const TOKEN_PAGE: &str = "https://dida365.com/webapp#q/all/tasks?modalType=settings";
const DONE: i64 = 2;
/// One request each, so a pasted book does not become ten thousand tasks.
const MOST_LINES: usize = 100;

const PRIORITIES: [(&str, &str); 4] = [("0", "None"), ("1", "Low"), ("3", "Medium"), ("5", "High")];
const REMINDERS: [(&str, &str, &str); 7] = [
    ("none", "None", ""),
    ("at_due", "When it is due", "TRIGGER:PT0S"),
    ("5m", "5 minutes before", "TRIGGER:-PT5M"),
    ("10m", "10 minutes before", "TRIGGER:-PT10M"),
    ("30m", "30 minutes before", "TRIGGER:-PT30M"),
    ("1h", "1 hour before", "TRIGGER:-PT1H"),
    ("1d", "1 day before", "TRIGGER:-P1D"),
];
const POSTPONE: [(&str, &str); 6] = [
    ("Today", "today"),
    ("Tomorrow", "tomorrow"),
    ("Day After Tomorrow", "day_after_tomorrow"),
    ("This Weekend", "weekend"),
    ("Next Monday", "monday"),
    ("In a Week", "next_week"),
];

struct Dida {
    token: String,
    zone: Option<Zone>,
    command: String,
}

/// A date found in a text, and the pieces of the text it was made of.
#[derive(Debug, Default, PartialEq)]
struct Found {
    at: Option<NaiveDateTime>,
    timed: bool,
    pieces: Vec<String>,
}

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    // Only called with constant patterns, which the tests compile.
    cell.get_or_init(|| Regex::new(pattern).expect("constant pattern"))
}

/// The next `weekday` (Monday is 0). Today counts if `today_counts`.
fn weekday(today: NaiveDate, weekday: i64, today_counts: bool) -> NaiveDate {
    let days = (weekday - i64::from(today.weekday().num_days_from_monday())).rem_euclid(7);
    time::plus(today, if days == 0 && !today_counts { 7 } else { days })
}

fn find_day(raw: &str, today: NaiveDate) -> Option<(NaiveDate, String)> {
    static FULL: OnceLock<Regex> = OnceLock::new();
    static SHORT: OnceLock<Regex> = OnceLock::new();
    let number = |text: &str| text.parse::<u32>().unwrap_or_default();
    if let Some(m) = regex(&FULL, r"(?-u:\b)([0-9]{4})[-/]([0-9]{1,2})[-/]([0-9]{1,2})(?-u:\b)").captures(raw) {
        let day = NaiveDate::from_ymd_opt(m[1].parse().ok()?, number(&m[2]), number(&m[3]))?;
        return Some((day, m[0].to_owned()));
    }
    if let Some(m) = regex(&SHORT, r"(?-u:\b)([0-9]{1,2})[-/]([0-9]{1,2})(?-u:\b)").captures(raw) {
        if let Some(day) = NaiveDate::from_ymd_opt(today.year(), number(&m[1]), number(&m[2])) {
            return Some((day, m[0].to_owned()));
        }
    }
    let monday = weekday(today, 0, true);
    let weekend = weekday(today, 5, true);
    let words = [
        ("今天", today),
        ("今日", today),
        ("明天", time::plus(today, 1)),
        ("后天", time::plus(today, 2)),
        ("昨天", time::plus(today, -1)),
        ("下周一", weekday(today, 0, false)),
        ("下星期一", weekday(today, 0, false)),
        ("周一", monday),
        ("星期一", monday),
        ("周末", weekend),
        ("星期六", weekend),
        ("周六", weekend),
    ];
    words.into_iter().find(|(word, _)| raw.contains(word)).map(|(word, day)| (day, word.to_owned()))
}

fn find_time(raw: &str) -> Option<(NaiveTime, String)> {
    static CLOCK: OnceLock<Regex> = OnceLock::new();
    static WORDS: OnceLock<Regex> = OnceLock::new();
    if let Some(m) = regex(&CLOCK, r"(?-u:\b)([0-9]{1,2}):([0-9]{2})(?-u:\b)").captures(raw) {
        return Some((NaiveTime::from_hms_opt(m[1].parse().ok()?, m[2].parse().ok()?, 0)?, m[0].to_owned()));
    }
    let m = regex(&WORDS, r"(上午|早上|中午|下午|晚上)?\s*([0-9]{1,2})\s*[点时](半|:([0-9]{2}))?").captures(raw)?;
    let part = m.get(1).map_or("", |m| m.as_str());
    let hour: u32 = m[2].parse().ok()?;
    let afternoon = matches!(part, "下午" | "晚上") && hour < 12 || part == "中午" && hour < 11;
    let minute = match m.get(3).map(|m| m.as_str()) {
        Some("半") => 30,
        _ => m.get(4).and_then(|m| m.as_str().parse().ok()).unwrap_or_default(),
    };
    Some((NaiveTime::from_hms_opt(if afternoon { hour + 12 } else { hour }, minute, 0)?, m[0].trim().to_owned()))
}

/// Reads a date and time written the way people write them in Chinese to-do lists.
fn find_date(raw: &str, today: NaiveDate) -> Found {
    let (day, clock) = (find_day(raw, today), find_time(raw));
    if day.is_none() && clock.is_none() {
        return Found::default();
    }
    let timed = clock.is_some();
    let (day, mut pieces) = day.map_or((today, vec![]), |(day, piece)| (day, vec![piece]));
    let (clock, piece) = clock.unwrap_or_default();
    pieces.extend(Some(piece).filter(|p| !p.is_empty()));
    Found { at: Some(day.and_time(clock)), timed, pieces }
}

fn without(raw: &str, pieces: &[String]) -> String {
    let rest = pieces.iter().fold(raw.to_owned(), |rest, piece| rest.replacen(piece.as_str(), " ", 1));
    rest.split_whitespace().collect::<Vec<_>>().join(" ")
}

struct Line {
    title: String,
    source: String,
    found: Found,
}

/// One task for each line, without its bullet or number.
fn lines(raw: &str, today: NaiveDate) -> Vec<Line> {
    static BULLET: OnceLock<Regex> = OnceLock::new();
    let bullet = regex(&BULLET, r"^(?:[-*•\s]+|[0-9]{1,3}[.)、]\s*)+");
    raw.lines()
        .map(|line| bullet.replace(line.trim(), "").trim().to_owned())
        .filter(|line| !line.is_empty())
        .map(|source| {
            let found = find_date(&source, today);
            let title = without(&source, &found.pieces);
            let title: String = if title.is_empty() { &source } else { &title }.chars().take(220).collect();
            Line { title, source, found }
        })
        .collect()
}

fn preset(name: &str, today: NaiveDate) -> Option<NaiveDate> {
    Some(match name {
        "today" => today,
        "tomorrow" => time::plus(today, 1),
        "yesterday" => time::plus(today, -1),
        "day_after_tomorrow" => time::plus(today, 2),
        "weekend" => weekday(today, 5, true),
        "monday" => weekday(today, 0, false),
        "next_week" => time::plus(today, 7),
        _ => return None,
    })
}

fn group_name(task: &Value) -> &str {
    let name = text(task, "projectName").trim();
    if name.is_empty() || ["inbox", "收集箱", "收件箱"].contains(&name.to_lowercase().as_str()) { "Inbox" } else { name }
}

fn words(task: &Value) -> String {
    let mut words = ["title", "content", "desc", "dueDate", "projectName"].map(|key| text(task, key)).join(" ");
    for item in array(&task["items"]) {
        words += " ";
        words += text(item, "title");
    }
    words
}

fn priority(task: &Value) -> &'static str {
    let value = task["priority"].as_i64().unwrap_or_default().to_string();
    PRIORITIES.iter().find(|(v, _)| *v == value).map_or("None", |(_, name)| name)
}

fn done(item: &Value) -> bool {
    item["status"].as_i64() == Some(DONE)
}

fn find<'a>(screen: &'a Value, key: &str) -> Result<&'a Value, Fault> {
    array(&screen["rows"]).iter().find(|t| id(&t["id"]) == key).ok_or_else(Fault::unknown)
}

fn options(pairs: &[(&str, &str)]) -> Value {
    pairs.iter().map(|(value, title)| json!([value, title])).collect()
}

fn project_field(screen: &Value) -> Value {
    let mut options = vec![json!(["", "Inbox"])];
    options.extend(kit::pairs(&screen["projects"], "name").into_iter().map(|(id, name)| json!([id, name])));
    field("Dropdown", "projectId", "List", screen, json!(""), json!({"options": options}))
}

fn priority_field(screen: &Value) -> Value {
    field("Dropdown", "priority", "Priority", screen, json!("0"), json!({"options": options(&PRIORITIES)}))
}

impl Dida {
    fn zone(&self) -> Zone {
        self.zone.unwrap_or(Zone::System)
    }

    async fn call(token: String, method: Method, path: String, body: Option<Value>) -> Result<Value, Fault> {
        let url = format!("{API}{path}");
        let get = method == Method::GET;
        let request = move |body: Option<Value>| {
            let request = web::Request::new(method.clone(), url.clone()).bearer(&token);
            (token.clone(), request.body(body.map_or(web::Body::Empty, web::Body::Json)))
        };
        let (token, first) = request(body.clone());
        let reply = if get { kit::read(|| request(None).1).await? } else { kit::write(first).await? };
        kit::answer(reply, &[&token])
    }

    async fn projects(&self) -> Result<Vec<Value>, Fault> {
        let body = Self::call(self.token.clone(), Method::GET, "/project".into(), None).await?;
        let projects = kit::listed(&body, "")?.into_iter().filter(|p| p["closed"] != true);
        Ok(projects.map(|p| json!({"id": id(&p["id"]), "name": kit::short(text(&p, "name"))})).collect())
    }

    async fn tasks(&self, screen: &mut Value) -> Result<(), Fault> {
        let projects = self.projects().await?;
        let jobs = projects.iter().map(|p| Self::call(self.token.clone(), Method::GET, format!("/project/{}/data", kit::part(text(p, "id"))), None));
        let answers = kit::all(jobs.collect()).await;
        let failed = answers.iter().filter(|a| a.is_err()).count();
        let today = self.zone().now().date();
        let mut rows = vec![];
        for (project, answer) in projects.iter().zip(answers) {
            let data = match answer {
                Ok(data) => data,
                Err(fault) if failed == projects.len() => return Err(fault),
                Err(_) => continue,
            };
            for task in array(&data["tasks"]).iter().filter(|t| !done(t)) {
                let mut task = task.clone();
                if id(&task["projectId"]).is_empty() {
                    task["projectId"] = project["id"].clone();
                }
                task["projectName"] = project["name"].clone();
                let due = time::parse_moment(text(&task, "dueDate")).map(|t| self.zone().at(t).date());
                if self.command != "today-tasks" || due == Some(today) {
                    rows.push(task);
                }
            }
        }
        rows.sort_by_cached_key(|t| (group_name(t) != "Inbox", group_name(t).to_lowercase()));
        screen["rows"] = json!(rows);
        screen["failed"] = json!(failed);
        Ok(())
    }

    fn due(&self, task: &Value) -> String {
        let raw = text(task, "dueDate");
        match time::parse_moment(raw) {
            None if raw.is_empty() => "No date".into(),
            None => ui::clean_line(raw, 40),
            Some(t) if task["isAllDay"] == true => self.zone().at(t).format("%Y-%m-%d").to_string(),
            Some(t) => self.zone().at(t).format("%Y-%m-%d %H:%M").to_string(),
        }
    }

    fn list(&self, screen: &Value, view: &mut View) -> Page {
        let (rows, more) = kit::matching(screen, words);
        let postpone = self.command == "postpone-task";
        let update = refresh(view);
        let mut sections: Vec<(String, Vec<Value>)> = vec![];
        for task in rows {
            let key = id(&task["id"]);
            let mut actions = vec![];
            if postpone {
                actions.extend(POSTPONE.map(|(title, name)| view.action(title, "postpone", json!([key, name]))));
                actions.push(view.action("Other Date or Time", "push", json!({"kind": "date", "item": task})));
                actions.push(view.action("Clear Due Date", "postpone", json!([key, "none"])));
            } else {
                actions.push(view.action("Complete Task", "complete", json!(key)));
                if !array(&task["items"]).is_empty() {
                    actions.push(view.action("Open Checklist", "push", json!({"kind": "checklist", "item": task})));
                }
            }
            actions.push(kit::copy(view, "Copy Task Title", text(task, "title"), "Copied the title"));
            let ids = format!("taskId={key}\nprojectId={}\npriority={}", id(&task["projectId"]), priority(task));
            actions.push(kit::copy(view, "Copy Task ID", &ids, "Copied the ID"));
            actions.push(update.clone());
            let items = array(&task["items"]);
            let color = [("High", "red"), ("Medium", "orange"), ("Low", "blue")].into_iter().find(|(name, _)| *name == priority(task));
            let mut accessories: Vec<Value> = color.map(|(name, color)| kit::tag(name, color)).into_iter().collect();
            if !items.is_empty() {
                accessories.push(kit::note(format!("{}/{} \u{2713}", items.iter().filter(|i| done(i)).count(), items.len())));
            }
            accessories.push(kit::note(self.due(task)));
            let notes = [text(task, "content"), text(task, "desc")].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
            let mut row = Row {
                id: &key,
                title: text(task, "title"),
                subtitle: notes,
                icon: kit::icon(if postpone { "calendar" } else { "circle" }, "SecondaryText"),
                accessories,
                actions,
                ..Row::default()
            }
            .build();
            if !postpone {
                let list: Vec<String> = items.iter().map(|i| format!("- {} {}", if done(i) { "\u{2611}" } else { "\u{2610}" }, ui::escape_markdown(&kit::short(text(i, "title"))))).collect();
                let facts = [("List", group_name(task).to_owned()), ("Due", self.due(task)), ("Priority", priority(task).to_owned())];
                kit::aside(&mut row, &format!("{}\n\n{}", kit::prose(&ui::bounded(notes, 8000)), list.join("\n")), &facts);
            }
            let name = group_name(task).to_owned();
            match sections.last_mut().filter(|(title, _)| *title == name) {
                Some((_, rows)) => rows.push(row),
                None => sections.push((name, vec![row])),
            }
        }
        let mut children: Vec<Value> = sections.into_iter().map(|(name, rows)| ui::section(&name, rows)).collect();
        if let Some(failed) = screen["failed"].as_u64().filter(|n| *n > 0) {
            let title = format!("{failed} of your lists could not be loaded");
            children.insert(0, ui::list_item("failed-lists", &title, "Refresh to try again", None, vec![update.clone()]));
        }
        let searching = !text(screen, "query").is_empty();
        let (title, message) = match self.command.as_str() {
            _ if searching => ("No Matching Tasks", "Try other words."),
            "today-tasks" => ("Nothing Due Today", "Open tasks that are due today appear here."),
            _ => ("No Open Tasks", "Dida365 has no open tasks in your lists."),
        };
        let children = kit::rows_or(children, title, message, &[update]);
        let (title, hint) = match self.command.as_str() {
            "today-tasks" => ("Today's Tasks", "Search today's tasks"),
            "postpone-task" => ("Postpone Task", "Search a task to postpone"),
            _ => ("Tasks", "Search tasks"),
        };
        let mut props = kit::local(hint, more);
        props["isShowingDetail"] = json!(!postpone);
        Page::new(title, kit::list(children, props))
    }

    fn checklist(screen: &Value, view: &mut View) -> Page {
        let task = &screen["item"];
        let rows = array(&task["items"]).iter().enumerate().map(|(index, item)| {
            let title = if done(item) { "Reopen Item" } else { "Complete Item" };
            Row {
                id: &index.to_string(),
                title: text(item, "title"),
                icon: kit::icon(if done(item) { "check" } else { "circle" }, "SecondaryText"),
                actions: vec![view.action(title, "toggle", json!(index))],
                ..Row::default()
            }
            .build()
        });
        let rows = rows.collect();
        Page::new(kit::short(text(task, "title")), kit::list(rows, json!({"searchBarPlaceholder": "Search checklist"})))
    }

    fn add_form(screen: &Value, view: &mut View) -> Page {
        let choices = |raw: &[&str]| -> Value { raw.iter().map(|o| o.split_once('=').map_or(json!([o, o]), |(v, t)| json!([v, t]))).collect() };
        let days = choices(&["none=No date", "today=Today", "tomorrow=Tomorrow", "yesterday=Yesterday", "monday=Next Monday", "custom=Date below"]);
        let times = choices(&["none=No time", "morning=09:00", "noon=12:00", "evening=18:00", "night=21:00", "custom=Time below"]);
        let reminders: Value = REMINDERS.iter().map(|(value, title, _)| json!([value, title])).collect();
        let fields = vec![
            field("TextField", "title", "Title", screen, json!(""), json!({"required": true, "placeholder": "What needs to be done"})),
            project_field(screen),
            field("Dropdown", "duePreset", "Due Date", screen, json!("none"), json!({"options": days})),
            field("TextField", "customDueDate", "Date", screen, json!(""), json!({"placeholder": "YYYY-MM-DD or MM-DD"})),
            field("Dropdown", "dueTimePreset", "Due Time", screen, json!("none"), json!({"options": times})),
            field("TextField", "customDueTime", "Time", screen, json!(""), json!({"placeholder": "HH:MM"})),
            priority_field(screen),
            field("Dropdown", "reminder", "Reminder", screen, json!("none"), json!({"options": reminders})),
            field("TextArea", "content", "Notes", screen, json!(""), json!({})),
            field("TextArea", "checklist", "Checklist", screen, json!(""), json!({"placeholder": "One item per line"})),
        ];
        Page::new("Add Task", kit::form(fields, vec![view.submit("Create Task", "create", Value::Null)]))
    }

    fn clip_form(&self, screen: &Value, view: &mut View) -> Page {
        let tasks = lines(text(screen, "text"), self.zone().now().date());
        let preview = tasks.iter().take(8).map(|line| match line.found.at {
            Some(at) => format!("\u{2022} {}, due {}", line.title, at.format(if line.found.timed { "%Y-%m-%d %H:%M" } else { "%Y-%m-%d" })),
            None => format!("\u{2022} {}", line.title),
        });
        let mut preview = preview.collect::<Vec<_>>().join("\n");
        if tasks.len() > 8 {
            preview += &format!("\nand {} more", tasks.len() - 8);
        } else if tasks.is_empty() {
            preview = "The clipboard has no text. Type one task per line.".into();
        }
        let mut area = field("TextArea", "tasksText", "Tasks", &json!({}), json!(""), json!({"placeholder": "One task per line"}));
        area["props"]["value"] = screen["text"].clone();
        let fields = vec![area, kit::describe("Preview", &preview), project_field(screen), priority_field(screen)];
        Page::new("Tasks from Clipboard", kit::form(fields, vec![view.submit("Create Tasks", "create-all", Value::Null)]))
    }

    fn new_task(&self, screen: &mut Value, payload: &Value) -> Result<Value, Fault> {
        let entry = |name: &str| kit::entry(payload, name);
        let today = self.zone().now().date();
        let mut errors = vec![];
        if entry("title").is_empty() {
            errors.push(("title", "Enter a title".to_owned()));
        }
        let day = match entry("duePreset") {
            "custom" => {
                let day = find_day(entry("customDueDate"), today).map(|(day, _)| day);
                if day.is_none() {
                    errors.push(("customDueDate", "Enter a date like 2026-05-24 or 05-24".to_owned()));
                }
                day
            }
            name => preset(name, today),
        };
        let clock = match entry("dueTimePreset") {
            "morning" => NaiveTime::from_hms_opt(9, 0, 0),
            "noon" => NaiveTime::from_hms_opt(12, 0, 0),
            "evening" => NaiveTime::from_hms_opt(18, 0, 0),
            "night" => NaiveTime::from_hms_opt(21, 0, 0),
            "custom" => {
                let clock = NaiveTime::parse_from_str(entry("customDueTime"), "%H:%M").ok();
                if clock.is_none() {
                    errors.push(("customDueTime", "Enter a time like 09:30".to_owned()));
                }
                clock
            }
            _ => None,
        };
        if day.is_none() && clock.is_some() && errors.is_empty() {
            errors.push(("duePreset", "A due time needs a due date".to_owned()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let mut task = json!({
            "title": entry("title"),
            "timeZone": self.zone().name(),
            "isAllDay": day.is_some() && clock.is_none(),
            "priority": entry("priority").parse::<i64>().unwrap_or_default(),
        });
        if let Some(day) = day {
            task["dueDate"] = json!(self.zone().compact(day.and_time(clock.unwrap_or_default())));
        }
        for name in ["projectId", "content"] {
            if !entry(name).is_empty() {
                task[name] = json!(entry(name));
            }
        }
        if let Some((_, _, trigger)) = REMINDERS.iter().find(|(name, _, trigger)| *name == entry("reminder") && !trigger.is_empty()) {
            task["reminders"] = json!([trigger]);
        }
        let items: Vec<Value> = entry("checklist").lines().map(str::trim).filter(|l| !l.is_empty()).enumerate().map(|(n, title)| json!({"title": title, "sortOrder": n})).collect();
        if !items.is_empty() {
            task["items"] = json!(items);
        }
        Ok(task)
    }

    async fn create(&self, task: Value) -> Result<Value, Fault> {
        Self::call(self.token.clone(), Method::POST, "/task".into(), Some(task)).await
    }

    /// Sends a whole task back, as the service expects.
    async fn update(&self, mut task: Value) -> Result<Value, Fault> {
        if let Some(fields) = task.as_object_mut() {
            fields.remove("projectName");
        }
        Self::call(self.token.clone(), Method::POST, format!("/task/{}", kit::part(&id(&task["id"]))), Some(task)).await
    }

    async fn create_all(&self, screen: &mut Value, payload: &Value) -> Result<After, Fault> {
        let entry = |name: &str| kit::entry(payload, name).to_owned();
        kit::typed(screen, payload);
        screen["text"] = json!(entry("tasksText"));
        let tasks = lines(&entry("tasksText"), self.zone().now().date());
        if tasks.is_empty() {
            return Err(Fault::titled("No Tasks", "Type one task per line."));
        }
        if tasks.len() > MOST_LINES {
            return Err(Fault::titled("Too Many Lines", format!("Create at most {MOST_LINES} tasks at once; there are {}.", tasks.len())));
        }
        let jobs = tasks.iter().map(|line| {
            let mut task = json!({"title": line.title, "content": line.source, "timeZone": self.zone().name(), "priority": entry("priority").parse::<i64>().unwrap_or_default()});
            if let Some(at) = line.found.at {
                task["dueDate"] = json!(self.zone().compact(at));
                task["isAllDay"] = json!(!line.found.timed);
            }
            if !entry("projectId").is_empty() {
                task["projectId"] = json!(entry("projectId"));
            }
            Self::call(self.token.clone(), Method::POST, "/task".into(), Some(task))
        });
        let results = kit::all(jobs.collect()).await;
        let failed: Vec<&str> = tasks.iter().zip(&results).filter(|(_, r)| r.is_err()).map(|(t, _)| t.source.as_str()).collect();
        let created = results.len() - failed.len();
        let Some(fault) = results.iter().find_map(|r| r.as_ref().err()) else {
            return Ok(After::Finished(json!({"title": format!("Created {created} {}", if created == 1 { "Task" } else { "Tasks" }), "message": "You find them in Dida365."})));
        };
        // Only what was not created stays in the form, so a second try makes no copies.
        screen["text"] = json!(failed.join("\n"));
        Err(Fault { title: format!("Created {created}, {} failed", failed.len()), ..fault.clone() })
    }

    async fn postpone(&self, mut task: Value, at: Option<NaiveDateTime>, timed: bool) -> Result<Value, Fault> {
        match at {
            Some(at) => {
                task["dueDate"] = json!(self.zone().compact(at));
                task["isAllDay"] = json!(!timed);
            }
            None => {
                for name in ["dueDate", "startDate", "isAllDay"] {
                    task[name] = Value::Null;
                }
            }
        }
        task["timeZone"] = json!(self.zone().name());
        self.update(task.clone()).await?;
        Ok(task)
    }
}

fn swap(screen: &mut Value, key: &str, new: Option<Value>) {
    if let Some(rows) = screen["rows"].as_array_mut() {
        if let Some(index) = rows.iter().position(|t| id(&t["id"]) == key) {
            match new {
                Some(new) => rows[index] = new,
                None => drop(rows.remove(index)),
            }
        }
    }
}

impl App for Dida {
    fn home(&self, _: &Value) -> Value {
        match self.command.as_str() {
            "add-task" => json!({"kind": "add"}),
            "clipboard-to-task" => json!({"kind": "clip"}),
            _ => json!({"kind": "tasks", "local": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.token.is_empty() {
            let message = "Create an API token in Dida365 on the web: open Settings, then Account & Security, scroll to API Token (API 口令) and choose Manage. Enter it in the extension settings.";
            return Err(Fault::setup("API Token Needed", message, Some(("Open Dida365 Settings", TOKEN_PAGE))));
        }
        if self.zone.is_none() {
            return Err(Fault::setup("Unknown Time Zone", "Choose a time zone in the extension settings.", None));
        }
        match text(screen, "kind") {
            "tasks" => self.tasks(screen).await,
            "add" | "clip" => {
                if screen["kind"] == "clip" && screen["text"].is_null() {
                    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.unwrap_or_default();
                    screen["text"] = json!(ui::bounded(reply.as_str().or(reply["text"].as_str()).unwrap_or_default(), 100_000));
                }
                screen["projects"] = json!(self.projects().await?);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "add" => Self::add_form(screen, view),
            "clip" => self.clip_form(screen, view),
            "checklist" => Self::checklist(screen, view),
            "date" => {
                let fields = vec![
                    field("TextField", "customDate", "Date", screen, json!(""), json!({"placeholder": "2026-05-24, 05-24, 明天, 周一", "required": true})),
                    field("TextField", "customTime", "Time", screen, json!(""), json!({"placeholder": "09:30, 上午9点, 下午3点"})),
                ];
                Page::new(kit::short(text(&screen["item"], "title")), kit::form(fields, vec![view.submit("Change Due Date", "date", Value::Null)]))
            }
            _ => self.list(screen, view),
        }
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "create" => {
                let task = self.new_task(screen, payload)?;
                kit::typed(screen, payload);
                self.create(task).await?;
                Ok(After::Finished(json!({"title": "Task Created", "message": kit::entry(payload, "title")})))
            }
            "create-all" => self.create_all(screen, payload).await,
            "complete" => {
                let key = id(&data);
                let project = id(&find(screen, &key)?["projectId"]);
                let path = format!("/project/{}/task/{}/complete", kit::part(&project), kit::part(&key));
                Self::call(self.token.clone(), Method::POST, path, None).await?;
                swap(screen, &key, None);
                Ok(After::Said("Task Completed".into(), String::new()))
            }
            "postpone" => {
                let (key, name) = (id(&data[0]), data[1].as_str().unwrap_or_default());
                let at = preset(name, self.zone().now().date()).map(time::midnight);
                let task = self.postpone(find(screen, &key)?.clone(), at, false).await?;
                let said = at.map_or("Due date cleared".to_owned(), |at| format!("Due {}", at.format("%Y-%m-%d")));
                swap(screen, &key, Some(task));
                Ok(After::Said(said, String::new()))
            }
            "date" => {
                let today = self.zone().now().date();
                let raw = kit::entry(payload, "customDate");
                let mut found = find_date(raw, today);
                let clock = kit::entry(payload, "customTime");
                let mut errors = vec![];
                if found.at.is_none() {
                    errors.push(("customDate", "Enter a date like 2026-05-24, 05-24, 明天 or 周一".to_owned()));
                }
                if !clock.is_empty() {
                    match (find_time(clock), found.at) {
                        (Some((clock, _)), Some(at)) => found = Found { at: Some(at.date().and_time(clock)), timed: true, pieces: vec![] },
                        (None, _) => errors.push(("customTime", "Enter a time like 09:30 or 下午3点".to_owned())),
                        _ => {}
                    }
                }
                if !errors.is_empty() {
                    return Err(kit::invalid(screen, payload, &errors));
                }
                kit::typed(screen, payload);
                self.postpone(screen["item"].clone(), found.at, found.timed).await?;
                Ok(After::Done("Due Date Changed".into(), String::new()))
            }
            "toggle" => {
                let index = data.as_u64().unwrap_or(u64::MAX) as usize;
                let mut task = screen["item"].clone();
                let item = task["items"].as_array_mut().and_then(|items| items.get_mut(index)).ok_or_else(Fault::unknown)?;
                let open = done(item);
                item["status"] = json!(if open { 0 } else { DONE });
                let new = self.update(task.clone()).await?;
                if new["items"].is_array() {
                    task["items"] = new["items"].clone();
                }
                screen["item"] = task;
                screen["stale"] = json!(true);
                Ok(After::Said(if open { "Item Reopened" } else { "Item Completed" }.into(), String::new()))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let app = Dida {
        token: text(preferences, "apiToken").trim().to_owned(),
        zone: Zone::find(text(preferences, "timeZone")),
        command: command.to_owned(),
    };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(raw: &str) -> NaiveDate {
        NaiveDate::parse_from_str(raw, "%Y-%m-%d").unwrap()
    }

    fn at(raw: &str) -> Option<NaiveDateTime> {
        NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M").ok()
    }

    #[test]
    fn dates_are_found_in_chinese_and_in_numbers() {
        // A Sunday.
        let today = day("2026-05-24");
        for (raw, expected) in [
            ("明天上午9点 提交报告", "2026-05-25 09:00"),
            ("后天下午3点半开会", "2026-05-26 15:30"),
            ("昨天", "2026-05-23 00:00"),
            ("周一 12:05", "2026-05-25 12:05"),
            ("下周一", "2026-05-25 00:00"),
            ("周末", "2026-05-30 00:00"),
            ("2026/7/1 交房租", "2026-07-01 00:00"),
            ("交房租07-01", "2026-07-01 00:00"),
            ("中午1点", "2026-05-24 13:00"),
            ("晚上8点", "2026-05-24 20:00"),
        ] {
            assert_eq!(find_date(raw, today).at, at(expected), "{raw}");
        }
        for raw in ["", "Купить хлеб 😀", "99-99", "25:00", "30点", "2026-02-30"] {
            assert_eq!(find_date(raw, today).at, None, "{raw}");
        }
        assert_eq!(weekday(day("2026-05-25"), 0, false), day("2026-06-01"));
        assert_eq!(weekday(day("2026-05-25"), 0, true), day("2026-05-25"));
    }

    #[test]
    fn a_line_becomes_a_task() {
        let tasks = lines("- 明天上午 9点 提交报告\r\n\n2) Хлеб\n• 今天\n3 apples\n", day("2026-05-24"));
        let titles: Vec<&str> = tasks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["提交报告", "Хлеб", "今天", "3 apples"]);
        assert!(tasks[0].found.timed && !tasks[2].found.timed && tasks[1].found.at.is_none());
        assert_eq!(lines(&"ж".repeat(500), day("2026-05-24"))[0].title.chars().count(), 220);
    }

    #[test]
    fn a_new_task_carries_only_what_was_entered() {
        let dida = Dida { token: "t".into(), zone: Zone::find("Asia/Shanghai"), command: "add-task".into() };
        let values = json!({"title": " Хлеб ", "duePreset": "custom", "customDueDate": "2026-05-24", "dueTimePreset": "custom", "customDueTime": "9:30",
                            "priority": "5", "reminder": "1h", "checklist": "a\n\n b ", "content": "", "projectId": ""});
        let task = dida.new_task(&mut json!({}), &json!({"formValues": values})).unwrap();
        assert_eq!(task, json!({"title": "Хлеб", "dueDate": "2026-05-24T09:30:00+0800", "timeZone": "Asia/Shanghai", "isAllDay": false, "priority": 5,
                                "reminders": ["TRIGGER:-PT1H"], "items": [{"title": "a", "sortOrder": 0}, {"title": "b", "sortOrder": 1}]}));
        let mut screen = json!({});
        assert!(dida.new_task(&mut screen, &json!({"formValues": {"duePreset": "custom", "customDueDate": "нет"}})).is_err());
        assert!(screen["errors"]["title"].is_string() && screen["errors"]["customDueDate"].is_string());
    }
}
