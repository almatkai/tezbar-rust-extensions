use crate::languages::{self, display_badge};
use crate::providers::ServiceResult;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk};

pub fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type": kind, "props": props, "children": children})
}

pub fn field(kind: &str, id: &str, title: &str, value: &str, required: bool) -> Value {
    node(
        kind,
        json!({"id": id, "title": title, "defaultValue": value, "required": required}),
        vec![],
    )
}

pub fn controlled_field(kind: &str, id: &str, title: &str, value: &str, required: bool) -> Value {
    node(
        kind,
        json!({"id": id, "title": title, "value": value, "defaultValue": value, "required": required}),
        vec![],
    )
}

pub fn password_field(id: &str, title: &str, required: bool, clear_now: bool) -> Value {
    let mut props = json!({"id": id, "title": title, "defaultValue": "", "required": required});
    if clear_now {
        props["value"] = json!("");
    }
    node("Form.PasswordField", props, vec![])
}

pub fn form_dropdown(
    id: &str,
    title: &str,
    value: &str,
    options: &[(&str, &str)],
    action_id: Option<&str>,
) -> Value {
    let items: Vec<Value> = options
        .iter()
        .map(|(val, label)| {
            node(
                "Form.Dropdown.Item",
                json!({"value": val, "title": label}),
                vec![],
            )
        })
        .collect();
    let mut props = json!({"id": id, "title": title, "value": value, "defaultValue": value});
    if let Some(aid) = action_id {
        props["actionId"] = json!(aid);
    }
    node("Form.Dropdown", props, items)
}

pub fn description(title: &str, text: &str) -> Value {
    node("Form.Description", json!({"title": title, "text": text}), vec![])
}

#[derive(Default)]
pub struct View {
    pub actions: Vec<Value>,
    pub routes: Map<String, Value>,
}

impl View {
    pub fn route(&mut self, verb: &str, data: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("a{}", NEXT.fetch_add(1, Ordering::Relaxed));
        self.routes
            .insert(id.clone(), json!({"verb": verb, "data": data}));
        id
    }

    pub fn action(&mut self, title: &str, verb: &str, data: Value) -> String {
        self.bind(title, verb, data, "Action", None)
    }

    pub fn destructive_action(&mut self, title: &str, verb: &str, data: Value) -> String {
        self.bind(title, verb, data, "Action", Some("destructive"))
    }

    pub fn bind(
        &mut self,
        title: &str,
        verb: &str,
        data: Value,
        kind: &str,
        style: Option<&str>,
    ) -> String {
        let id = self.route(verb, data);
        let mut obj = json!({"id": id, "title": title, "kind": kind});
        if let Some(s) = style {
            obj["style"] = json!(s);
        }
        self.actions.push(obj);
        id
    }

    pub fn finish(self, state: &mut Value, title: &str, root: Value) -> Value {
        state["actions"] = Value::Object(self.routes);
        sdk::view(title, root, self.actions)
    }

    pub fn form(
        mut self,
        state: &mut Value,
        title: &str,
        fields: Vec<Value>,
        submit: (&str, &str),
        mut extra: Vec<String>,
    ) -> Value {
        let primary = self.bind(submit.0, submit.1, Value::Null, "submit-form", None);
        extra.insert(0, primary.clone());
        self.finish(
            state,
            title,
            node(
                "Form",
                json!({"submitActionId": primary, "actionIds": extra}),
                fields,
            ),
        )
    }
}

fn to_math_bold(text: &str) -> String {
    if !text.is_ascii() || !text.chars().any(|c| c.is_ascii_alphanumeric()) {
        return text.to_string();
    }
    text.chars()
        .map(|c| match c {
            'A'..='Z' => char::from_u32(0x1D400 + (c as u32 - 'A' as u32)).unwrap_or(c),
            'a'..='z' => char::from_u32(0x1D41A + (c as u32 - 'a' as u32)).unwrap_or(c),
            '0'..='9' => char::from_u32(0x1D7CE + (c as u32 - '0' as u32)).unwrap_or(c),
            _ => c,
        })
        .collect()
}

