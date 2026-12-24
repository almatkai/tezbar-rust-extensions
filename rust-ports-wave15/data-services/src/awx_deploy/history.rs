//! Figures about the runs of workflows.
use crate::kit::{array, show, text, when};
use chrono::Local;
use serde_json::{json, Value};
use std::{cmp::Reverse, collections::BTreeMap};
use tezbar_port_kit::ui;

/// The parts of a run that the figures need.
pub fn brief(run: &Value) -> Value {
    let facts = &run["summary_fields"];
    json!({
        "id": run["id"], "name": run["name"], "status": run["status"], "elapsed": run["elapsed"], "created": run["created"],
        "template": facts["workflow_job_template"]["id"], "by": facts["created_by"]["username"],
    })
}

/// One entry per workflow template, the latest run first. `runs` are ordered the same way.
pub fn groups(runs: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    for run in runs {
        let same = |g: &Value| g["template"] == run["template"] && (!run["template"].is_null() || g["name"] == run["name"]);
        let place = out.iter().position(same).unwrap_or_else(|| {
            out.push(json!({"template": run["template"], "name": run["name"], "last": run["created"], "status": run["status"], "runs": 0, "good": 0, "ended": 0}));
            out.len() - 1
        });
        let mut count = |key: &str, yes: bool| out[place][key] = json!(out[place][key].as_u64().unwrap_or(0) + u64::from(yes));
        count("runs", true);
        count("good", run["status"] == "successful");
        count("ended", ended(run));
    }
    out
}

fn ended(run: &Value) -> bool {
    matches!(text(run, "status"), "successful" | "failed" | "error" | "canceled")
}

pub fn span(seconds: f64) -> String {
    let whole = if seconds.is_finite() { seconds.clamp(0.0, 1e12).round() as u64 } else { 0 };
    match whole {
        0..=59 => format!("{whole}s"),
        60..=3599 => format!("{}m {}s", whole / 60, whole % 60),
        _ => format!("{}h {}m", whole / 3600, whole % 3600 / 60),
    }
}

/// The value below which the given part of the sorted `list` lies, between two entries if needed.
fn percentile(list: &[f64], part: f64) -> f64 {
    let place = part * list.len().saturating_sub(1) as f64;
    let at = |i: f64| list.get(i as usize).copied().unwrap_or(0.0);
    let low = at(place.floor());
    low + (at(place.ceil()) - low) * place.fract()
}

fn times<'a>(rows: impl Iterator<Item = &'a Value>) -> Vec<f64> {
    let mut list: Vec<f64> = rows.filter_map(|r| r["elapsed"].as_f64()).filter(|t| t.is_finite() && *t > 0.0).collect();
    list.sort_by(f64::total_cmp);
    list
}

fn table(out: &mut String, title: &str, head: &[&str], rows: Vec<Vec<String>>) {
    if rows.is_empty() {
        return;
    }
    out.push_str(&format!("\n## {title}\n\n| {} |\n|{}\n", head.join(" | "), " --- |".repeat(head.len())));
    for row in rows {
        out.push_str(&format!("| {} |\n", row.join(" | ")));
    }
}

fn count<'a>(names: impl Iterator<Item = &'a str>) -> Vec<(&'a str, usize)> {
    let mut seen = BTreeMap::new();
    names.for_each(|n| *seen.entry(n).or_insert(0) += 1);
    let mut list: Vec<_> = seen.into_iter().collect();
    list.sort_by_key(|(_, n)| Reverse(*n));
    list
}

