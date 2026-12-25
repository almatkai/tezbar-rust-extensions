//! Time logs as Markdown, one part per project.
use super::book::{self, Log};
use chrono::{Datelike, Months, NaiveDate};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, PartialEq)]
pub struct Frame {
    pub from: NaiveDate,
    pub to: NaiveDate,
}

impl Frame {
    /// The whole month that is `back` months before `today`.
    pub fn month(today: NaiveDate, back: u32) -> Self {
        let from = today.with_day(1).and_then(|first| first.checked_sub_months(Months::new(back))).unwrap_or(today);
        let to = from.checked_add_months(Months::new(1)).and_then(|next| next.pred_opt()).unwrap_or(from);
        Self { from, to }
    }
}

fn date(day: NaiveDate) -> String {
    day.format("%m/%d/%Y").to_string()
}

fn hours(minutes: i64) -> String {
    format!("{}:{:02}", minutes / 60, minutes % 60)
}

fn part(name: &str, logs: &[&Log], frame: &Frame, daily: bool) -> String {
    let total = logs.iter().map(|log| log.minutes()).sum();
    let mut out = format!("# {name} — Time Logs\nDates: {} – {}\nTotal Hours: {}\n\n", date(frame.from), date(frame.to), hours(total));
    let mut line = |day: NaiveDate, task: &str, minutes: i64| {
        let task = if task.is_empty() { "No description" } else { task };
        out.push_str(&format!("- [{}] {task} — {}\n", date(day), hours(minutes)));
    };
    if daily {
        let mut days: BTreeMap<NaiveDate, Vec<(&str, i64)>> = BTreeMap::new();
        for log in logs {
            let tasks = days.entry(log.day()).or_default();
            match tasks.iter_mut().find(|(task, _)| *task == log.task) {
                Some((_, minutes)) => *minutes += log.minutes(),
                None => tasks.push((&log.task, log.minutes())),
            }
        }
        for (day, mut tasks) in days {
            tasks.sort_by_key(|(_, minutes)| std::cmp::Reverse(*minutes));
            for (task, minutes) in tasks {
                line(day, task, minutes);
            }
        }
    } else {
        for log in logs {
            line(log.day(), &log.task, log.minutes());
        }
    }
    out
}

/// The finished time logs of one project, or of `"all"`, that started within the frame.
pub fn markdown(store: &Value, project: &str, frame: &Frame, daily: bool) -> Result<String, String> {
    let mut logs = book::logs(store);
    logs.retain(|log| !log.active && (frame.from..=frame.to).contains(&log.day()));
    logs.reverse();
    let mut projects = book::projects(store);
    projects.sort_by_key(|project| project.name.to_lowercase());
    let of = |id: Option<&str>| -> Vec<&Log> { logs.iter().filter(|log| log.project.as_deref() == id).collect() };
    let mut parts: Vec<String> = projects
        .iter()
        .filter(|known| project == "all" || known.id == project)
        .map(|known| (known, of(Some(&known.id))))
        .filter(|(_, logs)| !logs.is_empty())
        .map(|(known, logs)| part(&known.name, &logs, frame, daily))
        .collect();
    if project == "all" {
        // Also what belongs to a project that is gone.
        let rest: Vec<&Log> = logs.iter().filter(|log| !projects.iter().any(|known| Some(&known.id) == log.project.as_ref())).collect();
        if !rest.is_empty() {
            parts.push(part("Unassigned", &rest, frame, daily));
        }
    }
    if parts.is_empty() {
        return Err("There are no finished time logs for this project and time.".into());
    }
    Ok(parts.join("\n---\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn day(raw: &str) -> NaiveDate {
        crate::when::day(raw).unwrap()
    }

    #[test]
    fn months_have_their_last_day() {
        assert_eq!(Frame::month(day("2026-03-31"), 1), Frame { from: day("2026-02-01"), to: day("2026-02-28") });
        assert_eq!(Frame::month(day("2026-01-15"), 1), Frame { from: day("2025-12-01"), to: day("2025-12-31") });
        assert_eq!(Frame::month(day("2026-12-05"), 0).to, day("2026-12-31"));
    }

    #[test]
    fn a_report_has_one_part_per_project() {
        // Local times without an offset, so the days are the same in every time zone.
        let log = |task: &str, start: &str, end: &str, project: Value| json!({"id": format!("{task}{start}"), "description": task, "startTime": start, "endTime": end, "isActive": false, "projectId": project});
        let store = json!({
            "projects": [{"id": "w", "name": "работа"}, {"id": "h", "name": "Home"}, {"id": "e", "name": "Empty"}],
            "timeEntries": [
                log("Письма", "2026-03-06T09:00", "2026-03-06T09:15", json!("w")),
                log("План", "2026-03-05T10:00", "2026-03-05T11:30", json!("w")),
                log("Письма", "2026-03-05T09:00", "2026-03-05T09:15", json!("w")),
                log("Письма", "2026-03-05T12:00", "2026-03-05T12:30", json!("w")),
                log("", "2026-03-07T12:00", "2026-03-07T12:05", json!("gone")),
                log("Tea", "2026-03-31T23:00", "2026-04-01T01:00", json!("h")),
                log("Old", "2026-02-28T12:00", "2026-02-28T13:00", json!("h")),
            ],
        });
        let frame = Frame::month(day("2026-03-10"), 0);
        let daily = markdown(&store, "all", &frame, true).unwrap();
        assert_eq!(daily, "# Home — Time Logs\nDates: 03/01/2026 – 03/31/2026\nTotal Hours: 2:00\n\n- [03/31/2026] Tea — 2:00\n\n---\n\n\
            # работа — Time Logs\nDates: 03/01/2026 – 03/31/2026\nTotal Hours: 2:30\n\n- [03/05/2026] План — 1:30\n- [03/05/2026] Письма — 0:45\n- [03/06/2026] Письма — 0:15\n\n---\n\n\
            # Unassigned — Time Logs\nDates: 03/01/2026 – 03/31/2026\nTotal Hours: 0:05\n\n- [03/07/2026] No description — 0:05\n");
        let full = markdown(&store, "w", &frame, false).unwrap();
        assert!(full.ends_with("- [03/05/2026] Письма — 0:15\n- [03/05/2026] План — 1:30\n- [03/05/2026] Письма — 0:30\n- [03/06/2026] Письма — 0:15\n"), "{full}");
        assert!(markdown(&store, "e", &frame, true).is_err() && markdown(&json!({}), "all", &frame, true).is_err());
    }
}
