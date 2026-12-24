//! Hevy: the user's workouts and routines from the Hevy API.
use crate::shared::{self, age, first, id, int, list, show, Step};
use serde_json::{json, Value};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
    time::Duration,
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.hevyapp.com/v1";
/// The largest page that the service gives.
const PAGE_SIZE: i64 = 10;
const MAX_PAGES: i64 = 50;
const BAD_KEY: &str = "Hevy did not accept the API key";

fn key(payload: &Value) -> Option<&str> {
    let key = ui::text(&payload["preferences"], "apiKey").trim();
    (!key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic())).then_some(key)
}

/// One page of "workouts" or "routines".
async fn page(kind: &str, number: i64, key: &str, max_age: Duration) -> Result<Arc<Value>, String> {
    let url = format!("{API}/{kind}?page={number}&pageSize={PAGE_SIZE}");
    // Another key is another account. The cache must not hold the key itself.
    let mut account = DefaultHasher::new();
    key.hash(&mut account);
    shared::cached(&format!("{url}#{:x}", account.finish()), max_age, async {
        let reply = web::Request::get(&url).header("Api-Key", key).send().await?;
        match reply.status {
            401 | 403 => Err(BAD_KEY.into()),
            // The answer of an account without entries.
            404 if number == 1 => Ok(json!({"page": 1, "page_count": 0})),
            404 => Err("Hevy has no more entries".into()),
            429 => Err("Hevy is asked too often right now. Try again in a minute.".into()),
            _ => reply.success()?.json(),
        }
    })
    .await
}

// ---- Numbers ----

/// Without needless digits: 82.5, 100.
fn plain(number: f64) -> String {
    let rounded = (number * 100.0).round() / 100.0;
    format!("{rounded}")
}

/// Lifted weight in kilograms over all sets.
fn volume(entry: &Value) -> f64 {
    list(&entry["exercises"])
        .iter()
        .flat_map(|exercise| list(&exercise["sets"]))
        .map(|set| set["weight_kg"].as_f64().unwrap_or(0.0) * set["reps"].as_f64().unwrap_or(0.0))
        .filter(|kilograms| kilograms.is_finite() && *kilograms > 0.0)
        .sum()
}

fn weight(kilograms: f64) -> String {
    match kilograms {
        none if none < 0.5 => String::new(),
        large if large >= 1000.0 => format!("{:.1} t", large / 1000.0),
        small => format!("{small:.0} kg"),
    }
}

fn duration(seconds: i64) -> String {
    match (seconds / 3600, seconds % 3600 / 60, seconds % 60) {
        _ if seconds <= 0 => String::new(),
        (0, 0, s) => format!("{s} s"),
        (0, m, 0) => format!("{m} min"),
        (0, m, s) => format!("{m} min {s} s"),
        (h, 0, _) => format!("{h} h"),
        (h, m, _) => format!("{h} h {m} min"),
    }
}

fn length(entry: &Value) -> String {
    match (shared::utc(ui::text(entry, "start_time")), shared::utc(ui::text(entry, "end_time"))) {
        (Some(start), Some(end)) => duration((end - start).num_seconds() / 60 * 60),
        _ => String::new(),
    }
}

fn set_line(set: &Value) -> String {
    let positive = |key: &str| set[key].as_f64().filter(|n| *n > 0.0);
    let load = positive("weight_kg").map(|n| format!("{} kg", plain(n)));
    let range = match (int(&set["rep_range"]["start"]), int(&set["rep_range"]["end"])) {
        (Some(from), Some(to)) => Some(format!("{from}–{to} reps")),
        _ => None,
    };
    let reps = positive("reps").map(|n| format!("{} reps", plain(n))).or(range);
    let work = [load, reps].into_iter().flatten().collect::<Vec<_>>().join(" × ");
    let distance = positive("distance_meters").map(|m| if m >= 1000.0 { format!("{} km", plain(m / 1000.0)) } else { format!("{} m", plain(m)) });
    let parts = [
        work,
        distance.unwrap_or_default(),
        int(&set["duration_seconds"]).map(duration).unwrap_or_default(),
        positive("rpe").map(|n| format!("RPE {}", plain(n))).unwrap_or_default(),
    ];
    let kind = match ui::text(set, "type") {
        "" | "normal" => String::new(),
        "warmup" => " (warm-up)".into(),
        "dropset" => " (drop set)".into(),
        "failure" => " (to failure)".into(),
        other => format!(" ({})", ui::clean_line(other, 40)),
    };
    format!("{}{kind}", first(&[shared::joined(&parts, ", "), "No numbers".into()]))
}

