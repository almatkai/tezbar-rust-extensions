//! The user's time logs and projects in one file. Every change is one atomic update of that file,
//! so two commands cannot overwrite each other's entries. Entries this version cannot read stay in
//! the file as they are.
use crate::{kit::{self, text}, store::{list as part, Store}, when};
use chrono::{DateTime, Local, NaiveDate, TimeDelta, Utc};
use serde_json::{json, Value};
use tezbar_port_kit::ui;

pub static FILE: Store = Store { name: "time-logs", what: "your time logs", lists: &["timeEntries", "projects"] };
/// The colours a new project may get, and the ones the form offers.
pub const COLORS: [(&str, &str); 7] = [
    ("Red", "#E5484D"),
    ("Orange", "#F2802B"),
    ("Yellow", "#E2B203"),
    ("Green", "#30A46C"),
    ("Blue", "#3E8EF7"),
    ("Purple", "#8E4EC6"),
    ("Magenta", "#D6409F"),
];
pub const BLUE: &str = COLORS[4].1;

#[derive(Debug, Clone, PartialEq)]
pub struct Log {
    pub id: String,
    pub task: String,
    pub start: DateTime<Utc>,
    pub end: Option<DateTime<Utc>>,
    pub active: bool,
    pub project: Option<String>,
}

impl Log {
    fn read(value: &Value) -> Option<Self> {
        let id = text(value, "id");
        let start = when::moment(text(value, "startTime"))?.with_timezone(&Utc);
        (!id.is_empty()).then(|| Self {
            id: id.into(),
            task: ui::clean_line(text(value, "description"), 2000),
            start,
            end: when::moment(text(value, "endTime")).map(|end| end.with_timezone(&Utc)),
            active: value["isActive"] == true,
            project: value["projectId"].as_str().filter(|id| !id.is_empty()).map(str::to_owned),
        })
    }

    /// Whole minutes from start to end.
    pub fn minutes(&self) -> i64 {
        self.end.map_or(0, |end| between(self.start, end))
    }

    pub fn day(&self) -> NaiveDate {
        self.start.with_timezone(&Local).date_naive()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub color: String,
}

fn between(start: DateTime<Utc>, end: DateTime<Utc>) -> i64 {
    end.signed_duration_since(start).num_minutes().max(0)
}

/// Minutes rounded up to full intervals.
pub fn round(minutes: i64, interval: i64) -> i64 {
    if minutes <= 0 || interval <= 0 {
        return minutes.max(0);
    }
    let parts = minutes / interval + i64::from(minutes % interval != 0);
    parts.saturating_mul(interval)
}

/// "HH:MM".
pub fn clock(minutes: i64) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// The minutes of a typed "H:MM" or "HH:MM". A forgotten timer can also have hundreds of hours.
pub fn typed(raw: &str) -> Option<i64> {
    let (hours, minutes) = raw.trim().split_once(':')?;
    let digits = |part: &str, most: usize| (1..=most).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit());
    if !digits(hours, 4) || !digits(minutes, 2) || minutes.len() != 2 {
        return None;
    }
    let (hours, minutes): (i64, i64) = (hours.parse().ok()?, minutes.parse().ok()?);
    (minutes < 60).then_some(hours * 60 + minutes)
}

/// All readable entries, newest first.
pub fn logs(store: &Value) -> Vec<Log> {
    let mut logs: Vec<Log> = kit::array(&store["timeEntries"]).iter().filter_map(Log::read).collect();
    logs.sort_by_key(|log| std::cmp::Reverse(log.start));
    logs
}

/// How many entries are kept in the file but cannot be shown.
pub fn unreadable(store: &Value) -> usize {
    kit::array(&store["timeEntries"]).iter().filter(|value| Log::read(value).is_none()).count()
}

pub fn projects(store: &Value) -> Vec<Project> {
    let read = |value: &Value| {
        let (id, name) = (text(value, "id"), ui::clean_line(text(value, "name"), 500));
        (!id.is_empty()).then(|| Project {
            id: id.into(),
            name: if name.is_empty() { "Untitled Project".into() } else { name },
            color: text(value, "color").into(),
        })
    };
    kit::array(&store["projects"]).iter().filter_map(read).collect()
}

pub fn project_name(store: &Value, id: Option<&str>) -> Option<String> {
    projects(store).into_iter().find(|project| Some(project.id.as_str()) == id).map(|project| project.name)
}

