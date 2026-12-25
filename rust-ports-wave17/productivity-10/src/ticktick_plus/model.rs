//! What tasks, projects and habits mean. No I/O, and the current day always comes from the caller.
use crate::kit::{self, array, text};
use chrono::{DateTime, Local, NaiveDate, NaiveTime, TimeDelta};
use serde_json::{json, Value};

/// Value, name, color.
pub const PRIORITIES: [(i64, &str, &str); 4] = [(0, "None", "secondarytext"), (1, "Low", "#34c759"), (3, "Medium", "#ff9500"), (5, "High", "#ff3b30")];
const BLUE: &str = "#3b82f6";

pub fn priority(task: &Value) -> i64 {
    task["priority"].as_i64().unwrap_or(0)
}

/// A moment as TickTick writes it: with an offset, sometimes with milliseconds.
pub fn moment(raw: &str) -> Option<DateTime<Local>> {
    DateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f%#z").ok().map(|at| at.with_timezone(&Local))
}

pub fn due(task: &Value) -> Option<NaiveDate> {
    moment(text(task, "dueDate")).map(|at| at.date_naive())
}

/// The day in a date field. The app may add a time to it.
pub fn day(raw: &str) -> Option<NaiveDate> {
    let raw = raw.trim();
    raw.parse().ok().or_else(|| moment(raw).map(|at| at.date_naive())).or_else(|| raw.get(..10).filter(|_| raw.as_bytes().get(10) == Some(&b'T'))?.parse().ok())
}

/// The first moment of a day here, which is how TickTick marks a whole day.
pub fn midnight(day: NaiveDate) -> Option<DateTime<Local>> {
    // On the day the clocks change, midnight may not exist.
    (0..4).find_map(|hour| day.and_time(NaiveTime::from_hms_opt(hour, 0, 0)?).and_local_timezone(Local).earliest())
}

pub fn overdue(task: &Value, today: NaiveDate) -> bool {
    due(task).is_some_and(|day| day < today)
}

pub fn after(day: NaiveDate, days: i64) -> NaiveDate {
    day.checked_add_signed(TimeDelta::days(days)).unwrap_or(day)
}

/// `20260304`
pub fn stamp(day: NaiveDate) -> i64 {
    day.format("%Y%m%d").to_string().parse().unwrap_or(0)
}

pub struct Group<'a> {
    pub title: String,
    pub subtitle: String,
    pub tasks: Vec<&'a Value>,
    /// Icon and color for all rows, instead of the priority.
    pub icon: Option<(&'static str, &'static str)>,
}

impl<'a> Group<'a> {
    pub fn new(title: String, tasks: Vec<&'a Value>) -> Self {
        Self { title, subtitle: String::new(), tasks, icon: None }
    }
}

/// `Today · 2 tasks`
pub fn headed<'a>(name: &str, tasks: Vec<&'a Value>) -> Vec<Group<'a>> {
    if tasks.is_empty() {
        return vec![];
    }
    vec![Group::new(format!("{} · {}", kit::short(name, 100), kit::count(tasks.len(), "task")), tasks)]
}

/// The seven days from today on, one group each.
pub fn week(tasks: &[Value], today: NaiveDate) -> Vec<Group<'_>> {
    let mut soon: Vec<(DateTime<Local>, &Value)> = tasks.iter().filter_map(|task| Some((moment(text(task, "dueDate"))?, task))).collect();
    soon.sort_by_key(|(at, _)| *at);
    (0..7).filter_map(|ahead| {
        let day = after(today, ahead);
        let own: Vec<&Value> = soon.iter().filter(|(at, _)| at.date_naive() == day).map(|(_, task)| *task).collect();
        let title = match ahead {
            0 => "Today".into(),
            1 => "Tomorrow".into(),
            _ => day.format("%A, %B %-d").to_string(),
        };
        (!own.is_empty()).then(|| Group { subtitle: kit::count(own.len(), "task"), ..Group::new(title, own) })
    })
    .collect()
}

pub fn tags(task: &Value) -> impl Iterator<Item = &str> {
    array(&task["tags"]).iter().filter_map(Value::as_str)
}