fn describe(entry: &Value) -> String {
    let title = first(&[show(&entry["title"]), "Untitled".into()]);
    let mut out = format!("# {}\n", ui::escape_markdown(&title));
    let note = |out: &mut String, text: &Value| {
        let text = ui::bounded(text.as_str().unwrap_or_default().trim(), 2000);
        if !text.is_empty() {
            out.push_str(&format!("\n{}\n", ui::escape_markdown(&text)));
        }
    };
    note(&mut out, &entry["description"]);
    note(&mut out, &entry["notes"]);
    for exercise in list(&entry["exercises"]).iter().take(100) {
        let name = first(&[show(&exercise["title"]), "Exercise".into()]);
        let together = if exercise["superset_id"].is_null() && exercise["supersets_id"].is_null() { "" } else { " (superset)" };
        out.push_str(&format!("\n## {}\n", ui::escape_markdown(&format!("{name}{together}"))));
        note(&mut out, &exercise["notes"]);
        let sets = list(&exercise["sets"]).iter().take(100).enumerate();
        let sets: Vec<String> = sets.map(|(index, set)| format!("{}. {}", index + 1, ui::escape_markdown(&set_line(set)))).collect();
        if !sets.is_empty() {
            out.push_str(&format!("\n{}\n", sets.join("\n")));
        }
        let rest = int(&exercise["rest_seconds"]).map(duration).unwrap_or_default();
        if !rest.is_empty() {
            out.push_str(&format!("\nRest between sets: {rest}\n"));
        }
    }
    out
}

fn sets(entry: &Value) -> usize {
    list(&entry["exercises"]).iter().map(|exercise| list(&exercise["sets"]).len()).sum()
}

// ---- Screens ----

async fn overview(state: &mut Value, screen: &Value, key: &str, fresh: bool) -> Result<Value, String> {
    let kind = if screen["v"] == "routines" { "routines" } else { "workouts" };
    let wanted = int(&screen["pages"]).unwrap_or(1).clamp(1, MAX_PAGES);
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let (mut rows, mut known, mut total) = (vec![], vec![], 1);
    for number in 1..=wanted {
        if number > total {
            break;
        }
        let data = match page(kind, number, key, age(fresh)).await {
            Ok(data) => data,
            Err(reason) if number == 1 => return Err(reason),
            // What is loaded stays; scrolling on tries again.
            Err(_) => break,
        };
        total = int(&data["page_count"]).unwrap_or(1);
        for entry in list(&data[kind]) {
            let key = id(&entry["id"]);
            // A new workout moves the others to later pages while the list is open.
            if key.is_empty() || known.contains(&key) {
                continue;
            }
            let title = first(&[show(&entry["title"]), "Untitled".into()]);
            let names: Vec<String> = list(&entry["exercises"]).iter().take(30).map(|e| show(&e["title"])).collect();
            let date = first(&[ui::text(entry, "start_time").into(), ui::text(entry, "updated_at").into()]);
            let date = shared::utc(&date).map(shared::local_moment).unwrap_or_default();
            let actions = [
                view.action(if kind == "routines" { "Show Routine" } else { "Show Workout" }, "push", json!({"v": "entry", "kind": kind, "page": number, "id": key})),
                view.action("Copy as Markdown", "copy", describe(entry)),
                refresh.clone(),
            ];
            let row = shared::row(
                &key,
                &title,
                &ui::clean_line(&names.join(", "), 200),
                if kind == "routines" { "📋" } else { "🏋️" },
                &[shared::count(names.len(), "exercise"), shared::count(sets(entry), "set"), weight(volume(entry)), length(entry), date],
                &actions,
            );
            rows.push(shared::keywords(row, &names));
            known.push(key);
        }
    }
    let title = if kind == "routines" { "Hevy Routines" } else { "Hevy Workouts" };
    if rows.is_empty() {
        let text = format!("Your Hevy account has no {kind} yet.");
        return Ok(shared::notice(state, view, title, &text, &[refresh], None));
    }
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": format!("Filter {kind} by name or exercise"), "actionIds": [refresh],
            "pagination": {"hasMore": wanted < total.min(MAX_PAGES), "pageSize": PAGE_SIZE}}),
        rows,
    );
    Ok(shared::finish(state, view, title, root))
}