pub fn active(store: &Value) -> Option<Log> {
    logs(store).into_iter().find(|log| log.active)
}

/// Minutes a running timer shows. A clock that was set back shows zero.
pub fn elapsed(log: &Log, now: DateTime<Utc>) -> i64 {
    between(log.start, now)
}

/// "<project> — <task>".
pub fn label(store: &Value, log: &Log, untitled: &str) -> String {
    let task = if log.task.is_empty() { untitled } else { &log.task };
    match project_name(store, log.project.as_deref()) {
        Some(project) => format!("{project} — {task}"),
        None => task.to_owned(),
    }
}

/// What happened to the timer that was running.
#[derive(Debug, PartialEq)]
pub enum Stopped {
    Nothing,
    /// It ran for less than a minute and was removed.
    Discarded,
    Saved { label: String, minutes: i64, guessed: bool },
}

/// Ends the running timer. When the clock was set back while it ran, its length is unknown: the
/// entry is kept with one interval instead of being taken for a short one and removed.
pub fn stop(store: &mut Value, now: DateTime<Utc>, interval: i64) -> Result<Stopped, String> {
    let view = store.clone();
    let mut done = Stopped::Nothing;
    part(store, "timeEntries")?.retain_mut(|entry| {
        let Some(log) = Log::read(entry).filter(|log| log.active) else { return true };
        let guessed = now < log.start;
        let ran = between(log.start, now);
        if !guessed && ran < 1 {
            done = Stopped::Discarded;
            return false;
        }
        let minutes = round(ran.max(1), interval);
        let end = log.start.checked_add_signed(TimeDelta::minutes(minutes)).unwrap_or(log.start);
        kit::set(entry, "isActive", json!(false));
        kit::set(entry, "endTime", json!(when::iso(end)));
        done = Stopped::Saved { label: label(&view, &log, "Untitled"), minutes, guessed };
        true
    });
    Ok(done)
}

/// Stops the running timer and starts a new one.
pub fn start(store: &mut Value, now: DateTime<Utc>, interval: i64, task: &str, project: Option<&str>) -> Result<Stopped, String> {
    let stopped = stop(store, now, interval)?;
    let mut entry = json!({
        "id": kit::new_id()?, "description": ui::clean_line(task, 2000), "startTime": when::iso(now), "endTime": null,
        "isActive": true, "createdAt": when::iso(now),
    });
    if let Some(project) = project {
        kit::set(&mut entry, "projectId", json!(project));
    }
    part(store, "timeEntries")?.push(entry);
    Ok(stopped)
}

/// The project a user means by a number in the list, an id, a name or a part of a name.
pub fn find_project(store: &Value, typed: &str) -> Option<Project> {
    let mut all = projects(store);
    let wanted = typed.trim().to_lowercase();
    let index = match wanted.parse::<usize>() {
        Ok(number) if number >= 1 && number <= all.len() => Some(number - 1),
        _ => all
            .iter()
            .position(|project| project.id == typed.trim() || project.name.to_lowercase() == wanted)
            .or_else(|| all.iter().position(|project| project.name.to_lowercase().contains(&wanted))),
    };
    index.map(|index| all.swap_remove(index))
}

/// Adds a project or changes the one with `id`. Answers with its id.
pub fn save_project(store: &mut Value, id: Option<&str>, name: &str, color: &str, now: DateTime<Utc>) -> Result<String, String> {
    let name = ui::clean_line(name, 500);
    let list = part(store, "projects")?;
    if let Some(id) = id {
        let project = list.iter_mut().find(|project| text(project, "id") == id).ok_or("This project no longer exists")?;
        kit::set(project, "name", json!(name));
        kit::set(project, "color", json!(color));
        return Ok(id.into());
    }
    let id = kit::new_id()?;
    list.push(json!({"id": id, "name": name, "color": color, "createdAt": when::iso(now)}));
    Ok(id)
}

/// Removes a project; its time logs stay and become unassigned.
pub fn delete_project(store: &mut Value, id: &str) -> Result<(), String> {
    part(store, "projects")?.retain(|project| text(project, "id") != id);
    for entry in part(store, "timeEntries")? {
        if entry["projectId"] == id {
            if let Some(entry) = entry.as_object_mut() {
                entry.remove("projectId");
            }
        }
    }
    Ok(())
}