pub fn tagged<'a>(tasks: &'a [Value], known: &Value) -> Vec<Group<'a>> {
    let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    let mut names: Vec<String> = vec![];
    for name in array(known).iter().filter_map(Value::as_str).chain(tasks.iter().flat_map(tags)) {
        let name = kit::short(name, 100);
        if !name.is_empty() && !names.iter().any(|known| same(known, &name)) {
            names.push(name);
        }
    }
    names.sort_by_key(|name| name.to_lowercase());
    names.truncate(200);
    names.into_iter().map(|name| {
        let own: Vec<&Value> = tasks.iter().filter(|task| tags(task).any(|tag| same(&kit::short(tag, 100), &name))).collect();
        Group::new(format!("#{name} · {}", own.len()), own)
    })
    .collect()
}

/// Urgent is what is due by tomorrow, important what has at least medium priority.
pub fn matrix(tasks: &[Value], today: NaiveDate) -> Vec<Group<'_>> {
    let parts = [
        (true, true, "Urgent & Important", "Do First", ("exclamationmark", "red")),
        (false, true, "Not Urgent & Important", "Schedule", ("star", BLUE)),
        (true, false, "Urgent & Not Important", "Delegate", ("clock", "orange")),
        (false, false, "Not Urgent & Not Important", "Eliminate", ("minus", "secondarytext")),
    ];
    let place = |task: &Value| (due(task).is_some_and(|day| day <= after(today, 1)), priority(task) >= 3);
    parts.into_iter().map(|(urgent, important, title, advice, icon)| {
        let own: Vec<&Value> = tasks.iter().filter(|task| place(task) == (urgent, important)).collect();
        Group { title: title.into(), subtitle: format!("{advice} · {}", kit::count(own.len(), "task")), icon: Some(icon), tasks: own }
    })
    .collect()
}

pub fn matching<'a>(tasks: &'a [Value], query: &str) -> Vec<&'a Value> {
    let query = query.trim().to_lowercase();
    let has = |words: &str| words.to_lowercase().contains(&query);
    tasks.iter().filter(|task| has(text(task, "title")) || has(text(task, "content")) || tags(task).any(has)).collect()
}

/// The color of a project or habit, if it is one the app can draw.
pub fn color(entry: &Value) -> &str {
    Some(text(entry, "color")).filter(|color| hex(color)).unwrap_or(BLUE)
}

