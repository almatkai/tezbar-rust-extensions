//! Timers for tasks and projects, the list of time logs, projects and a Markdown report.
mod book;
mod report;

use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    tray::{self, Menu, Wish},
    when,
};
use book::{Draft, Log, Project, Stopped, FILE};
use chrono::{DateTime, Datelike, Local, NaiveDate, TimeDelta, Utc};
use report::Frame;
use serde_json::{json, Value};
use std::{collections::{BTreeMap, HashMap}, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const NEW_PROJECT: &str = "create_new";
const MINUTE: &str = "%Y-%m-%d %H:%M";
const FRAMES: [(&str, &str); 3] = [("this_month", "This Month"), ("last_month", "Last Month"), ("custom", "Custom")];

struct Timer {
    command: String,
    interval: i64,
}

fn interval(preferences: &Value) -> i64 {
    text(preferences, "roundingInterval").trim().parse().ok().filter(|minutes| (1..=1440).contains(minutes)).unwrap_or(15)
}

/// What to add to a message about a timer that ended without the user asking for it.
fn aside(stopped: &Stopped) -> String {
    match stopped {
        Stopped::Nothing => String::new(),
        Stopped::Discarded => " The timer before ran for less than 1 min and was removed.".into(),
        Stopped::Saved { guessed: true, label, minutes } => format!(" {}", unknown_length(label, *minutes)),
        Stopped::Saved { label, .. } => format!(" {label} was stopped."),
    }
}

fn unknown_length(label: &str, minutes: i64) -> String {
    format!("The clock was set back while {label} ran, so it was saved with {}. Please correct it.", book::clock(minutes))
}

/// Title, message and whether it is good news.
fn ended(stopped: &Stopped) -> (String, String, bool) {
    match stopped {
        Stopped::Nothing => ("No Timer Is Running".into(), String::new(), false),
        Stopped::Discarded => ("Discarded".into(), "Time logs shorter than 1 min are removed".into(), false),
        Stopped::Saved { label, minutes, guessed: true } => ("Check This Time Log".into(), unknown_length(label, *minutes), false),
        Stopped::Saved { label, minutes, .. } => (format!("{label} timer stopped"), format!("Saved {}", book::clock(*minutes)), true),
    }
}

/// "Today", "Yesterday" or the day of the week for days of this week, which starts on Monday.
fn natural(day: NaiveDate, today: NaiveDate) -> String {
    if day == today {
        return "Today".into();
    }
    if Some(day) == today.pred_opt() {
        return "Yesterday".into();
    }
    if day.iso_week() == today.iso_week() { day.format("%A").to_string() } else { String::new() }
}

/// Months counted from year zero.
fn month(day: NaiveDate) -> i32 {
    day.year().saturating_mul(12).saturating_add(i32::try_from(day.month0()).unwrap_or(0))
}

/// How much of a month is over, as a small pie.
fn pie(month_of: NaiveDate, today: NaiveDate) -> &'static str {
    if month(month_of) != month(today) {
        return "●";
    }
    match today.day() * 8 / Frame::month(today, 0).to.day() {
        0 => "○",
        1..=2 => "◔",
        3..=4 => "◑",
        5..=7 => "◕",
        _ => "●",
    }
}

fn dot(project: Option<&Project>) -> Value {
    kit::glyph("●", project.map_or("secondarytext", |project| &project.color))
}

fn when_and_long(day: NaiveDate, today: NaiveDate, minutes: i64) -> Vec<Value> {
    vec![kit::note(natural(day, today)), kit::note(day.format("%d/%m").to_string()), kit::note(book::clock(minutes))]
}

/// Actions every row of the time logs has.
struct Common {
    add: String,
    switch: String,
}

struct Logs<'a> {
    screen: &'a Value,
    projects: Vec<Project>,
    today: NaiveDate,
    /// One project, or `None` for all.
    filter: Option<String>,
    common: Common,
}

