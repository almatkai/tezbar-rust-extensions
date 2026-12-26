//! What the forms of awork contain, and what is sent for it. Nothing here asks the service.
use crate::kit::{self, text};
use chrono::Local;
use reqwest::Method;
use serde_json::{json, Map, Value};
use tezbar_port_kit::ui;

pub type Errors = Vec<(String, String)>;

fn whole(raw: &str) -> Option<u64> {
    (!raw.is_empty() && raw.len() <= 6 && raw.bytes().all(|b| b.is_ascii_digit())).then(|| raw.parse().ok()).flatten()
}

fn minutes(raw: &str) -> Option<u64> {
    whole(raw).filter(|minutes| raw.len() <= 2 && *minutes < 60)
}

/// The seconds of a time such as `30m`, `2h`, `1h 30m`, `1:30`, `1.5` or `1,5h`.
pub fn seconds(raw: &str) -> Option<u64> {
    let raw = raw.trim().to_lowercase();
    let total = if let Some((hours, rest)) = raw.split_once(':') {
        whole(hours)? * 3600 + minutes(rest).filter(|_| rest.len() == 2)? * 60
    } else if let Some((hours, part)) = raw.strip_suffix('h').unwrap_or(&raw).trim_end().split_once(['.', ',']) {
        let hours = if hours.is_empty() { 0 } else { whole(hours)? };
        let scale = 10_u64.pow(u32::try_from(part.len()).ok().filter(|digits| *digits <= 6)?);
        hours * 3600 + (whole(part)? * 7200 + scale) / (scale * 2)
    } else if let Some((hours, rest)) = raw.split_once('h') {
        let rest = rest.trim();
        whole(hours.trim_end())? * 3600 + if rest.is_empty() { 0 } else { minutes(rest.strip_suffix('m')?.trim_end())? * 60 }
    } else {
        minutes(raw.strip_suffix('m')?.trim_end())? * 60
    };
    (total > 0).then_some(total)
}