/// `stages` are the jobs that these runs started, over all runs.
pub fn report(name: &str, runs: &[Value], stages: &[Value], read: usize) -> String {
    let mut out = format!("# {}\n", ui::escape_markdown(name));
    let over: Vec<&Value> = runs.iter().filter(|r| ended(r)).collect();
    let good = over.iter().filter(|r| r["status"] == "successful").count();
    let list = times(over.iter().copied());
    let total: f64 = list.iter().sum();
    let mean = total / list.len().max(1) as f64;
    let spread = (list.iter().map(|t| (t - mean).powi(2)).sum::<f64>() / list.len().max(1) as f64).sqrt();
    let mut rows = vec![vec!["Runs".to_owned(), runs.len().to_string()]];
    if !over.is_empty() {
        rows.push(vec!["Successful".into(), format!("{:.0} % ({good} of {})", good as f64 * 100.0 / over.len() as f64, over.len())]);
    }
    if !list.is_empty() {
        for (title, value) in [
            ("Average", mean), ("Median", percentile(&list, 0.5)), ("9 of 10 end within", percentile(&list, 0.9)),
            ("Fastest", percentile(&list, 0.0)), ("Slowest", percentile(&list, 1.0)), ("Standard deviation", spread), ("All runs together", total),
        ] {
            rows.push(vec![title.into(), span(value)]);
        }
    }
    table(&mut out, "Last 7 Days", &["Figure", "Value"], rows);

    let mut order: Vec<&str> = vec![];
    for stage in stages {
        if !order.contains(&text(stage, "name")) {
            order.push(text(stage, "name"));
        }
    }
    let rows = order.iter().take(50).map(|name| {
        let same = || stages.iter().filter(|s| text(s, "name") == *name);
        let list = times(same());
        let failed = same().filter(|s| matches!(text(s, "status"), "failed" | "error")).count();
        let time = |part| if list.is_empty() { "–".to_owned() } else { span(percentile(&list, part)) };
        vec![ui::escape_markdown(&ui::clean_line(name, 100)), same().count().to_string(), time(0.5), time(1.0), failed.to_string()]
    });
    table(&mut out, "Stages", &["Stage", "Runs", "Median", "Slowest", "Failed"], rows.collect());
    if read < runs.len() && !stages.is_empty() {
        out.push_str(&format!("\nStages are taken from the latest {read} runs.\n"));
    }
    let people = count(runs.iter().map(|r| if text(r, "by").is_empty() { "Schedule or other workflow" } else { text(r, "by") }));
    let rows = people.iter().take(30).map(|(who, n)| vec![ui::escape_markdown(&ui::clean_line(who, 100)), n.to_string()]);
    table(&mut out, "Started By", &["User", "Runs"], rows.collect());
    let mut days: BTreeMap<String, usize> = BTreeMap::new();
    for day in runs.iter().filter_map(|r| when(text(r, "created"))) {
        *days.entry(day.with_timezone(&Local).format("%Y-%m-%d").to_string()).or_default() += 1;
    }
    table(&mut out, "Per Day", &["Day", "Runs"], days.into_iter().rev().map(|(day, n)| vec![day, n.to_string()]).collect());
    out
}

/// The jobs of one run, from its nodes.
pub fn stages(nodes: &Value) -> Vec<Value> {
    let jobs = array(&nodes["results"]).iter().map(|n| &n["summary_fields"]["job"]);
    jobs.filter(|j| !show(&j["name"]).is_empty()).map(|j| json!({"name": j["name"], "status": j["status"], "elapsed": j["elapsed"]})).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn figures_are_right() {
        let list = [10.0, 20.0, 30.0, 40.0];
        assert_eq!((percentile(&list, 0.5), percentile(&list, 0.9), percentile(&list, 1.0)), (25.0, 37.0, 40.0));
        assert_eq!((percentile(&[], 0.5), percentile(&[7.0], 0.9)), (0.0, 7.0));
        assert_eq!([span(5.4), span(61.0), span(7260.0), span(f64::NAN), span(-3.0)], ["5s", "1m 1s", "2h 1m", "0s", "0s"]);
    }

    #[test]
    fn runs_are_grouped_by_their_template() {
        let run = |id: Value, name: &str, status: &str| json!({"template": id, "name": name, "status": status, "created": "2026-01-02T03:04:05Z", "elapsed": 60});
        let runs = [run(json!(1), "Деплой 🚀", "running"), run(json!(1), "Old name", "successful"), run(json!(1), "x", "failed"), run(Value::Null, "Gone", "successful")];
        let made = groups(&runs);
        assert_eq!(made.len(), 2);
        assert_eq!((&made[0]["name"], &made[0]["runs"], &made[0]["good"], &made[0]["ended"]), (&json!("Деплой 🚀"), &json!(3), &json!(1), &json!(2)));
        let stages = [json!({"name": "a|b", "status": "failed", "elapsed": 90}), json!({"name": "a|b", "status": "successful", "elapsed": 30})];
        let shown = report("Деплой 🚀", &runs[..3], &stages, 1);
        for part in ["50 % \\(1 of 2\\)", "50 % (1 of 2)"] {
            if part.contains('\\') { assert!(!shown.contains(part)) } else { assert!(shown.contains(part), "{shown}") }
        }
        assert!(shown.contains("| a\\|b | 2 | 1m 0s | 1m 30s | 1 |") && shown.contains("latest 1 runs") && shown.contains("Schedule or other workflow | 3 |"), "{shown}");
        assert!(report("", &[], &[], 0).contains("| Runs | 0 |"));
    }
}