impl Logs<'_> {
    fn project(&self, id: Option<&str>) -> Option<&Project> {
        self.projects.iter().find(|project| Some(project.id.as_str()) == id)
    }

    /// With one project chosen, its name is not repeated.
    fn title(&self, log: &Log) -> String {
        let task = if log.task.is_empty() { "Untitled Time Log" } else { &log.task };
        match self.project(log.project.as_deref()).filter(|_| self.filter.is_none()) {
            Some(project) => format!("{} — {task}", project.name),
            None => task.to_owned(),
        }
    }

    fn row(&self, id: &str, title: &str, log: &Log, minutes: i64, mut actions: Vec<String>) -> Value {
        actions.extend([self.common.add.clone(), self.common.switch.clone()]);
        Row { id, title, icon: dot(self.project(log.project.as_deref())), accessories: when_and_long(log.day(), self.today, minutes), actions, ..Row::default() }.build()
    }

    fn change_actions(&self, view: &mut View, logs: &[&Log], title: &str) -> Vec<String> {
        let mut ids = vec![];
        if let [log] = logs {
            ids.push(view.action("Edit Time Log", "push", json!({"view": "log-form", "id": log.id})));
        }
        let which: Vec<&str> = logs.iter().map(|log| log.id.as_str()).collect();
        ids.push(kit::danger(view, if logs.len() == 1 { "Delete Time Log" } else { "Delete Time Logs" }, "delete", json!({"ids": which, "label": title})));
        kit::key(view, &["ctrl"], "x");
        ids
    }

    /// One row for the time logs of a day with the same project and task.
    fn finished(&self, view: &mut View, logs: &[&Log]) -> Option<Value> {
        let first = logs.first()?;
        let mut title = self.title(first);
        if logs.len() > 1 {
            title.push_str(&format!(" [x{}]", logs.len()));
        }
        let mut actions = vec![view.action("Resume", "resume", json!({"task": first.task, "project": first.project}))];
        actions.extend(self.change_actions(view, logs, &title));
        Some(self.row(&first.id, &title, first, logs.iter().map(|log| log.minutes()).sum(), actions))
    }

    fn running(&self, view: &mut View, log: &Log, now: DateTime<Utc>) -> Value {
        let title = self.title(log);
        let mut actions = vec![view.action("Stop Timer", "stop", Value::Null)];
        actions.extend(self.change_actions(view, &[log], &title));
        ui::section("Active Timer", vec![self.row(&log.id, &title, log, book::elapsed(log, now), actions)])
    }

    /// The logs of one month in rows of one log each, or of one day, project and task each.
    fn groups<'b>(&self, logs: &[&'b Log]) -> Vec<Vec<&'b Log>> {
        if self.screen["book"]["viewMode"] != "monthly" {
            return logs.iter().map(|log| vec![*log]).collect();
        }
        let mut places = HashMap::new();
        let mut groups: Vec<Vec<&Log>> = vec![];
        for log in logs {
            let place = *places.entry((log.day(), &log.project, &log.task)).or_insert(groups.len());
            match groups.get_mut(place) {
                Some(group) => group.push(log),
                None => groups.push(vec![log]),
            }
        }
        groups
    }

    fn total(&self, first: &Log, minutes: i64) -> Value {
        Row {
            id: &format!("total-{}", month(first.day())),
            title: "Total Hours",
            icon: kit::glyph(pie(first.day(), self.today), "primarytext"),
            accessories: vec![kit::note(book::clock(minutes))],
            actions: vec![self.common.add.clone(), self.common.switch.clone()],
            ..Row::default()
        }
        .build()
    }
}