async fn entry(state: &mut Value, screen: &Value, key: &str, fresh: bool) -> Result<Value, String> {
    let kind = if screen["kind"] == "routines" { "routines" } else { "workouts" };
    let data = page(kind, int(&screen["page"]).unwrap_or(1), key, age(fresh)).await?;
    let wanted = id(&screen["id"]);
    let found = list(&data[kind]).iter().find(|entry| id(&entry["id"]) == wanted);
    let entry = found.ok_or("This entry has moved or was deleted. Go back and refresh the list.")?;
    let mut view = ui::View::default();
    let markdown = describe(entry);
    let actions = [view.action("Copy as Markdown", "copy", markdown.clone()), view.action("Refresh", "refresh", Value::Null)];
    let time = |key: &str| shared::utc(ui::text(entry, key)).map(shared::local_moment).unwrap_or_default();
    let rows = shared::labels(
        "Detail",
        &[
            ("Started", time("start_time")),
            ("Duration", length(entry)),
            ("Volume", weight(volume(entry))),
            ("Exercises", list(&entry["exercises"]).len().to_string()),
            ("Sets", sets(entry).to_string()),
            ("Created", time("created_at")),
            ("Changed", time("updated_at")),
        ],
    );
    let title = first(&[show(&entry["title"]), "Untitled".into()]);
    Ok(shared::finish(state, view, &title, shared::detail(&markdown, &actions, rows)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = match command {
        "search-workouts" => json!({"v": "workouts", "pages": 1}),
        "search-routines" => json!({"v": "routines", "pages": 1}),
        _ => return Err("Unknown command".into()),
    };
    let (fresh, auto) = match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh, auto } => (fresh, auto),
        Step::Verb(..) => (false, false),
    };
    let help = "Create an API key in Hevy under Settings, Developer, and enter it in the extension settings. Hevy gives keys to Pro users.";
    let Some(key) = key(payload) else {
        return Ok(shared::setup(state, "Hevy API key needed", help));
    };
    let screen = shared::top(state);
    let shown = match ui::text(&screen, "v") {
        "entry" => entry(state, &screen, key, fresh).await,
        _ => overview(state, &screen, key, fresh).await,
    };
    Ok(shown.unwrap_or_else(|reason| {
        if reason == BAD_KEY {
            return shared::setup(state, BAD_KEY, help);
        }
        shared::failed(state, auto, "Could not load Hevy", &reason, "")
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_counts_only_lifted_weight() {
        let entry = json!({"exercises": [
            {"sets": [{"weight_kg": 100, "reps": 8}, {"weight_kg": 82.5, "reps": 10}, {"weight_kg": null, "reps": 20}]},
            {"sets": [{"duration_seconds": 60}]}, {}
        ]});
        assert_eq!(volume(&entry), 1625.0);
        assert_eq!((weight(1625.0), weight(825.4), weight(0.0)), ("1.6 t".into(), "825 kg".into(), String::new()));
        assert_eq!(sets(&entry), 4);
        assert_eq!(volume(&Value::Null), 0.0);
    }

    #[test]
    fn sets_say_what_was_done() {
        for (set, expected) in [
            (json!({"type": "normal", "weight_kg": 82.5, "reps": 10, "rpe": 8.5}), "82.5 kg × 10 reps, RPE 8.5"),
            (json!({"type": "warmup", "reps": 12}), "12 reps (warm-up)"),
            (json!({"type": "normal", "distance_meters": 5250, "duration_seconds": 1500}), "5.25 km, 25 min"),
            (json!({"type": "normal", "distance_meters": 400}), "400 m"),
            (json!({"rep_range": {"start": 8, "end": 12}, "weight_kg": 20}), "20 kg × 8–12 reps"),
            (json!({}), "No numbers"),
        ] {
            assert_eq!(set_line(&set), expected);
        }
    }

    #[test]
    fn durations_are_short() {
        for (seconds, expected) in [(0, ""), (45, "45 s"), (90, "1 min 30 s"), (120, "2 min"), (3600, "1 h"), (5430, "1 h 30 min"), (-5, "")] {
            assert_eq!(duration(seconds), expected);
        }
        assert_eq!(length(&json!({"start_time": "2026-12-01T10:00:00Z", "end_time": "2026-12-01T11:05:40Z"})), "1 h 5 min");
        assert_eq!(length(&json!({"start_time": "x"})), "");
    }

    #[test]
    fn a_description_escapes_what_the_user_wrote() {
        let text = describe(&json!({"title": "Ноги *день* 🦵", "description": "x", "exercises": [{"title": "Squat", "notes": "[deep]", "sets": [{"reps": 5}], "rest_seconds": 90, "superset_id": 0}]}));
        for part in ["# Ноги \\*день\\* 🦵", "## Squat \\(superset\\)", "\\[deep\\]", "1. 5 reps", "Rest between sets: 1 min 30 s"] {
            assert!(text.contains(part), "{part} in {text}");
        }
        assert_eq!(describe(&Value::Null), "# Untitled\n");
    }
}