/// What a form says about one time log.
pub struct Draft {
    pub task: String,
    pub project: Option<String>,
    pub start: DateTime<Utc>,
    /// `None` keeps the length the log has.
    pub minutes: Option<i64>,
}

/// Adds a finished time log or changes the one with `id`.
pub fn save(store: &mut Value, id: Option<&str>, draft: &Draft, now: DateTime<Utc>) -> Result<(), String> {
    let list = part(store, "timeEntries")?;
    let end = |minutes: i64| -> Result<Value, String> {
        let end = draft.start.checked_add_signed(TimeDelta::minutes(minutes)).ok_or("That time is out of range")?;
        Ok(json!(when::iso(end)))
    };
    let project = draft.project.as_ref().map(|id| json!(id));
    let Some(id) = id else {
        let mut entry = json!({
            "id": kit::new_id()?, "description": draft.task, "startTime": when::iso(draft.start), "endTime": end(draft.minutes.unwrap_or(0))?,
            "isActive": false, "createdAt": when::iso(now),
        });
        if let Some(project) = project {
            kit::set(&mut entry, "projectId", project);
        }
        list.push(entry);
        return Ok(());
    };
    let entry = list.iter_mut().find(|entry| text(entry, "id") == id).ok_or("This time log no longer exists")?;
    let old = Log::read(entry).ok_or("This time log cannot be read")?;
    kit::set(entry, "description", json!(draft.task));
    if draft.start != old.start {
        kit::set(entry, "startTime", json!(when::iso(draft.start)));
    }
    // A timer that was stopped while its form was open keeps the length it got.
    if !old.active && (draft.start != old.start || draft.minutes.is_some()) {
        kit::set(entry, "endTime", end(draft.minutes.unwrap_or(old.minutes()))?);
    }
    match (project, entry.as_object_mut()) {
        (Some(project), Some(entry)) => {
            entry.insert("projectId".into(), project);
        }
        (None, Some(entry)) => {
            entry.remove("projectId");
        }
        _ => {}
    }
    Ok(())
}