fn draw_logs(screen: &Value, view: &mut View) -> Page {
    let book = &screen["book"];
    let daily = book["viewMode"] == "monthly";
    let add = view.action("Add Time Log", "push", json!({"view": "log-form"}));
    kit::key(view, &["cmd"], "n");
    let switch = view.action(
        if daily { "Switch to Detailed View" } else { "Switch to Daily Summary" },
        "mode",
        json!(if daily { "detailed" } else { "monthly" }),
    );
    kit::key(view, &["cmd"], "d");
    let (all, projects) = (book::logs(book), book::projects(book));
    // A project that was deleted no longer filters.
    let filter = projects.iter().find(|project| screen["project"] == project.id).map(|project| project.id.clone());
    let logs = Logs { screen, projects, today: Local::now().date_naive(), filter, common: Common { add: add.clone(), switch: switch.clone() } };

    let oldest = month(logs.today).saturating_sub(screen["months"].as_i64().and_then(|n| i32::try_from(n).ok()).unwrap_or(3) - 1);
    let query = text(screen, "query").to_lowercase();
    let mut months: BTreeMap<i32, Vec<&Log>> = BTreeMap::new();
    for log in all.iter().filter(|log| !log.active && month(log.day()) >= oldest) {
        if log.task.to_lowercase().contains(&query) && (logs.filter.is_none() || logs.filter == log.project) {
            months.entry(month(log.day())).or_default().push(log);
        }
    }
    let mut sections = vec![];
    if let Some(active) = all.iter().find(|log| log.active) {
        sections.push(logs.running(view, active, Utc::now()));
    }
    let mut room = kit::limit(screen);
    let mut more = false;
    for found in months.values().rev() {
        let Some(first) = found.first().filter(|_| room > 0) else {
            more = true;
            break;
        };
        let groups = logs.groups(found);
        more = groups.len() > room;
        let mut rows = vec![logs.total(first, found.iter().map(|log| log.minutes()).sum())];
        rows.extend(groups.iter().take(room).filter_map(|group| logs.finished(view, group)));
        room = room.saturating_sub(groups.len());
        sections.push(ui::section(&first.start.with_timezone(&Local).format("%B %Y").to_string(), rows));
    }
    let broken = book::unreadable(book);
    if !more && all.iter().any(|log| !log.active && month(log.day()) < oldest) {
        let older = view.action("Load Previous Time Logs", "older", Value::Null);
        sections.push(ui::section("Previous Months", vec![Row { id: "older", title: "Load Previous Time Logs", icon: json!("raycast-arrowdown"), actions: vec![older], ..Row::default() }.build()]));
    }
    if broken > 0 {
        let title = format!("{} cannot be read and stay in the file", kit::count(broken, "time log"));
        sections.push(ui::section("Problems", vec![Row { id: "broken", title: &title, icon: json!("raycast-warning"), ..Row::default() }.build()]));
    }
    if sections.is_empty() {
        sections.push(ui::empty("List.EmptyView", "No Time Logs", "Start a timer or add a time log by hand.", &[add, switch]));
    }
    let options = std::iter::once(("all", "All Projects")).chain(logs.projects.iter().map(|project| (project.id.as_str(), project.name.as_str())));
    let menu = view.dropdown("Filter by Project", logs.filter.as_deref().unwrap_or("all"), "filter", options);
    let mut root = kit::list(sections, kit::searched(screen, "Search time logs…", more));
    root["props"]["searchBarAccessory"] = menu;
    Page::new("Time Logs", root)
}

fn draw_projects(screen: &Value, view: &mut View) -> Page {
    let add = view.action("Add New Project", "push", json!({"view": "project-form"}));
    kit::key(view, &["cmd"], "n");
    let mut rows: Vec<Value> = book::projects(&screen["book"])
        .iter()
        .map(|project| {
            let edit = view.action("Edit Project", "push", json!({"view": "project-form", "id": project.id}));
            let delete = kit::danger(view, "Delete Project", "delete-project", json!({"id": project.id, "name": project.name}));
            kit::key(view, &["ctrl"], "x");
            Row { id: &project.id, title: &project.name, icon: dot(Some(project)), actions: vec![edit, add.clone(), delete], ..Row::default() }.build()
        })
        .collect();
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No Projects", "Add your first project to get started.", &[add]));
    }
    Page::new("Projects", kit::list(rows, json!({"searchBarPlaceholder": "Search projects…"})))
}

fn draw_project_form(screen: &Value, view: &mut View) -> Page {
    let old = book::projects(&screen["book"]).into_iter().find(|project| screen["id"] == project.id);
    let color = old.as_ref().map_or(book::BLUE, |project| &project.color);
    let mut options: Vec<Value> = book::COLORS.iter().map(|(name, value)| json!([value, name])).collect();
    // A project made by "Start Timer" may have any colour.
    if !book::COLORS.iter().any(|(_, value)| *value == color) {
        options.push(json!([color, "Current Color"]));
    }
    let fields = vec![
        kit::field("TextField", "name", "Name", screen, json!(old.as_ref().map(|project| &project.name)), json!({"placeholder": "Enter project name", "required": true})),
        kit::field("Dropdown", "color", "Color", screen, json!(color), json!({"options": options})),
    ];
    let save = view.submit("Save Project", "save-project", Value::Null);
    Page::new(if old.is_some() { "Edit Project" } else { "New Project" }, kit::form(fields, vec![save]))
}

