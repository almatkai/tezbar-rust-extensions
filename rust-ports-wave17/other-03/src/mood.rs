//! Mood Tracker: a diary of moods that never leaves this computer.
use crate::kit::{self, After, App, Fault, Row, View};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::Local;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "mood";
const LONGEST_NOTE: usize = 10_000;

struct Mood {
    id: &'static str,
    title: &'static str,
    emoji: &'static str,
    /// From 7 for the best to 1.
    value: u8,
    color: &'static str,
}

const fn mood(id: &'static str, title: &'static str, emoji: &'static str, value: u8, color: &'static str) -> Mood {
    Mood { id, title, emoji, value, color }
}

const MOODS: [Mood; 7] = [
    mood("excited", "Excited", "🤩", 7, "#FF4500"),
    mood("happy", "Happy", "😄", 6, "#FFD700"),
    mood("content", "Content", "😊", 5, "#32CD32"),
    mood("neutral", "Neutral", "😐", 4, "#A9A9A9"),
    mood("sad", "Sad", "😔", 3, "#4682B4"),
    mood("frustrated", "Frustrated", "😤", 2, "#DC143C"),
    mood("anxious", "Anxious", "😰", 1, "#9932CC"),
];
const NEUTRAL: &Mood = &MOODS[3];

const TAGS: [(&str, &str); 11] = [
    ("work", "Work"),
    ("personal", "Personal"),
    ("family", "Family"),
    ("health", "Health"),
    ("exercise", "Exercise"),
    ("social", "Social"),
    ("leisure", "Leisure"),
    ("productivity", "Productivity"),
    ("stress", "Stress"),
    ("sleep", "Sleep"),
    ("other", "Other"),
];

/// The value, the title and the number of days of each choice.
const FRAMES: [(&str, &str, i64); 5] = [
    ("last-week", "Last Week", 7),
    ("last-month", "Last Month", 30),
    ("last-3-months", "Last 3 Months", 90),
    ("last-year", "Last Year", 365),
    ("all-time", "All Time", i64::MAX),
];
const USUAL_FRAME: usize = 1;

fn mood_of(entry: &Value) -> &'static Mood {
    MOODS.iter().find(|mood| entry["mood"] == mood.id).unwrap_or(NEUTRAL)
}

fn tags_of(entry: &Value) -> String {
    let tags: Vec<&str> = kit::array(&entry["tags"]).iter().filter_map(Value::as_str).collect();
    tags.join(", ")
}

fn date_of(entry: &Value) -> String {
    entry["at"].as_i64().map(|at| kit::local(at, "%B %-d, %Y at %H:%M")).unwrap_or_default()
}

fn new_id() -> Result<String, Fault> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "This computer gave no random number. Try again.")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// An entry from the values of the form.
fn entry(values: &Value) -> Result<Value, Fault> {
    let chosen = MOODS.iter().find(|mood| values["mood"] == mood.id).ok_or_else(|| Fault::titled("No Mood Chosen", "Choose how you feel first."))?;
    let known = |tag: &&Value| TAGS.iter().any(|(id, _)| **tag == *id);
    let tags: Vec<&Value> = kit::array(&values["tags"]).iter().take(TAGS.len()).filter(known).collect();
    let typed = kit::text(values, "date").trim();
    let at = if typed.is_empty() { Some(Local::now().timestamp_millis()) } else { kit::typed_moment(typed) };
    let at = at.ok_or_else(|| Fault::titled("Unknown Date", "Write the date like 2026-12-24 18:30."))?;
    let notes = ui::bounded(kit::text(values, "notes").trim(), LONGEST_NOTE);
    Ok(json!({"id": new_id()?, "mood": chosen.id, "tags": tags, "notes": notes, "at": at}))
}

fn in_frame(entries: &[Value], frame: usize, now: i64) -> Vec<&Value> {
    let days = FRAMES[frame.min(FRAMES.len() - 1)].2;
    let recent = |entry: &&Value| entry["at"].as_i64().is_some_and(|at| now.saturating_sub(at).div_euclid(86_400_000) <= days);
    entries.iter().filter(recent).collect()
}

const WIDTH: f64 = 600.0;
const HEIGHT: f64 = 260.0;