pub fn render_service_markdown(
    selected: &ServiceResult,
    all_results: &[ServiceResult],
    flags_are_not_languages: bool,
    show_direction: bool,
) -> String {
    let mut parts = Vec::new();
    let from = languages::get_info(&selected.from_language);
    let to = languages::get_info(&selected.to_language);

    if selected.is_word && !selected.word.contains('\n') {
        let head = if selected.phonetic.is_empty() {
            format!("## {}", to_math_bold(&selected.word))
        } else {
            format!("## {} · `{}`", to_math_bold(&selected.word), selected.phonetic)
        };
        parts.push(head);
    } else {
        let quoted: String = selected
            .word
            .lines()
            .map(|l| format!("> {l}"))
            .collect::<Vec<_>>()
            .join("\n");
        parts.push(quoted);
    }

    if show_direction {
        parts.push(format!(
            "{} → {}",
            display_badge(from, flags_are_not_languages),
            display_badge(to, flags_are_not_languages)
        ));
    }

    if let Some(err) = &selected.error {
        parts.push(format!("**{}**\n\n⚠ {}", selected.service_label, err));
        return parts.join("\n\n");
    }

    if selected.kind == "dictionary" {
        parts.push(format!("**{}**", selected.service_label));
        if !selected.explanations.is_empty() {
            let list: String = selected
                .explanations
                .iter()
                .enumerate()
                .map(|(i, e)| format!("{}. {e}", i + 1))
                .collect::<Vec<_>>()
                .join("\n");
            parts.push(list);
        } else if !selected.translation.is_empty() {
            parts.push(selected.translation.clone());
        }
        if !selected.forms.is_empty() {
            let mut tbl = String::from("| Form | Value |\n| --- | --- |\n");
            for (k, v) in &selected.forms {
                tbl.push_str(&format!("| {k} | {v} |\n"));
            }
            parts.push(tbl);
        }
        if !selected.web_phrases.is_empty() {
            let mut tbl = String::from("| Phrase | Meaning |\n| --- | --- |\n");
            for (k, v) in &selected.web_phrases {
                tbl.push_str(&format!("| {k} | {v} |\n"));
            }
            parts.push(tbl);
        }
        if !selected.examples.is_empty() {
            let exs: String = selected
                .examples
                .iter()
                .map(|(s, t)| format!("- **{s}**\n  {t}"))
                .collect::<Vec<_>>()
                .join("\n");
            parts.push(exs);
        }
        for (title, summary) in &selected.summaries {
            parts.push(format!("**{title}**\n\n{summary}"));
        }
    } else {
        // Translation comparison: show selected translation first, then other translation services
        let mut trans: Vec<&ServiceResult> = all_results
            .iter()
            .filter(|r| r.kind == "translation" && r.error.is_none() && !r.translation.trim().is_empty())
            .collect();
        if let Some(pos) = trans.iter().position(|r| r.service_id == selected.service_id) {
            let item = trans.remove(pos);
            trans.insert(0, item);
        }
        for r in trans {
            parts.push(format!("**{}**\n\n{}", r.service_label, r.translation));
        }
    }

    parts.join("\n\n")
}

pub fn render_favorite_markdown(fav: &Value, flags_are_not_languages: bool) -> String {
    let word = fav["word"].as_str().unwrap_or("");
    let phonetic = fav["phonetic"].as_str().unwrap_or("");
    let is_word = fav["isWord"] == true;
    let from = languages::get_info(fav["fromLanguage"].as_str().unwrap_or("auto"));
    let to = languages::get_info(fav["toLanguage"].as_str().unwrap_or("en"));

    let mut parts = Vec::new();
    if is_word && !word.contains('\n') {
        if phonetic.is_empty() {
            parts.push(format!("## {}", to_math_bold(word)));
        } else {
            parts.push(format!("## {} · `{}`", to_math_bold(word), phonetic));
        }
    } else {
        let quoted: String = word.lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n");
        parts.push(quoted);
    }

    parts.push(format!(
        "{} → {}",
        display_badge(from, flags_are_not_languages),
        display_badge(to, flags_are_not_languages)
    ));

    let services: Vec<ServiceResult> = fav["services"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(ServiceResult::from_json)
        .collect();

    for s in &services {
        if s.error.is_some() {
            continue;
        }
        if s.kind == "dictionary" {
            let mut block = format!("**{}**", s.service_label);
            if !s.explanations.is_empty() {
                let list: String = s
                    .explanations
                    .iter()
                    .enumerate()
                    .map(|(i, e)| format!("{}. {e}", i + 1))
                    .collect::<Vec<_>>()
                    .join("\n");
                block.push_str(&format!("\n\n{list}"));
            }
            parts.push(block);
        } else if !s.translation.trim().is_empty() {
            parts.push(format!("**{}**\n\n{}", s.service_label, s.translation));
        }
    }

    parts.join("\n\n---\n\n")
}