/// The log a form edits, with the texts its fields start with.
struct Start {
    log: Option<Log>,
    began: String,
    long: String,
}

impl Timer {
    fn start_of(&self, screen: &Value) -> Start {
        let log = book::logs(&screen["book"]).into_iter().find(|log| screen["id"] == log.id);
        let began = match &log {
            Some(log) => log.start.with_timezone(&Local).format(MINUTE).to_string(),
            // Set when the form opened, so it does not move on while the user types.
            None => text(screen, "now").to_owned(),
        };
        let long = book::clock(log.as_ref().filter(|log| !log.active).map_or(self.interval, Log::minutes));
        Start { log, began, long }
    }

    fn draw_log_form(&self, screen: &Value, view: &mut View) -> Page {
        let start = self.start_of(screen);
        let active = start.log.as_ref().is_some_and(|log| log.active);
        let projects = book::projects(&screen["book"]);
        let chosen = screen["values"]["project"].as_str().or(start.log.as_ref().and_then(|log| log.project.as_deref())).unwrap_or("none");
        let chosen = if projects.iter().any(|project| project.id == chosen) { chosen } else { "none" };
        let mut options = vec![json!(["none", "Unassigned"])];
        options.extend(projects.iter().map(|project| json!([project.id, project.name])));
        options.push(json!([NEW_PROJECT, "Create New Project…"]));
        // The fields call back so that a new project can be made without losing what was typed.
        let mut fields = vec![
            kit::field("TextField", "description", "Task", screen, json!(start.log.as_ref().map(|log| &log.task)), json!({"placeholder": "What did you work on?", "actionId": kit::live(view, "description")})),
            kit::field("Dropdown", "project", "Project", screen, json!(chosen), json!({"options": options, "value": chosen, "actionId": kit::live(view, "project")})),
        ];
        if !active {
            fields.push(kit::field("TextField", "duration", "Duration", screen, json!(start.long), json!({"placeholder": "Hours and minutes as HH:MM", "actionId": kit::live(view, "duration")})));
        }
        fields.push(kit::field("DatePicker", "startDateTime", "Start Date & Time", screen, json!(start.began), json!({"placeholder": "2026-03-05 14:30", "actionId": kit::live(view, "startDateTime")})));
        if !active {
            let typed = |field: &str, default: &str| screen["values"][field].as_str().unwrap_or(default).to_owned();
            let end = when::moment(&typed("startDateTime", &start.began))
                .zip(book::typed(&typed("duration", &start.long)))
                .and_then(|(from, minutes)| from.checked_add_signed(TimeDelta::minutes(self.rounded(&start, minutes))));
            let end = end.map_or("—".into(), |end| end.format(MINUTE).to_string());
            fields.push(kit::describe("End Date & Time", &format!("{end}\nA new duration is rounded up to full {} min.", self.interval)));
        }
        let save = view.submit("Save Time Log", "save-log", Value::Null);
        Page::new(if start.log.is_some() { "Edit Time Log" } else { "Add Time Log" }, kit::form(fields, vec![save]))
    }

    /// A duration the user did not change stays as it is.
    fn rounded(&self, start: &Start, minutes: i64) -> i64 {
        if start.log.is_some() && book::typed(&start.long) == Some(minutes) { minutes } else { book::round(minutes, self.interval) }
    }