/// Removes the time logs with these ids and answers how many there were.
pub fn delete(store: &mut Value, ids: &[String]) -> Result<usize, String> {
    let list = part(store, "timeEntries")?;
    let before = list.len();
    list.retain(|entry| !ids.iter().any(|id| text(entry, "id") == id));
    Ok(before - list.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(raw: &str) -> DateTime<Utc> {
        when::moment(raw).unwrap().with_timezone(&Utc)
    }

    fn running(start: &str) -> Value {
        json!({"timeEntries": [{"id": "1", "description": "Отчёт 🎵", "startTime": start, "endTime": null, "isActive": true, "projectId": "p"}], "projects": [{"id": "p", "name": "Дом", "color": "#fff"}]})
    }

    #[test]
    fn time_is_rounded_up() {
        assert_eq!([0, 1, 15, 16, 61].map(|m| round(m, 15)), [0, 15, 15, 30, 75]);
        assert_eq!((round(7, 0), round(-5, 15), round(i64::MAX, 15)), (7, 0, i64::MAX));
        assert_eq!((clock(75), clock(6000)), ("01:15".into(), "100:00".into()));
        assert_eq!([typed("1:05"), typed(" 02:30 "), typed(&clock(6000))], [Some(65), Some(150), Some(6000)]);
        for bad in ["", "1", "1:5", "1:60", "12345:00", "-1:00", "+1:00", "١:٠٠", "1:00:00"] {
            assert_eq!(typed(bad), None, "{bad}");
        }
    }

    #[test]
    fn stopping_saves_or_discards() {
        let mut store = running("2026-03-05T10:00:00Z");
        let done = stop(&mut store, at("2026-03-05T10:16:59Z"), 15).unwrap();
        assert_eq!(done, Stopped::Saved { label: "Дом — Отчёт 🎵".into(), minutes: 30, guessed: false });
        assert_eq!(store["timeEntries"][0]["endTime"], "2026-03-05T10:30:00.000Z");
        assert_eq!(stop(&mut store, at("2026-03-05T11:00:00Z"), 15).unwrap(), Stopped::Nothing);
        assert_eq!(store["timeEntries"].as_array().unwrap().len(), 1);
        let mut store = running("2026-03-05T10:00:00Z");
        assert_eq!(stop(&mut store, at("2026-03-05T10:00:59Z"), 15).unwrap(), Stopped::Discarded);
        assert_eq!(store["timeEntries"], json!([]));
    }

    #[test]
    fn a_clock_set_back_loses_nothing() {
        let mut store = running("2026-03-05T10:00:00Z");
        assert_eq!(elapsed(&active(&store).unwrap(), at("2026-03-05T08:00:00Z")), 0);
        let done = stop(&mut store, at("2026-03-05T08:00:00Z"), 15).unwrap();
        assert!(matches!(done, Stopped::Saved { minutes: 15, guessed: true, .. }));
        assert_eq!(logs(&store)[0].minutes(), 15);
    }

    #[test]
    fn a_new_timer_ends_the_old_one() {
        let mut store = running("2026-03-05T10:00:00Z");
        start(&mut store, at("2026-03-05T11:00:00Z"), 15, " Новая\nзадача ", None).unwrap();
        let logs = logs(&store);
        assert_eq!((logs.len(), logs[0].task.as_str(), logs[0].active, logs[1].active, logs[1].minutes()), (2, "Новая задача", true, false, 60));
        assert!(logs[0].project.is_none());
    }

    #[test]
    fn projects_are_found_by_number_name_or_part() {
        let store = json!({"projects": [{"id": "a", "name": "Website"}, {"id": "b", "name": "Web"}, {"id": "c", "name": "Дача"}, {"id": 5}, "x"]});
        let found = |typed: &str| find_project(&store, typed).map(|p| p.id);
        assert_eq!([found("2"), found("web"), found("SITE"), found("дач"), found("a")].map(Option::unwrap), ["b", "b", "a", "c", "a"]);
        assert_eq!((found("0"), found("9"), found("new")), (None, None, None));
    }

    #[test]
    fn unreadable_entries_stay_in_the_file() {
        let mut store = running("2026-03-05T10:00:00Z");
        store["timeEntries"].as_array_mut().unwrap().extend([json!({"id": "2", "startTime": "??", "isActive": true}), json!("text")]);
        assert_eq!((logs(&store).len(), unreadable(&store)), (1, 2));
        stop(&mut store, at("2026-03-05T10:00:10Z"), 15).unwrap();
        assert_eq!(delete(&mut store, &["1".into()]).unwrap(), 0);
        delete_project(&mut store, "p").unwrap();
        assert_eq!(store["timeEntries"].as_array().unwrap().len(), 2);
        assert!(stop(&mut json!({"timeEntries": {"a": 1}}), Utc::now(), 15).is_err());
    }

    #[test]
    fn editing_changes_only_what_was_typed() {
        let mut store = running("2026-03-05T10:00:30Z");
        stop(&mut store, at("2026-03-05T10:20:30Z"), 15).unwrap();
        let mut draft = Draft { task: "B".into(), project: None, start: at("2026-03-05T10:00:30Z"), minutes: None };
        save(&mut store, Some("1"), &draft, Utc::now()).unwrap();
        let log = logs(&store).remove(0);
        assert_eq!((log.task.as_str(), log.minutes(), log.project, log.start), ("B", 30, None, at("2026-03-05T10:00:30Z")));
        draft.start = at("2026-03-05T09:00:00Z");
        save(&mut store, Some("1"), &draft, Utc::now()).unwrap();
        assert_eq!((logs(&store)[0].minutes(), logs(&store)[0].start), (30, draft.start));
        assert!(save(&mut store, Some("gone"), &draft, Utc::now()).is_err());
        draft.minutes = Some(45);
        save(&mut store, None, &draft, Utc::now()).unwrap();
        assert_eq!(logs(&store).len(), 2);
    }

    #[test]
    fn deleting_a_project_keeps_its_logs() {
        let mut store = running("2026-03-05T10:00:00Z");
        save_project(&mut store, Some("p"), " Дача ", "#000000", Utc::now()).unwrap();
        assert_eq!(project_name(&store, Some("p")).as_deref(), Some("Дача"));
        delete_project(&mut store, "p").unwrap();
        assert!(projects(&store).is_empty() && logs(&store)[0].project.is_none());
        assert!(save_project(&mut store, Some("p"), "x", "", Utc::now()).is_err());
    }
}