fn chart(shapes: &str) -> String {
    let svg = format!("<svg width=\"600\" height=\"260\" viewBox=\"0 0 600 260\" xmlns=\"http://www.w3.org/2000/svg\">{shapes}</svg>");
    format!("![Chart](data:image/svg+xml;base64,{})", STANDARD.encode(svg))
}

/// The moods from the oldest to the newest as a line, with a dashed line for neutral.
fn trend(entries: &[&Value]) -> String {
    // A picture of this width cannot show more points, and the app limits how much it draws.
    const MOST_POINTS: usize = 600;
    let mut sorted = entries.to_vec();
    sorted.sort_by_key(|entry| entry["at"].as_i64());
    let step = sorted.len().div_ceil(MOST_POINTS).max(1);
    let shown: Vec<u8> = sorted.iter().step_by(step).map(|entry| mood_of(entry).value).collect();
    let count = u32::try_from(shown.len().saturating_sub(1)).unwrap_or(1).max(1);
    let height = |value: u8| 10.0 + (HEIGHT - 20.0) * (1.0 - f64::from(value.saturating_sub(1)) / 6.0);
    let points: Vec<(f64, f64)> = (0u32..).zip(shown).map(|(n, value)| (6.0 + f64::from(n) / f64::from(count) * (WIDTH - 12.0), height(value))).collect();
    let line: Vec<String> = points.iter().map(|(x, y)| format!("{x:.1},{y:.1}")).collect();
    let neutral = height(NEUTRAL.value);
    let mut shapes = format!("<line x1=\"0\" y1=\"{neutral:.1}\" x2=\"600\" y2=\"{neutral:.1}\" stroke=\"#999999\" stroke-dasharray=\"4,4\"/>");
    shapes.push_str(&format!("<polyline points=\"{}\" fill=\"none\" stroke=\"#007AFF\" stroke-width=\"2\"/>", line.join(" ")));
    for (x, y) in points {
        shapes.push_str(&format!("<circle cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"3\" fill=\"#007AFF\"/>"));
    }
    let from = sorted.first().map(|entry| date_of(entry)).unwrap_or_default();
    let to = sorted.last().map(|entry| date_of(entry)).unwrap_or_default();
    let period = ui::escape_markdown(&format!("{from} → {to}"));
    format!("## Mood Trend\n\n{}\n\n{period}\n\nTop is 🤩 Excited, the dashed line 😐 Neutral, bottom 😰 Anxious.", chart(&shapes))
}

/// How often each mood was recorded, the best one first.
fn distribution(entries: &[&Value]) -> String {
    let counts = MOODS.iter().map(|mood| (mood, entries.iter().filter(|entry| mood_of(entry).id == mood.id).count()));
    let counts: Vec<(&Mood, usize)> = counts.filter(|(_, count)| *count > 0).collect();
    let small = |count: usize| f64::from(u32::try_from(count).unwrap_or(u32::MAX));
    let most = small(counts.iter().map(|(_, count)| *count).max().unwrap_or(1).max(1));
    let width = WIDTH / small(counts.len().max(1));
    let mut shapes = String::from("<line x1=\"0\" y1=\"250\" x2=\"600\" y2=\"250\" stroke=\"#999999\"/>");
    let mut rows = vec![];
    for (n, (mood, count)) in (0u32..).zip(&counts) {
        let height = small(*count) / most * 235.0;
        let x = f64::from(n) * width + 2.5;
        shapes.push_str(&format!("<rect x=\"{x:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{height:.1}\" fill=\"{}\"/>", 250.0 - height, width - 5.0, mood.color));
        rows.push(vec![format!("{} {}", mood.emoji, mood.title), count.to_string()]);
    }
    format!("## Mood Distribution\n\n{}\n\n{}", chart(&shapes), kit::table(&["Mood", "Entries"], &rows))
}

struct Diary;