    async fn save_log(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let start = self.start_of(screen);
        let active = start.log.as_ref().is_some_and(|log| log.active);
        let task = ui::clean_line(text(form, "description"), 2000);
        let mut errors = vec![];
        if start.log.is_some() && task.is_empty() {
            errors.push(("description", "Say what you worked on".to_owned()));
        }
        let minutes = book::typed(text(form, "duration")).filter(|minutes| *minutes > 0);
        if !active && minutes.is_none() {
            errors.push(("duration", "Enter hours and minutes, for example 01:30".to_owned()));
        }
        // The form shows no seconds. An unchanged time keeps the ones it has.
        let began = text(form, "startDateTime").trim();
        let from = match &start.log {
            Some(log) if began == start.began => Some(log.start),
            _ => when::moment(began).map(|moment| moment.with_timezone(&Utc)),
        };
        if from.is_none() {
            errors.push(("startDateTime", "Enter a date and time, for example 2026-03-05 14:30".to_owned()));
        }
        let (Some(from), true) = (from, errors.is_empty()) else {
            return Err(kit::invalid(screen, payload, &errors));
        };
        let unchanged = start.log.is_some() && minutes == book::typed(&start.long);
        let draft = Draft {
            task,
            project: Some(text(form, "project")).filter(|id| !["", "none", NEW_PROJECT].contains(id)).map(str::to_owned),
            start: from,
            minutes: minutes.filter(|_| !active && !unchanged).map(|minutes| self.rounded(&start, minutes)),
        };
        let id = start.log.map(|log| log.id);
        let title = if id.is_some() { "Time Log Updated" } else { "Time Log Added" };
        FILE.change(ctx, move |store| book::save(store, id.as_deref(), &draft, Utc::now())).await?;
        tray::wake();
        Ok(After::Done(title.into(), String::new()))
    }

    async fn stop(&self, ctx: &ExtensionContext) -> Result<Stopped, Fault> {
        let interval = self.interval;
        let stopped = FILE.change(ctx, move |store| book::stop(store, Utc::now(), interval)).await?;
        tray::wake();
        Ok(stopped)
    }

    /// The command "Start Timer". Without a project it is the task alone.
    async fn begin(&self, ctx: &ExtensionContext, arguments: &Value) -> Result<String, Fault> {
        let (task, typed) = (ui::clean_line(text(arguments, "description"), 2000), ui::clean_line(text(arguments, "project"), 500));
        let interval = self.interval;
        let said = FILE.change(ctx, move |store| {
            let now = Utc::now();
            let (mut id, mut name) = (None, String::new());
            if !typed.is_empty() {
                let project = match book::find_project(store, &typed) {
                    Some(project) => project.id,
                    None => {
                        let color = book::COLORS[usize::from(kit::new_id()?.as_bytes()[0]) % book::COLORS.len()].1;
                        book::save_project(store, None, &typed, color, now)?
                    }
                };
                name = book::project_name(store, Some(&project)).unwrap_or_default();
                id = Some(project);
            }
            let stopped = book::start(store, now, interval, &task, id.as_deref())?;
            let what = [name.as_str(), task.as_str()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" — ");
            Ok(format!("{what} timer started.{}", aside(&stopped)))
        })
        .await?;
        tray::wake();
        Ok(said)
    }
}

fn draw_export(screen: &Value, view: &mut View) -> Page {
    let today = Local::now().date_naive();
    let frame = screen["values"]["timeFrame"].as_str().unwrap_or("this_month");
    let mut projects = vec![json!(["all", "All Projects"])];
    projects.extend(book::projects(&screen["book"]).iter().map(|project| json!([project.id, project.name])));
    let frames = FRAMES.map(|(value, title)| json!([value, title]));
    let mut fields = vec![
        kit::field("Dropdown", "project", "Project", screen, json!("all"), json!({"options": projects})),
        kit::field("Dropdown", "timeFrame", "Time Frame", screen, json!(frame), json!({"options": frames, "value": frame, "actionId": kit::live(view, "timeFrame")})),
    ];
    if frame == "custom" {
        let first = Frame::month(today, 0).from;
        let mut day = |id: &str, title: &str, day: NaiveDate| fields.push(kit::field("DatePicker", id, title, screen, json!(day.to_string()), json!({"placeholder": "2026-03-05", "type": "date"})));
        day("startDate", "Start Date", first);
        day("endDate", "End Date", today);
    }
    fields.push(kit::field("Checkbox", "dailySummary", "Format", screen, json!(true), json!({"label": "Export Daily Summary"})));
    fields.push(kit::describe("", "The daily summary adds up the same tasks of a day."));
    let export = view.submit("Export to Clipboard", "export", Value::Null);
    Page::new("Export Time Logs", kit::form(fields, vec![export]))
}