/// The other way round, in full minutes.
fn effort(seconds: &Value) -> String {
    let minutes = match seconds.as_f64() {
        Some(seconds) if (1.0..1e9).contains(&seconds) => format!("{:.0}", (seconds / 60.0).max(1.0)).parse().unwrap_or(1),
        _ => 0_u64,
    };
    match (minutes / 60, minutes % 60) {
        (0, 0) => String::new(),
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

/// The parts of a task that awork saves in one step, as the form shows them.
pub struct Basics {
    pub name: String,
    pub notes: String,
    pub prio: bool,
    pub start: String,
    pub due: String,
    pub effort: String,
}

fn name(raw: &str) -> String {
    ui::clean_line(raw, 8000)
}

impl Basics {
    pub fn typed(payload: &Value) -> Self {
        let line = |field: &str| kit::typed(payload, field);
        Self { name: name(text(&payload["formValues"], "name")), notes: kit::typed_text(payload, "notes"), prio: kit::ticked(payload, "prio"), start: line("start"), due: line("due"), effort: line("effort") }
    }

    fn of_task(raw: &Value) -> Self {
        // awork means days with these, whatever the time and the zone behind them say.
        let day = |field: &str| text(raw, field).get(..10).filter(|day| kit::day(day).is_some()).unwrap_or_default().to_owned();
        let notes = json!({"formValues": {"notes": raw["description"]}});
        Self { name: name(text(raw, "name")), notes: kit::typed_text(&notes, "notes"), prio: raw["isPrio"] == true, start: day("startOn"), due: day("dueOn"), effort: effort(&raw["plannedDuration"]) }
    }

    fn errors(&self) -> Errors {
        let mut errors = vec![];
        let mut wrong = |field: &str, message: &str| errors.push((field.to_owned(), message.to_owned()));
        match self.name.chars().count() {
            0 => wrong("name", "Give the task a name"),
            1..=1000 => {}
            _ => wrong("name", "A name can have at most 1000 characters"),
        }
        if self.notes.chars().count() > 25_000 {
            wrong("notes", "A description can have at most 25000 characters");
        }
        let (start, due) = (kit::day(&self.start), kit::day(&self.due));
        for (field, raw, day) in [("start", &self.start, start), ("due", &self.due, due)] {
            if !raw.is_empty() && day.is_none() {
                wrong(field, "Write the day as 2026-12-31");
            }
        }
        if start.zip(due).is_some_and(|(start, due)| due < start) {
            wrong("due", "The task cannot be due before it starts");
        }
        if !self.effort.is_empty() && seconds(&self.effort).is_none() {
            wrong("effort", "Write the effort as 1h 30m");
        }
        errors
    }

    fn json(&self) -> Value {
        let day = |raw: &str| kit::day(raw).map(|day| format!("{day}T00:00:00Z"));
        json!({
            "name": self.name, "description": Some(&self.notes).filter(|notes| !notes.is_empty()), "isPrio": self.prio,
            "startOn": day(&self.start), "dueOn": day(&self.due), "plannedDuration": seconds(&self.effort),
        })
    }
}

/// Whether a menu made of ids and names has this id.
pub fn has(options: &Value, id: &Value) -> bool {
    kit::array(options).iter().any(|option| option[0] == *id)
}

/// Field names contain the project, so a choice made in one project does not stay in the next one.
pub fn slot(screen: &Value, name: &str) -> String {
    format!("{name}-{}", text(screen, "project"))
}

/// Everything that the form of a task says, in parts that awork changes one by one.
pub fn task_form(payload: &Value, screen: &Value) -> Result<Value, Errors> {
    let basics = Basics::typed(payload);
    let mut errors = basics.errors();
    let project = !text(screen, "project").is_empty();
    let mut pick = |name: &str, options: &Value, needed: Option<&str>| {
        let field = slot(screen, name);
        let value = &payload["formValues"][&field];
        if has(options, value) {
            return value.clone();
        }
        if let Some(message) = needed {
            errors.push((field, message.to_owned()));
        }
        json!("")
    };
    let status = pick("status", &screen["statuses"], Some("Choose a status"));
    let list = if project { pick("list", &screen["lists"], None) } else { json!("") };
    if !has(&screen["types"], &screen["type"]) {
        errors.push(("type".into(), "Choose a type of work".into()));
    }
    let mut people: Vec<&str> = vec![];
    if project {
        let field = slot(screen, "people");
        for name in kit::array(&payload["formValues"][&field]) {
            match kit::array(&screen["people"]).iter().find(|person| person[1] == *name) {
                Some(person) => people.extend(person[0].as_str()),
                None => errors.push((field.clone(), "Choose the people again".into())),
            }
        }
    }
    people.sort_unstable();
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(json!({"basics": basics.json(), "parent": screen["parent"], "status": status, "type": screen["type"], "list": list, "people": people}))
}

/// The same parts of a task that exists. `people` are the ids of those it is assigned to.
pub fn saved_form(raw: &Value, mut people: Vec<String>, parent: &str, list: &str) -> Value {
    people.sort_unstable();
    json!({"basics": Basics::of_task(raw).json(), "parent": parent, "status": super::api::known(&raw["taskStatusId"]), "type": super::api::known(&raw["typeOfWorkId"]), "list": list, "people": people})
}

/// What the fields show at first for a task that exists.
pub fn first_values(raw: &Value) -> Value {
    let basics = Basics::of_task(raw);
    json!({"name": basics.name, "notes": basics.notes, "prio": basics.prio, "start": basics.start, "due": basics.due, "effort": basics.effort})
}

/// The body for a new task.
pub fn new_task(form: &Value, project: &str) -> Value {
    let mut body: Map<String, Value> = form["basics"].as_object().into_iter().flatten().filter(|(_, value)| !value.is_null()).map(|(name, value)| (name.clone(), value.clone())).collect();
    body.insert("baseType".into(), json!(if project.is_empty() { "private" } else { "projecttask" }));
    body.insert("typeOfWorkId".into(), form["type"].clone());
    body.insert("taskStatusId".into(), form["status"].clone());
    if !project.is_empty() {
        body.insert("entityId".into(), json!(project));
        if form["parent"] != "" {
            body.insert("parentId".into(), form["parent"].clone());
        }
        if form["list"] != "" {
            body.insert("lists".into(), json!([{"id": form["list"]}]));
        }
    }
    body.into()
}

/// One request of an edit, and the part of the form that it saves.
pub struct Step {
    pub part: &'static str,
    pub method: Method,
    pub path: String,
    pub body: Value,
}

/// The requests for the parts that differ. The others are not sent: awork replaces everything it
/// receives, and a planned time would lose its seconds.
pub fn steps(id: &str, old: &Value, new: &Value) -> Vec<Step> {
    let parts = ["parent", "basics", "status", "type", "list", "people"];
    let step = |part: &'static str| {
        let value = &new[part];
        let (path, body) = match part {
            "parent" if *value == "" => ("changesubtaskstoparent".into(), json!([{"taskId": id}])),
            "parent" => ("changesubtasks".into(), json!([{"taskId": id, "parentId": value}])),
            "basics" => (id.to_owned(), value.clone()),
            "status" => ("changestatuses".into(), json!([{"taskId": id, "statusId": value}])),
            "type" => ("changetypeofwork".into(), json!({"typeOfWorkId": value, "taskIds": [id], "changeTimeEntries": false})),
            "list" => ("changelists".into(), json!([{"taskId": id, "taskLists": if *value == "" { json!([]) } else { json!([{"id": value}]) }}])),
            _ => (format!("{id}/setassignees"), value.clone()),
        };
        Step { part, method: if part == "basics" { Method::PUT } else { Method::POST }, path: format!("tasks/{path}"), body }
    };
    parts.into_iter().filter(|part| old[*part] != new[*part]).map(step).collect()
}

/// `now` or hours and minutes.
fn start_time(raw: &str) -> Option<String> {
    if raw.eq_ignore_ascii_case("now") {
        return Some(Local::now().format("%H:%M:%S").to_string());
    }
    let (hours, rest) = raw.split_once(':')?;
    let fits = hours.len() <= 2 && whole(hours).is_some_and(|hours| hours < 24) && rest.len() == 2 && minutes(rest).is_some();
    fits.then(|| raw.to_owned())
}

/// The body for a time entry, without the user.
pub fn time_entry(payload: &Value, screen: &Value) -> Result<Value, Errors> {
    let mut errors = vec![];
    let mut wrong = |field: &str, message: &str| errors.push((field.to_owned(), message.to_owned()));
    let (project, task) = (text(screen, "project"), text(screen, "task"));
    if screen["lost"] == true {
        wrong("task", "The task could not be loaded. Choose a task, or no task");
    } else if project.is_empty() && task.is_empty() {
        wrong("project", "Choose a project or a task");
    }
    if !has(&screen["types"], &screen["type"]) {
        wrong("type", "Choose a type of work");
    }
    let day = kit::day(&kit::typed(payload, "date"));
    if day.is_none() {
        wrong("date", "Write the day as 2026-12-31");
    }
    let start = kit::typed(payload, "startTime");
    let begins = start_time(&start);
    if !start.is_empty() && begins.is_none() {
        wrong("startTime", "Write the time as 14:30, or \"now\"");
    }
    let duration = seconds(&kit::typed(payload, "duration"));
    if duration.is_none() {
        wrong("duration", "Write the duration as 1h 30m");
    }
    if !screen["billable"].is_boolean() {
        wrong("billable", "The default of this project is not known. Set Billable yourself");
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let note = kit::typed_text(payload, "note");
    let zone = iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into());
    let full = json!({
        "note": Some(note).filter(|note| !note.is_empty()), "timezone": zone, "typeOfWorkId": screen["type"],
        "projectId": Some(project).filter(|id| !id.is_empty()), "taskId": Some(task).filter(|id| !id.is_empty()),
        "StartDateLocal": day.map(|day| day.to_string()), "StartTimeLocal": begins, "Duration": duration, "isBillable": screen["billable"],
    });
    Ok(full.as_object().into_iter().flatten().filter(|(_, value)| !value.is_null()).map(|(name, value)| (name.clone(), value.clone())).collect::<Map<_, _>>().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "00000000-0000-4000-8000-00000000000a";
    const B: &str = "00000000-0000-4000-8000-00000000000b";

    #[test]
    fn times_are_read_like_the_original_reads_them() {
        for (raw, wanted) in [("30m", 1800), (" 2h ", 7200), ("1h 30m", 5400), ("1H30M", 5400), ("1:30", 5400), ("0:05", 300), ("1.5", 5400), ("1,5h", 5400), (",25", 900), ("0.333", 1199), ("1h 0m", 3600)] {
            assert_eq!(seconds(raw), Some(wanted), "{raw}");
        }
        for bad in ["", "0m", "0h", "60m", "90", "1:5", "1:60", "0:00", "0.0", "1h30", "-1h", "1.2.3", "час", "🕐", "9999999h", "1.1234567", "h", ".", "m", ":"] {
            assert_eq!(seconds(bad), None, "{bad}");
        }
        assert_eq!([effort(&json!(5400)), effort(&json!(60)), effort(&json!(5)), effort(&json!(7200)), effort(&json!(0)), effort(&Value::Null)], ["1h 30m", "1m", "1m", "2h", "", ""]);
    }

    fn screen() -> Value {
        json!({"project": A, "parent": "", "type": A, "types": [[A, "Work"]], "statuses": [[A, "To do"], [B, "Done"]], "lists": [[B, "List"]], "people": [[B, "Анна"], [A, "Li"]]})
    }

    fn typed(name: &str) -> Value {
        json!({"formValues": {"name": name, "notes": "", format!("status-{A}"): A, format!("list-{A}"): B, format!("people-{A}"): ["Анна", "Li"], "start": "2026-12-30", "due": "2026-12-31", "effort": "1h", "prio": true}})
    }

    #[test]
    fn a_new_task_has_only_what_was_filled_in() {
        let form = task_form(&typed(" Мост 👋 "), &screen()).unwrap();
        assert_eq!(form["people"], json!([A, B]));
        let body = json!({"name": "Мост 👋", "isPrio": true, "startOn": "2026-12-30T00:00:00Z", "dueOn": "2026-12-31T00:00:00Z", "plannedDuration": 3600, "baseType": "projecttask", "typeOfWorkId": A, "taskStatusId": A, "entityId": A, "lists": [{"id": B}]});
        assert_eq!(new_task(&form, A), body);
        let private = json!({"project": "", "parent": "", "type": A, "types": [[A, "Work"]], "statuses": [[B, "Open"]]});
        let form = task_form(&json!({"formValues": {"name": "x", "status-": B}}), &private).unwrap();
        assert_eq!(new_task(&form, ""), json!({"name": "x", "isPrio": false, "baseType": "private", "typeOfWorkId": A, "taskStatusId": B}));
    }

    #[test]
    fn wrong_fields_are_named() {
        let mut payload = typed(&"ы".repeat(1001));
        payload["formValues"]["start"] = json!("2027-01-01");
        payload["formValues"]["effort"] = json!("long");
        payload["formValues"]["notes"] = json!("x".repeat(25_001));
        payload["formValues"][format!("status-{A}")] = json!("other");
        payload["formValues"][format!("people-{A}")] = json!(["Nobody"]);
        let mut wrong = screen();
        wrong["type"] = json!("");
        let names: Vec<String> = task_form(&payload, &wrong).unwrap_err().into_iter().map(|(field, _)| field).collect();
        assert_eq!(names, ["name".to_owned(), "notes".into(), "due".into(), "effort".into(), format!("status-{A}"), "type".into(), format!("people-{A}")]);
        assert_eq!(task_form(&typed(" "), &screen()).unwrap_err()[0].0, "name");
    }

    #[test]
    fn an_edit_sends_only_what_differs() {
        let raw = json!({"name": "Мост", "isPrio": true, "startOn": "2026-12-30T23:00:00Z", "dueOn": "2026-12-31T00:00:00Z", "plannedDuration": 3605, "typeOfWorkId": A, "taskStatusId": A});
        let old = saved_form(&raw, vec![B.into(), A.into()], "", B);
        let new = task_form(&typed("Мост"), &screen()).unwrap();
        assert_eq!(steps(A, &old, &new).len(), 0, "{old} {new}");
        let mut other = new.clone();
        for (part, value) in [("parent", json!(B)), ("status", json!(B)), ("type", json!(B)), ("list", json!("")), ("people", json!([]))] {
            other[part] = value;
        }
        other["basics"]["name"] = json!("Neu");
        let sent = steps(A, &old, &other);
        let paths: Vec<&str> = sent.iter().map(|step| step.path.strip_prefix("tasks/").unwrap()).collect();
        assert_eq!(paths, ["changesubtasks", A, "changestatuses", "changetypeofwork", "changelists", &format!("{A}/setassignees")]);
        assert_eq!([&sent[1].body["description"], &sent[1].body["plannedDuration"]], [&Value::Null, &json!(3600)]);
        assert_eq!(sent[1].method, Method::PUT);
        assert_eq!(sent[4].body, json!([{"taskId": A, "taskLists": []}]));
        assert_eq!(steps(A, &other, &new)[0].body, json!([{"taskId": A}]));
    }

    #[test]
    fn a_time_entry_needs_a_place_a_day_and_a_duration() {
        let screen = json!({"project": A, "task": "", "type": A, "types": [[A, "Work"]], "billable": true});
        let payload = |start: &str| json!({"formValues": {"note": " Привет ", "date": "2026-12-31", "startTime": start, "duration": "1,5h"}});
        let body = time_entry(&payload("9:05"), &screen).unwrap();
        assert_eq!([&body["note"], &body["StartDateLocal"], &body["StartTimeLocal"], &body["Duration"], &body["isBillable"]], [&json!("Привет"), &json!("2026-12-31"), &json!("9:05"), &json!(5400), &json!(true)]);
        assert!(body.get("taskId").is_none() && body["projectId"] == A && !text(&body, "timezone").is_empty());
        assert!(time_entry(&payload(""), &screen).unwrap().get("StartTimeLocal").is_none());
        assert_eq!(text(&time_entry(&payload("NOW"), &screen).unwrap(), "StartTimeLocal").len(), 8);
        for bad in ["24:00", "9", "9:5", "полдень", "9:60"] {
            assert_eq!(time_entry(&payload(bad), &screen).unwrap_err()[0].0, "startTime", "{bad}");
        }
        let empty = time_entry(&json!({}), &json!({})).unwrap_err();
        assert_eq!(empty.iter().map(|(field, _)| field.as_str()).collect::<Vec<_>>(), ["project", "type", "date", "duration", "billable"]);
        assert_eq!(time_entry(&payload(""), &json!({"project": A, "lost": true, "type": A, "types": [[A, ""]], "billable": false})).unwrap_err()[0].0, "task");
    }
}