/// `#RRGGBB`
pub fn hex(color: &str) -> bool {
    color.strip_prefix('#').is_some_and(|digits| digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The projects without the inbox and without archived ones.
pub fn projects(data: &Value) -> Vec<&Value> {
    let own = |project: &&Value| project["closed"] != true && project["id"] != data["inbox"] && !text(project, "kind").eq_ignore_ascii_case("inbox");
    array(&data["projects"]).iter().filter(own).collect()
}

/// Where a task can be put: ids and names, the inbox first.
pub fn places(data: &Value) -> Vec<Value> {
    let inbox = Some(text(data, "inbox")).filter(|id| !id.is_empty()).map(|id| json!([id, "Inbox"]));
    inbox.into_iter().chain(projects(data).into_iter().map(|project| json!([project["id"], kit::short(text(project, "name"), 100)]))).collect()
}

pub fn place(data: &Value, project: &Value) -> String {
    places(data).iter().find(|place| place[0] == *project).and_then(|place| place[1].as_str()).unwrap_or_default().to_owned()
}

/// Tags typed with commas in between.
pub fn listed(raw: &str) -> Vec<String> {
    raw.split(',').map(|tag| tag.trim().trim_start_matches('#').trim().to_owned()).filter(|tag| !tag.is_empty()).collect()
}

/// The fields of a task that a form changes. `Err` holds the wrong fields.
pub fn entries(form: &Value, before: &Value) -> Result<Value, Vec<(&'static str, String)>> {
    let mut errors = vec![];
    let mut changes = json!({});
    let title = kit::entered(form, "title");
    if title.is_empty() {
        errors.push(("title", "Enter a title".into()));
    } else if title != text(before, "title") {
        changes["title"] = json!(title);
    }
    let content = text(&form["formValues"], "content");
    if content.trim() != text(before, "content").trim() {
        changes["content"] = json!(content.trim());
    }
    let level: i64 = kit::entered(form, "priority").parse().unwrap_or(0);
    if level != priority(before) && PRIORITIES.iter().any(|(value, ..)| *value == level) {
        changes["priority"] = json!(level);
    }
    let tags = listed(kit::entered(form, "tags"));
    if tags != self::tags(before).collect::<Vec<_>>() {
        changes["tags"] = json!(tags);
    }
    let raw = kit::entered(form, "dueDate");
    match (day(raw).map(|day| (day, midnight(day))), due(before)) {
        // An unchanged day keeps its time.
        (Some((day, _)), Some(old)) if day == old => {}
        (Some((_, Some(start))), _) => {
            changes["dueDate"] = json!(start.format("%Y-%m-%dT%H:%M:%S%z").to_string());
            changes["isAllDay"] = json!(true);
        }
        _ if !raw.is_empty() => errors.push(("dueDate", "Write the date as YYYY-MM-DD".into())),
        (_, Some(_)) => errors.push(("dueDate", "A due date can be changed here, but only TickTick can remove it".into())),
        _ => {}
    }
    if errors.is_empty() { Ok(changes) } else { Err(errors) }
}

/// One mark per day of the last week, and the days in a row up to now. Today may still be open.
/// The row may be longer than what is known, then it ends with a plus.
pub fn habit(habit: &Value, today: NaiveDate) -> (bool, String, Option<String>) {
    let done = |ago: i64| array(&habit["done"]).iter().any(|stamp| stamp.as_i64() == Some(self::stamp(after(today, -ago))));
    let week: String = (0..7).rev().map(|ago| if done(ago) { '●' } else { '○' }).collect();
    let first = i64::from(!done(0));
    let row = (first..7).take_while(|ago| done(*ago)).count();
    let more = if row > 0 && first + i64::try_from(row).unwrap_or(0) == 7 { "+" } else { "" };
    (done(0), week, (row > 0).then(|| format!("🔥 {row}{more}")))
}

/// Tasks past their day and tasks of the highest priority, as far as the settings want them.
pub fn alarming<'a>(tasks: &'a [Value], preferences: &Value, today: NaiveDate) -> (Vec<&'a Value>, Vec<&'a Value>) {
    let of = |name: &str, wanted: &dyn Fn(&Value) -> bool| tasks.iter().filter(|task| preferences[name] != false && wanted(task)).collect();
    (of("alertOverdue", &|task| overdue(task, today)), of("alertUrgent", &|task| priority(task) >= 5))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(raw: &str) -> NaiveDate {
        raw.parse().unwrap()
    }

    /// A task due at noon here.
    fn task(id: &str, day: &str, priority: i64, tags: &[&str]) -> Value {
        let at = date(day).and_hms_opt(12, 0, 0).unwrap().and_local_timezone(Local).earliest().unwrap();
        json!({"id": id, "title": format!("Task {id}"), "dueDate": at.to_utc().format("%Y-%m-%dT%H:%M:%S.000+0000").to_string(), "priority": priority, "tags": tags})
    }

    fn ids(tasks: &[&Value]) -> String {
        tasks.iter().map(|task| text(task, "id")).collect()
    }

    #[test]
    fn dates() {
        let same = ["2026-03-04T23:58:20.000+0000", "2026-03-04T23:58:20+0000", "2026-03-05T01:58:20+02:00", "2026-03-04T23:58:20Z"].map(moment);
        assert!(same[0].is_some() && same.iter().all(|at| *at == same[0]));
        for odd in ["", "tomorrow", "2026-03-04", "2026-13-04T00:00:00+0000", "+262143-01-01T00:00:00+0000"] {
            assert!(moment(odd).is_none() || odd.starts_with('+'), "{odd}");
        }
        assert_eq!((day(" 2026-03-04 "), day("2026-03-04T10:00"), day("ййййййййй"), day("2026-02-30")), (Some(date("2026-03-04")), Some(date("2026-03-04")), None, None));
        assert_eq!(midnight(date("2026-07-01")).unwrap().date_naive(), date("2026-07-01"));
        assert_eq!((stamp(date("2026-03-04")), after(NaiveDate::MAX, 1)), (20_260_304, NaiveDate::MAX));
    }

    #[test]
    fn groups() {
        let today = date("2026-03-04");
        let tasks = [task("a", "2026-03-10", 0, &["Work"]), task("b", "2026-03-04", 5, &["work", "home"]), task("c", "2026-03-11", 3, &[]), task("d", "2026-03-01", 1, &[]), json!({"id": "e", "title": "Кофе", "content": "Notes"})];
        let week = week(&tasks, today);
        assert_eq!(week.iter().map(|group| (group.title.as_str(), ids(&group.tasks))).collect::<Vec<_>>(), [("Today", "b".into()), ("Tuesday, March 10", "a".into())]);
        let matrix = matrix(&tasks, today);
        assert_eq!(matrix.iter().map(|group| ids(&group.tasks)).collect::<Vec<_>>(), ["b", "c", "d", "ae"]);
        let tagged = tagged(&tasks, &json!(["Empty", 5, "WORK"]));
        assert_eq!(tagged.iter().map(|group| group.title.as_str()).collect::<Vec<_>>(), ["#Empty · 0", "#home · 1", "#WORK · 2"]);
        assert_eq!((ids(&matching(&tasks, "КОФ")), ids(&matching(&tasks, "note")), ids(&matching(&tasks, "hom"))), ("e".into(), "e".into(), "b".into()));
        let (late, urgent) = alarming(&tasks, &json!({}), today);
        assert_eq!((ids(&late), ids(&urgent)), ("d".into(), "b".into()));
        assert!(alarming(&tasks, &json!({"alertOverdue": false, "alertUrgent": false}), today).0.is_empty());
    }

    #[test]
    fn a_form_sends_only_what_changed() {
        let before = task("a", "2026-03-04", 3, &["x", "y"]);
        let form = |title: &str, due: &str, tags: &str| json!({"formValues": {"title": title, "content": "", "priority": "3", "dueDate": due, "tags": tags}});
        assert_eq!(entries(&form("Task a", "2026-03-04", "x, y"), &before), Ok(json!({})));
        let changes = entries(&form("New", "2026-03-05", " #x ,,"), &before).unwrap();
        assert_eq!((&changes["title"], &changes["tags"], &changes["isAllDay"], changes.get("priority")), (&json!("New"), &json!(["x"]), &json!(true), None));
        assert!(text(&changes, "dueDate").starts_with("2026-03-05T00:00:00"));
        let fields = |form: Value, before: &Value| entries(&form, before).unwrap_err().into_iter().map(|(field, _)| field).collect::<Vec<_>>();
        assert_eq!(fields(form(" ", "soon", ""), &before), ["title", "dueDate"]);
        assert_eq!(fields(form("a", "", ""), &before), ["dueDate"]);
        assert_eq!(entries(&form("a", "", ""), &json!({"priority": 3})), Ok(json!({"title": "a"})));
        // A missing date value is an empty one.
        assert_eq!(entries(&json!({"formValues": {"title": "a", "dueDate": null}}), &Value::Null), Ok(json!({"title": "a"})));
    }

    #[test]
    fn habits_and_projects() {
        let today = date("2026-03-04");
        assert_eq!(habit(&json!({"done": [20_260_303, 20_260_302, 20_260_227, "x"]}), today), (false, "○●○○●●○".into(), Some("🔥 2".into())));
        assert_eq!(habit(&json!({"done": [20_260_304, 20_260_303, 20_260_302, 20_260_301, 20_260_228, 20_260_227, 20_260_226]}), today).2, Some("🔥 7+".into()));
        assert_eq!(habit(&Value::Null, today), (false, "○○○○○○○".into(), None));
        let data = json!({"inbox": "inbox1", "projects": [{"id": "inbox1"}, {"id": "a", "name": "Work", "color": "#FF0000"}, {"id": "b", "closed": true}, {"id": "c", "kind": "INBOX"}]});
        assert_eq!(places(&data), [json!(["inbox1", "Inbox"]), json!(["a", "Work"])]);
        assert_eq!((place(&data, &json!("a")), place(&data, &json!("b"))), ("Work".into(), String::new()));
        assert_eq!((color(&data["projects"][1]), color(&json!({"color": "url(x)"})), hex("#12345é")), ("#FF0000", BLUE, false));
    }
}