fn frame(screen: &mut Value, payload: &Value) -> Result<Frame, Fault> {
    let today = Local::now().date_naive();
    let form = &payload["formValues"];
    match text(form, "timeFrame") {
        "last_month" => Ok(Frame::month(today, 1)),
        "custom" => {
            let hint = "Enter a day, for example 2026-03-05".to_owned();
            match (when::day(text(form, "startDate")), when::day(text(form, "endDate"))) {
                (Some(from), Some(to)) if from <= to => Ok(Frame { from, to }),
                (Some(_), Some(_)) => Err(kit::invalid(screen, payload, &[("endDate", "The end is before the start".into())])),
                (None, _) => Err(kit::invalid(screen, payload, &[("startDate", hint)])),
                _ => Err(kit::invalid(screen, payload, &[("endDate", hint)])),
            }
        }
        _ => Ok(Frame::month(today, 0)),
    }
}

impl App for Timer {
    fn home(&self) -> Value {
        match self.command.as_str() {
            "viewProjects" => json!({"view": "projects"}),
            "exportLogs" => json!({"view": "export"}),
            _ => json!({"view": "logs", "server": true, "query": "", "project": "all", "months": 3}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["searching"] == true && screen["book"].is_object() && screen["fault"].is_null() {
            return Ok(());
        }
        let book = FILE.read(ctx).await?;
        if screen["view"] == "log-form" {
            if let Some(id) = screen["id"].as_str() {
                if !book::logs(&book).iter().any(|log| log.id == id) {
                    return Err(Fault::titled("Time Log Not Found", "This time log was deleted in the meantime."));
                }
            } else if screen["now"].is_null() {
                kit::set(screen, "now", json!(Local::now().format(MINUTE).to_string()));
            }
            // A project that was just made in the form above is the chosen one.
            let made = screen["made"].take();
            if made.is_string() {
                kit::choose(screen, "project", made);
            }
        }
        kit::set(screen, "book", book);
        Ok(())
    }

    /// Follows the running timer and changes made from the menu bar.
    async fn tick(&self, ctx: &ExtensionContext, screen: &mut Value) -> bool {
        if screen["view"] != "logs" {
            return false;
        }
        let Ok(book) = FILE.read(ctx).await else { return false };
        let shown = json!(book::active(&book).map(|log| book::elapsed(&log, Utc::now())));
        let changed = screen["book"] != book || screen["elapsed"] != shown;
        kit::set(screen, "book", book);
        kit::set(screen, "elapsed", shown);
        changed
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "view") {
            "projects" => draw_projects(screen, view),
            "project-form" => draw_project_form(screen, view),
            "log-form" => self.draw_log_form(screen, view),
            "export" => draw_export(screen, view),
            _ => draw_logs(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let value = form["value"].clone();
        match verb {
            "filter" => {
                kit::set(screen, "project", value);
                kit::set(screen, "limit", Value::Null);
                Ok(After::Redraw)
            }
            "older" => {
                let months = screen["months"].as_i64().unwrap_or(3).saturating_add(2);
                kit::set(screen, "months", json!(months));
                Ok(After::Redraw)
            }
            "mode" => {
                FILE.change(ctx, move |store| {
                    kit::set(store, "viewMode", data);
                    Ok(())
                })
                .await?;
                Ok(After::Reload)
            }
            "resume" => {
                let interval = self.interval;
                let stopped = FILE.change(ctx, move |store| {
                    // The project may have been deleted since the list was drawn.
                    let project = data["project"].as_str().filter(|id| book::project_name(store, Some(id)).is_some());
                    book::start(store, Utc::now(), interval, text(&data, "task"), project)
                })
                .await?;
                tray::wake();
                Ok(After::Changed("Timer Started".into(), aside(&stopped).trim().into(), true))
            }
            "stop" => {
                let (title, message, good) = ended(&self.stop(ctx).await?);
                Ok(After::Changed(title, message, good))
            }
            "delete" => {
                let ids: Vec<String> = kit::array(&data["ids"]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
                let label = kit::clip(text(&data, "label"), 200);
                let (title, question) = match ids.len() {
                    1 => ("Delete Time Log", format!("Delete \"{label}\"? This cannot be undone.")),
                    many => ("Delete Time Logs", format!("Delete {many} time logs of \"{label}\"? This cannot be undone.")),
                };
                if !kit::confirm(ctx, title, &question, "Delete").await? {
                    return Ok(After::Stay);
                }
                let gone = FILE.change(ctx, move |store| book::delete(store, &ids)).await?;
                tray::wake();
                Ok(After::Changed(format!("{} Deleted", kit::count(gone, "Time Log")), label, true))
            }
            "project" if value == NEW_PROJECT => Ok(After::Push(json!({"view": "project-form"}))),
            "description" => {
                kit::choose(screen, verb, value);
                Ok(After::Stay)
            }
            "project" | "duration" | "startDateTime" | "timeFrame" => {
                kit::choose(screen, verb, value);
                Ok(After::Redraw)
            }
            "save-log" => self.save_log(ctx, payload, screen).await,
            "save-project" => {
                let (name, color) = (ui::clean_line(text(form, "name"), 500), text(form, "color").to_owned());
                if name.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("name", "Enter a name for the project".into())]));
                }
                let id = screen["id"].as_str().map(str::to_owned);
                let title = if id.is_some() { "Project Updated" } else { "Project Created" };
                let color = if color.is_empty() { book::BLUE.to_owned() } else { color };
                let made = FILE.change(ctx, move |store| book::save_project(store, id.as_deref(), &name, &color, Utc::now())).await?;
                tray::wake();
                kit::set(screen, "result", json!(made));
                Ok(After::Done(title.into(), String::new()))
            }
            "delete-project" => {
                let (id, name) = (text(&data, "id").to_owned(), kit::clip(text(&data, "name"), 200));
                let question = format!("Delete the project \"{name}\"? Its time logs stay and become unassigned. This cannot be undone.");
                if !kit::confirm(ctx, "Delete Project", &question, "Delete").await? {
                    return Ok(After::Stay);
                }
                FILE.change(ctx, move |store| book::delete_project(store, &id)).await?;
                tray::wake();
                Ok(After::Changed("Project Deleted".into(), name, true))
            }
            "export" => {
                let frame = frame(screen, payload)?;
                kit::set(screen, "values", form.clone());
                kit::set(screen, "errors", Value::Null);
                let project = Some(text(form, "project")).filter(|id| !id.is_empty()).unwrap_or("all");
                let report = report::markdown(&FILE.read(ctx).await?, project, &frame, form["dailySummary"] != false).map_err(|why| Fault::titled("Nothing to Export", why))?;
                ui::copy_text(ctx, &report, "").await?;
                Ok(After::Said("Exported".into(), "The time logs were copied to the clipboard as Markdown".into(), true))
            }
            _ => Ok(After::Redraw),
        }
    }
}