impl Diary {
    fn record(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let submit = view.submit("Record Mood", "record", Value::Null);
        let moods = MOODS.iter().map(|mood| (mood.id, format!("{} {}", mood.emoji, mood.title)));
        let form = vec![
            kit::describe("", "How are you feeling right now?"),
            kit::choice("Dropdown", "mood", "Mood", screen["last"].clone(), moods),
            kit::choice("TagPicker", "tags", "Tags", json!([]), TAGS.iter().map(|(id, title)| (*id, (*title).to_owned()))),
            kit::field("TextArea", "notes", "Notes", json!(""), json!({"placeholder": "What happened? What should you remember?"})),
            kit::field("DatePicker", "date", "Date & Time", screen["now"].clone(), json!({"placeholder": "2026-12-24 18:30"})),
        ];
        ("Record Mood".into(), kit::form(form, vec![submit]))
    }

    fn search(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let words = |entry: &Value| format!("{} {} {}", kit::text(entry, "mood"), kit::text(entry, "notes"), tags_of(entry));
        let entries = kit::array(&screen["entries"]);
        let (found, more) = kit::visible(screen, entries.iter(), words);
        let detail = screen["detail"] == true;
        let mut rows = vec![];
        for entry in found {
            let (mood, tags, date) = (mood_of(entry), tags_of(entry), date_of(entry));
            let toggle = view.action(if detail { "Hide Details" } else { "Show Details" }, "detail", Value::Null);
            let actions = vec![toggle, kit::danger(view, "Delete Entry", "delete", entry["id"].clone())];
            let extras = if detail { vec![] } else { vec![date.clone()] };
            let mut row = Row { id: kit::text(entry, "id"), title: mood.title, subtitle: &tags, icon: json!(mood.emoji), extras, actions }.build();
            if detail {
                let notes = ui::escape_markdown(kit::text(entry, "notes"));
                let notes = if notes.is_empty() { "No notes" } else { &notes };
                let tags = if tags.is_empty() { "None" } else { &tags };
                let text = format!("## {} {}\n\n{notes}\n\n**Tags:** {tags}\n\n**Date:** {}", mood.emoji, mood.title, ui::escape_markdown(&date));
                kit::aside(&mut row, &text, vec![]);
            }
            rows.push(row);
        }
        if rows.is_empty() {
            let (title, message) = if entries.is_empty() {
                ("No Mood Entries Yet", "Record your first mood to see here how you feel over time.")
            } else {
                ("No Matching Moods", "Try another mood, tag or word from your notes.")
            };
            rows.push(kit::nothing(screen, title, message, &[]));
        }
        let props = kit::also(kit::props(screen, "Search moods, tags, or notes...", more), "isShowingDetail", detail);
        ("Moods".into(), kit::collection(screen, rows, props))
    }

    fn charts(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let entries = in_frame(kit::array(&screen["entries"]), frame(screen), Local::now().timestamp_millis());
        let empty = "## No mood entries for this time\n\nRecord your mood, or choose a longer time.".to_owned();
        let (trend, distribution) = if entries.is_empty() { (empty.clone(), empty) } else { (trend(&entries), distribution(&entries)) };
        let rows = [("Trend", "📈", trend), ("Distribution", "📊", distribution)].map(|(title, icon, text)| {
            let refresh = kit::refresh(view);
            let mut row = Row { id: title, title, icon: json!(icon), actions: vec![refresh], ..Row::default() }.build();
            kit::aside(&mut row, &text, vec![]);
            row
        });
        ("Mood Charts".into(), kit::collection(screen, rows.into(), json!({"isShowingDetail": true})))
    }
}

fn frame(screen: &Value) -> usize {
    FRAMES.iter().position(|(id, _, _)| screen["frame"] == *id).unwrap_or(USUAL_FRAME)
}

