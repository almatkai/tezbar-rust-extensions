//! Turns a task, a mood and a reason into one sentence, and offers a list of moods to copy.
use crate::kit::{self, text, After, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "moods";

const CATEGORIES: [(&str, &str); 4] = [
    ("all", "All"),
    ("personal-development", "Personal Development"),
    ("efficiency-and-execution", "Efficiency and Execution"),
    ("interpersonal-relationships-and-collaboration", "Interpersonal Relationships and Collaboration"),
];

/// Group, category (an index into `CATEGORIES`) and moods.
const GROUPS: [(&str, usize, &[&str]); 9] = [
    ("Self-Improvement", 1, &["😌 calm", "📅 discipline", "⌛ patience"]),
    ("Learning and Growth", 1, &["🤔 curiosity", "🔄 reflection", "📊 analytical"]),
    ("Positive Mindset", 1, &["😄 optimism", "🚀 self-motivation", "🦸 courage"]),
    ("Task-Oriented", 2, &["🎯 focus", "🏋️ persistence", "⏱️ efficiency"]),
    ("Decision Making and Action", 2, &["💡 proactivity", "🤷‍♂️ decisiveness", "💼 determination"]),
    ("Adaptation and Innovation", 2, &["🌱 adaptability", "💡 innovation", "🧠 open-mindedness"]),
    ("Team Collaboration", 3, &["🤝 collaborative", "🗂️ organization", "🔗 responsibility"]),
    ("Psychological Resilience", 3, &["🛡️ resilience", "✊ empowerment", "⚖️ balanced"]),
    ("Creativity and Inspiration", 3, &["🎨 inspired"]),
];

struct Moods;

/// The user's own mood words, each once.
fn custom(raw: &str) -> Vec<String> {
    let mut moods: Vec<String> = vec![];
    for mood in raw.split(',').map(|mood| ui::clean_line(mood, 100)).filter(|mood| !mood.is_empty()).take(200) {
        if !moods.contains(&mood) {
            moods.push(mood);
        }
    }
    moods
}

fn sentence(values: &Value) -> Result<String, Fault> {
    let task = text(values, "task").trim();
    if task.is_empty() {
        return Err(Fault::titled("Task Is Missing", "Say what you want to do."));
    }
    let moods: Vec<&str> = kit::array(&values["mood"]).iter().filter_map(Value::as_str).collect();
    let mut out = format!("I want to {task}");
    if !moods.is_empty() {
        out.push_str(&format!(" with a mindset of {}", moods.join(", ")));
    }
    let reason = text(values, "reason").trim();
    if !reason.is_empty() {
        out.push_str(&format!(" because {reason}"));
    }
    Ok(out + ": ")
}

fn draw_form(screen: &Value, view: &mut View) -> Value {
    let copy_first = screen["copyFirst"] == true;
    let mut actions = vec![view.submit("Copy", "copy-sentence", Value::Null), view.submit("Paste", "paste-sentence", Value::Null)];
    if !copy_first {
        actions.reverse();
        view.actions.reverse();
    }
    let moods = kit::array(&screen["moods"]).iter().filter_map(Value::as_str).map(|mood| (mood, mood.to_owned()));
    let mut mood = kit::choice("TagPicker", "mood", "Mood", json!([]), moods);
    mood["props"]["placeholder"] = json!("Which mindset do you need?");
    let fields = vec![
        kit::field("TextField", "task", "Task", json!(""), json!({"placeholder": "What do you want to do?", "required": true})),
        mood,
        kit::field("TextField", "reason", "Reason", json!(""), json!({"placeholder": "Why do you want to do it?"})),
    ];
    kit::form(fields, actions)
}

impl App for Moods {
    fn home(&self, command: &str, payload: &Value) -> Value {
        if command == "select-moods" {
            return json!({"kind": "list", "category": "all", "chosen": []});
        }
        let preferences = &payload["preferences"];
        json!({"kind": "form", "copyFirst": text(preferences, "defaultAction") != "paste", "moods": custom(text(preferences, "customMoods"))})
    }

    async fn load(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "list" {
            // Without the remembered category the list simply starts with all moods.
            let kept = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            if let Some((id, _)) = CATEGORIES.iter().find(|(id, _)| kept["category"] == *id) {
                screen["category"] = json!(id);
            }
        }
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        (screen["kind"] == "list").then(|| view.dropdown("Category", text(screen, "category"), "category", CATEGORIES.into_iter()))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] != "list" {
            return ("Clarify Intention".into(), draw_form(screen, view));
        }
        let category = text(screen, "category");
        let chosen = kit::array(&screen["chosen"]);
        let mut sections = vec![];
        for (name, index, moods) in GROUPS {
            let (id, label) = CATEGORIES[index];
            if category != "all" && category != id {
                continue;
            }
            let rows = moods.iter().map(|mood| {
                let picked = chosen.iter().any(|chosen| chosen == mood);
                let mut actions = vec![view.action("Toggle Selection", "toggle", *mood)];
                if !chosen.is_empty() {
                    actions.push(view.action("Copy the Selected Moods", "copy-moods", Value::Null));
                }
                Row { id: mood, title: mood, extras: vec![if picked { "Selected" } else { "" }.into()], actions, ..Row::default() }.build()
            });
            let rows = rows.collect();
            let mut section = ui::section(name, rows);
            section["props"]["subtitle"] = json!(label);
            sections.push(section);
        }
        ("Select Moods".into(), kit::list(sections, json!({"searchBarPlaceholder": "Search moods..."})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "copy-sentence" => {
                kit::copy_text(ctx, &sentence(&payload["formValues"])?).await?;
                Ok(After::Left("Intention copied to clipboard".into()))
            }
            "paste-sentence" => {
                kit::paste(ctx, &sentence(&payload["formValues"])?).await?;
                Ok(After::Left("Intention pasted".into()))
            }
            "category" => {
                let picked = text(&payload["formValues"], "value");
                let Some((id, _)) = CATEGORIES.iter().find(|(id, _)| *id == picked) else { return Ok(After::Stay) };
                screen["category"] = json!(id);
                let id = json!({"category": id});
                sdk::update_store(ctx, STORE, move |store| {
                    *store = id;
                    Ok(())
                })
                .await?;
                Ok(After::Redraw)
            }
            "toggle" => {
                let mut chosen = kit::array(&screen["chosen"]).to_vec();
                match chosen.iter().position(|mood| *mood == data) {
                    Some(at) => drop(chosen.remove(at)),
                    None => chosen.push(data),
                }
                screen["chosen"] = json!(chosen);
                Ok(After::Redraw)
            }
            "copy-moods" => {
                let chosen: Vec<&str> = kit::array(&screen["chosen"]).iter().filter_map(Value::as_str).collect();
                kit::copy_text(ctx, &chosen.join(", ")).await?;
                Ok(After::Said("Copied the selected moods".into()))
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Moods, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_leave_out_what_is_empty() {
        assert_eq!(sentence(&json!({"task": " write "})).unwrap(), "I want to write: ");
        let all = json!({"task": "писать", "mood": ["calm", "🎯 focus"], "reason": "it helps"});
        assert_eq!(sentence(&all).unwrap(), "I want to писать with a mindset of calm, 🎯 focus because it helps: ");
        assert!(sentence(&json!({"task": "  ", "reason": "x"})).is_err());
        assert!(sentence(&Value::Null).is_err());
    }

    #[test]
    fn mood_words_are_unique() {
        assert_eq!(custom(" calm, ,focus,calm,тихо 🌙\n"), ["calm", "focus", "тихо 🌙"]);
        assert!(custom("").is_empty());
    }
}