/// The running timer in the menu bar; without one there is no item.
pub struct Running;

impl tray::Source for Running {
    const KEY: &'static str = "menuBarTimer";
    const NAME: &'static str = "The Timer";
    const EVERY: Duration = Duration::from_secs(20);

    async fn build(ctx: &ExtensionContext, _wish: &Wish) -> Result<Option<Menu>, String> {
        let book = FILE.read(ctx).await.map_err(|fault| fault.message)?;
        let Some(log) = book::active(&book) else { return Ok(None) };
        let project = book::project_name(&book, log.project.as_deref()).unwrap_or("Unassigned".into());
        let task = if log.task.is_empty() { "No Description" } else { &log.task };
        let mut menu = Menu::named("Active Timer");
        // Short enough that the time at the end is never cut off.
        menu.title = format!("{} — {} · {}", kit::clip(&project, 25), kit::clip(task, 40), book::clock(book::elapsed(&log, Utc::now())));
        menu.action("Stop Timer", json!({"stop": log.id}));
        Ok(Some(menu))
    }

    async fn clicked(ctx: &ExtensionContext, wish: &Wish, data: &Value) -> Result<(), String> {
        let (id, interval) = (data["stop"].clone(), interval(&wish.preferences));
        // Only the timer that was shown is stopped, not one that was started since.
        let stopped = FILE.change(ctx, move |store| match book::active(store) {
            Some(log) if id == log.id => book::stop(store, Utc::now(), interval),
            _ => Ok(Stopped::Nothing),
        })
        .await?;
        if stopped != Stopped::Nothing {
            let (title, message, _) = ended(&stopped);
            // The timer is stopped, whether or not the notice can be shown.
            let _ = ctx.host("host.notifications.show", json!({"id": "timer", "title": title, "body": message})).await;
        }
        Ok(())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let timer = Timer { command: command.into(), interval: interval(&payload["preferences"]) };
    if op != "extension:run-command" {
        return kit::serve(&timer, ctx, op, payload, state).await;
    }
    let wish = Wish { access: Value::Null, preferences: json!({"roundingInterval": text(&payload["preferences"], "roundingInterval")}) };
    if command == "menuBarTimer" {
        return tray::enable::<Running>(ctx, wish).await;
    }
    tray::follow(ctx, wish).await?;
    match command {
        "startTimer" => {
            let project = text(&payload["argumentValues"], "project").trim();
            if project == "?" || project.eq_ignore_ascii_case("list") {
                return list_projects(ctx, state).await;
            }
            Ok(sdk::no_view(&timer.begin(ctx, &payload["argumentValues"]).await?))
        }
        "stopTimer" => match ended(&timer.stop(ctx).await?) {
            (title, message, false) if message.is_empty() => Err(title),
            (title, message, _) => Ok(sdk::no_view(&format!("{title}. {message}"))),
        },
        _ => kit::serve(&timer, ctx, op, payload, state).await,
    }
}

/// The projects with the numbers that "Start Timer" accepts.
async fn list_projects(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let projects = book::projects(&FILE.read(ctx).await?);
    let mut rows: Vec<Value> = projects
        .iter()
        .enumerate()
        .map(|(index, project)| Row { id: &project.id, title: &format!("{}. {}", index + 1, project.name), icon: dot(Some(project)), ..Row::default() }.build())
        .collect();
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No Projects", "Type a name as the project to make one.", &[]));
    }
    Ok(View::default().finish(state, "Projects", kit::list(rows, json!({"searchBarPlaceholder": "Use a number or a name as the project"}))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(raw: &str) -> NaiveDate {
        when::day(raw).unwrap()
    }

    #[test]
    fn days_near_today_have_names() {
        // A Wednesday.
        let today = day("2026-03-04");
        let names = ["2026-03-04", "2026-03-03", "2026-03-02", "2026-03-01", "2026-03-08", "2026-03-09"].map(|raw| natural(day(raw), today));
        assert_eq!(names, ["Today", "Yesterday", "Monday", "", "Sunday", ""]);
        assert_eq!(natural(day("2026-03-01"), day("2026-03-02")), "Yesterday");
        assert_eq!(month(day("2026-01-01")) - month(day("2025-12-31")), 1);
        assert_eq!((pie(day("2026-03-01"), day("2026-03-02")), pie(day("2026-03-01"), day("2026-03-31")), pie(day("2026-02-01"), today)), ("○", "●", "●"));
    }

    #[test]
    fn the_interval_is_a_sane_number() {
        assert_eq!(["30", "", "0", "x", "-5"].map(|raw| interval(&json!({"roundingInterval": raw}))), [30, 15, 15, 15, 15]);
    }

    #[test]
    fn months_are_drawn_with_their_total() {
        let now = Local::now().format("%Y-%m-%dT00:00").to_string();
        let end = Local::now().format("%Y-%m-%dT01:30").to_string();
        let log = |id: &str, task: &str| json!({"id": id, "description": task, "startTime": now, "endTime": end, "isActive": false});
        let mut screen = json!({"query": "", "project": "gone", "months": 3, "book": {"timeEntries": [log("1", "Чай"), log("2", "Чай"), log("3", "")], "viewMode": "monthly"}});
        let drawn = |screen: &Value| draw_logs(screen, &mut View::default()).root.to_string();
        let shown = drawn(&screen);
        assert!(shown.contains("Чай [x2]") && shown.contains("Untitled Time Log") && shown.contains("04:30") && shown.contains("03:00"), "{shown}");
        kit::set(&mut screen, "query", json!("чай"));
        assert!(!drawn(&screen).contains("Untitled"));
        kit::set(&mut screen, "book", json!({}));
        assert!(drawn(&screen).contains("No Time Logs"));
        let many: Vec<Value> = (0..250).map(|n| log(&n.to_string(), "x")).collect();
        kit::set(&mut screen, "query", json!(""));
        kit::set(&mut screen, "book", json!({"timeEntries": many}));
        assert_eq!(drawn(&screen).matches("\"id\":").count(), 101);
        assert!(drawn(&screen).contains("\"hasMore\":true"));
    }
}