impl App for Diary {
    fn home(&self, command: &str, _: &Value) -> Value {
        match command {
            "record-mood" => json!({"kind": "record", "now": Local::now().format("%Y-%m-%d %H:%M").to_string()}),
            "view-charts" => json!({"kind": "charts", "frame": FRAMES[USUAL_FRAME].0}),
            _ => json!({"kind": "search", "search": "here"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let damaged = || Fault::titled("Diary Not Readable", "The file with your moods could not be read. Nothing was changed.");
        let mut store = sdk::read_store(ctx, STORE).await.map_err(|_| damaged())?;
        if !store["entries"].is_null() && !store["entries"].is_array() {
            return Err(damaged());
        }
        screen["last"] = json!(mood_of(&json!({"mood": store["last"]})).id);
        if screen["kind"] != "record" {
            screen["entries"] = store["entries"].take();
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match kit::text(screen, "kind") {
            "record" => self.record(screen, view),
            "charts" => self.charts(screen, view),
            _ => self.search(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "record" => {
                let entry = entry(&payload["formValues"])?;
                let mood = mood_of(&entry);
                let save = move |store: &mut Value| {
                    store["last"] = entry["mood"].clone();
                    if store["entries"].is_null() {
                        store["entries"] = json!([]);
                    }
                    let entries = store["entries"].as_array_mut().ok_or("Your saved moods cannot be read, so nothing was changed")?;
                    entries.insert(0, entry);
                    Ok(())
                };
                sdk::update_store(ctx, STORE, save).await?;
                return Ok(After::Left(format!("Mood recorded: {} {}", mood.emoji, mood.title)));
            }
            "detail" => screen["detail"] = json!(screen["detail"] != true),
            "frame" => screen["frame"] = payload["formValues"]["value"].clone(),
            "delete" => {
                if !kit::confirm(ctx, "Delete Mood Entry", "This entry and its notes will be gone for good.", "Delete").await? {
                    return Ok(After::Stay);
                }
                let remove = move |store: &mut Value| {
                    if let Some(entries) = store["entries"].as_array_mut() {
                        entries.retain(|entry| entry["id"] != data);
                    }
                    Ok(())
                };
                screen["entries"] = sdk::update_store(ctx, STORE, remove).await?["entries"].take();
                return Ok(After::Said("Mood entry deleted".into()));
            }
            _ => {}
        }
        Ok(After::Redraw)
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let options = FRAMES.iter().map(|(id, title, _)| (*id, *title));
        (screen["kind"] == "charts").then(|| view.dropdown("Select Timeframe", FRAMES[frame(screen)].0, "frame", options))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Diary, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_becomes_an_entry() {
        let made = entry(&json!({"mood": "happy", "tags": ["work", "x", 5], "notes": " Привет 🎉 ", "date": "2026-12-24 18:30"})).unwrap();
        assert_eq!((&made["mood"], &made["tags"], &made["notes"]), (&json!("happy"), &json!(["work"]), &json!("Привет 🎉")));
        assert!(date_of(&made).contains("18:30"));
        assert_eq!(kit::text(&made, "id").len(), 32);
        assert!(entry(&json!({"mood": "sad"})).unwrap()["at"].is_i64());
        assert!(entry(&json!({"mood": "sad", "date": "soon"})).is_err());
        assert!(entry(&json!({"mood": "furious"})).is_err());
        let long = entry(&json!({"mood": "sad", "notes": "я".repeat(100_000)})).unwrap();
        assert!(kit::text(&long, "notes").len() <= LONGEST_NOTE);
    }

    #[test]
    fn time_frames() {
        let day = 86_400_000i64;
        let entries: Vec<Value> = [-1, 0, 7, 8, 30, 31, 90, 365, 4000].iter().map(|n| json!({"at": 5000 * day - n * day})).collect();
        assert_eq!([0, 1, 2, 3, 4].map(|frame| in_frame(&entries, frame, 5000 * day).len()), [3, 5, 7, 8, 9]);
    }

    #[test]
    fn charts_draw_every_amount() {
        let entry = |n: i64| json!({"mood": MOODS[usize::try_from(n % 7).unwrap()].id, "at": n * 1000});
        for amount in [1, 2, 7, 5000] {
            let entries: Vec<Value> = (0..amount).map(entry).collect();
            let entries: Vec<&Value> = entries.iter().collect();
            for text in [trend(&entries), distribution(&entries)] {
                let encoded = text.split("base64,").nth(1).and_then(|rest| rest.split(')').next()).unwrap();
                let svg = String::from_utf8(STANDARD.decode(encoded).unwrap()).unwrap();
                assert!(svg.ends_with("</svg>") && !svg.contains("NaN") && !svg.contains("inf"), "{svg}");
                assert!(svg.matches('<').count() < 2000);
            }
        }
    }
}
