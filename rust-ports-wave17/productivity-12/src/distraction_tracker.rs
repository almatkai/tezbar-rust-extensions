//! Distraction Tracker: notes about what pulled the user away, kept only on this computer.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use chrono::{DateTime, Local, LocalResult, NaiveDateTime, TimeZone};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "distractions";
const LIST: &str = "entries";
const CLOCK: &str = "%Y-%m-%d %H:%M";

/// Id, name and face of every feeling.
const FEELINGS: [(&str, &str, &str); 20] = [
    ("afraid", "Afraid", "😨"),
    ("worried", "Worried", "😟"),
    ("overwhelmed", "Overwhelmed", "🤯"),
    ("lonely", "Lonely", "😔"),
    ("jealous", "Jealous", "😒"),
    ("frustrated", "Frustrated", "😤"),
    ("angry", "Angry", "😠"),
    ("hungry", "Hungry", "😋"),
    ("embarrassed", "Embarrassed", "😳"),
    ("tired", "Tired", "😴"),
    ("bored", "Bored", "🥱"),
    ("nervous", "Nervous", "😬"),
    ("sad", "Sad", "😢"),
    ("guilty", "Guilty", "😣"),
    ("confused", "Confused", "😕"),
    ("excited", "Excited", "🤩"),
    ("insecure", "Insecure", "🫣"),
    ("anxious", "Anxious", "😰"),
    ("pressured", "Pressured", "😫"),
    ("resentful", "Resentful", "😾"),
];
const CAUSES: [(&str, &str, &str); 3] = [
    ("internalTrigger", "Internal", "It came from inside, such as a feeling"),
    ("externalTrigger", "External", "Something around me caused it, such as a call"),
    ("planningProblem", "Planning Problem", "My plan for the time was not realistic"),
];

struct Tracker {
    listing: bool,
}

fn feeling(entry: &Value) -> String {
    let id = text(entry, "feeling");
    FEELINGS.iter().find(|(known, ..)| *known == id).map_or_else(|| id.to_owned(), |(_, name, face)| format!("{face} {name}"))
}

/// The typed local time. A time that the clock skips or shows twice counts as the earlier one.
fn typed_time(raw: &str) -> Option<DateTime<Local>> {
    if let Ok(at) = DateTime::parse_from_rfc3339(raw) {
        return Some(at.with_timezone(&Local));
    }
    let formats = [CLOCK, "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S"];
    let wall = formats.iter().find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok())?;
    if !(1970..=2200).contains(&chrono::Datelike::year(&wall)) {
        return None;
    }
    match Local.from_local_datetime(&wall) {
        LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => Some(at),
        LocalResult::None => Local.from_local_datetime(&wall.checked_add_signed(chrono::TimeDelta::hours(1))?).earliest(),
    }
}

fn shown_time(entry: &Value) -> String {
    let at = DateTime::parse_from_rfc3339(text(entry, "time"));
    at.map(|at| at.with_timezone(&Local).format(CLOCK).to_string()).unwrap_or_default()
}

fn moment(entry: &Value) -> i64 {
    DateTime::parse_from_rfc3339(text(entry, "time")).map_or(i64::MIN, |at| at.timestamp())
}

fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "The computer gave no random number")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// What the form says, or its mistakes.
fn read_form(payload: &Value) -> Result<Value, Vec<(&'static str, String)>> {
    let mut errors = vec![];
    let raw = kit::given(payload, "time");
    let at = if raw.is_empty() { Some(Local::now()) } else { typed_time(raw) };
    if at.is_none() {
        errors.push(("time", "Write the time like 2026-03-05 14:30".to_owned()));
    }
    let title = ui::clean_line(kit::given(payload, "title"), 1000);
    if title.is_empty() {
        errors.push(("title", "Say what distracted you".into()));
    }
    let chosen = kit::given(payload, "feeling");
    if !FEELINGS.iter().any(|(id, ..)| *id == chosen) {
        errors.push(("feeling", "Choose a feeling".into()));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut entry = json!({
        "time": at.map(|at| at.to_rfc3339()), "title": title, "feeling": chosen,
        "ideas": ui::bounded(kit::given(payload, "ideas"), 100_000),
    });
    for (id, ..) in CAUSES {
        entry[id] = json!(kit::ticked(payload, id));
    }
    Ok(entry)
}

fn causes(entry: &Value) -> Vec<(String, String)> {
    let colors = ["#a05cf0", "#4a8df8", "#f0883a"];
    CAUSES.iter().zip(colors).filter(|((id, ..), _)| entry[id] == true).map(|((_, name, _), color)| ((*name).to_owned(), color.to_owned())).collect()
}

fn form(screen: &Value, view: &mut View) -> Page {
    let entry = &screen["entry"];
    let editing = entry.is_object();
    let time = if editing { shown_time(entry) } else { text(screen, "opened").to_owned() };
    let mut feelings = vec![json!(["", "Choose a feeling"])];
    feelings.extend(FEELINGS.iter().map(|(id, name, face)| json!([id, format!("{face} {name}")])));
    let submit = view.submit(if editing { "Save Changes" } else { "Save Distraction" }, "save", Value::Null);
    let mut fields = vec![
        kit::describe("", "Note what pulled you away while you still remember it."),
        kit::field("DatePicker", "time", "Time", screen, json!(time), json!({"placeholder": "2026-03-05 14:30"})),
        kit::field("TextField", "title", "Distraction", screen, json!(text(entry, "title")), json!({"placeholder": "What did you do instead?"})),
        kit::field("Dropdown", "feeling", "Feeling Before It", screen, json!(text(entry, "feeling")), json!({"options": feelings})),
    ];
    for (id, name, label) in CAUSES {
        fields.push(kit::field("Checkbox", id, name, screen, json!(entry[id] == true), json!({"label": label})));
    }
    fields.push(kit::field("TextArea", "ideas", "Ideas", screen, json!(text(entry, "ideas")), json!({"placeholder": "What would help next time?"})));
    Page::new(if editing { "Edit Distraction" } else { "Track Distraction" }, kit::form(fields, vec![submit]))
}

impl App for Tracker {
    fn home(&self, _payload: &Value) -> Value {
        if self.listing { kit::listing("list", json!({})) } else { json!({"kind": "form"}) }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        // Before a new note is written the file is tried, so that a damaged one shows up first.
        let mut rows = kit::entries(ctx, STORE, LIST).await?;
        match text(screen, "kind") {
            "list" => {
                rows.sort_by_key(|row| std::cmp::Reverse(moment(row)));
                screen["rows"] = rows.into();
            }
            "entry" => {
                let id = text(&screen["entry"], "id").to_owned();
                screen["entry"] = rows.into_iter().find(|row| row["id"] == id).ok_or_else(|| Fault::titled("Not There Anymore", "This entry was deleted. Go back to the list."))?;
            }
            _ => screen["opened"] = json!(Local::now().format(CLOCK).to_string()),
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "form" => return form(screen, view),
            "entry" => {
                let entry = &screen["entry"];
                let mut ids = vec![
                    view.action("Edit", "push", json!({"kind": "form", "below": true, "entry": entry})),
                    kit::danger(view, "Delete Distraction", "delete", entry.clone()),
                ];
                if screen["below"] != true {
                    ids.insert(0, view.action("Track Another", "another", Value::Null));
                }
                let ideas = text(entry, "ideas");
                let ideas = if ideas.is_empty() { "*None noted.*".into() } else { ui::escape_markdown(ideas) };
                let markdown = format!("# {}\n\n## Ideas\n\n{ideas}", ui::escape_markdown(text(entry, "title")));
                let facts = vec![
                    kit::fact("Time", shown_time(entry)),
                    kit::tagged("Feeling", feeling(entry), "#4a8df8"),
                    kit::Fact::Tags("Triggers".into(), causes(entry)),
                ];
                return Page::new(text(entry, "title"), kit::detail(&markdown, facts, ids));
            }
            _ => {}
        }
        let words = |row: &&Value| format!("{} {} {}", text(row, "title"), text(row, "ideas"), feeling(row));
        let (found, more) = kit::window(screen, kit::array(&screen["rows"]).iter(), words);
        let mut rows = vec![];
        for entry in found {
            let mut accessories: Vec<Value> = causes(entry).into_iter().map(|(name, color)| kit::tag(name, &color)).collect();
            accessories.extend([kit::tag(feeling(entry), "#4a8df8"), kit::note(shown_time(entry))]);
            let actions = vec![
                view.action("Show Details", "push", json!({"kind": "entry", "below": true, "entry": entry})),
                view.action("Edit", "push", json!({"kind": "form", "below": true, "entry": entry})),
                kit::danger(view, "Delete Distraction", "delete", entry.clone()),
            ];
            rows.push(Row { id: text(entry, "id"), title: text(entry, "title"), subtitle: text(entry, "ideas"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let ids = [view.action("Track Distraction", "push", json!({"kind": "form", "below": true}))];
            rows.push(kit::nothing(screen, "Nothing Tracked Yet", "Note a distraction and it appears here.", &ids));
        }
        Page::new("Distractions", kit::searchable("Search distractions", more, rows))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "delete" {
            let title = text(&data, "title").to_owned();
            if !kit::confirm(ctx, &format!("Delete “{}”?", ui::clean_line(&title, 100)), "This entry cannot be brought back.", "Delete").await? {
                return Ok(After::Stay);
            }
            let id = data["id"].clone();
            kit::edit(ctx, STORE, LIST, move |rows| {
                rows.retain(|row| row["id"] != id);
                Ok(())
            }).await?;
            if screen["below"] == true {
                return kit::done("Distraction Deleted", title);
            }
            if screen["kind"] == "entry" {
                *screen = json!({"kind": "form"});
            }
            return kit::changed("Distraction Deleted", title);
        }
        if verb == "another" {
            *screen = json!({"kind": "form"});
            return Ok(After::Reload);
        }
        let mut entry = read_form(payload).map_err(|errors| kit::invalid(screen, payload, &errors))?;
        // What was typed stays in the form when it cannot be saved.
        kit::typed(screen, payload);
        let title = text(&entry, "title").to_owned();
        let known = text(&screen["entry"], "id").to_owned();
        entry["id"] = json!(if known.is_empty() { new_id()? } else { known.clone() });
        let saved = json!({"kind": "entry", "entry": {"id": entry["id"]}});
        kit::edit(ctx, STORE, LIST, move |rows| {
            match rows.iter_mut().find(|row| !known.is_empty() && row["id"] == known) {
                Some(row) => *row = entry,
                // An entry that was deleted meanwhile is kept as a new one rather than lost.
                None => rows.push(entry),
            }
            Ok(())
        }).await?;
        if screen["below"] == true {
            return kit::done("Distraction Saved", title);
        }
        Ok(After::Next(saved, "Distraction Saved".into(), title))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Tracker { listing: command == "list-distractions" }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_times_are_checked() {
        let back = |raw: &str| typed_time(raw).map(|at| at.format(CLOCK).to_string());
        assert_eq!(back("2026-03-05 14:30").as_deref(), Some("2026-03-05 14:30"));
        assert_eq!(back("2026-03-05T14:30").as_deref(), Some("2026-03-05 14:30"));
        for bad in ["вчера", "2026-02-30 10:00", "9999-01-01 00:00", "0001-01-01 00:00", "2026-03-05"] {
            assert_eq!(back(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_form_names_every_mistake() {
        let errors = read_form(&json!({"formValues": {"time": "x", "title": " ", "feeling": "other"}})).unwrap_err();
        assert_eq!(errors.iter().map(|(field, _)| *field).collect::<Vec<_>>(), ["time", "title", "feeling"]);
        let entry = read_form(&json!({"formValues": {"title": "Чат 😀", "feeling": "bored", "planningProblem": true}})).unwrap();
        // The original showed the planning mark for internal triggers instead.
        assert_eq!(causes(&entry), [("Planning Problem".to_owned(), "#f0883a".to_owned())]);
        assert_eq!((feeling(&entry), shown_time(&entry).is_empty()), ("🥱 Bored".into(), false));
        assert_eq!(new_id().unwrap().len(), 32);
    }
}
