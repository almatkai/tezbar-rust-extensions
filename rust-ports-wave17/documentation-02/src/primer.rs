//! The components of Primer, GitHub's design system, and the props of their React versions.
use crate::kit::{self, text, After, App, Fact, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const DATA: &str = "https://primer-5dd8f1e892-26441320.drafts.github.io/components.json";
const DOCS: &str = "https://primer.style/design/components";
/// The choice in the menu that shows every part of a component.
const ALL: &str = "all";

fn status_colour(status: &str) -> &'static str {
    match status {
        "alpha" => "orange",
        "beta" => "yellow",
        "stable" => "green",
        "deprecated" => "red",
        _ => "secondary",
    }
}

fn sentence_case(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// What the screens need of a component; the file has much more.
fn component(raw: &Value) -> Option<Value> {
    let part = |raw: &Value| {
        let props: Vec<Value> = kit::array(&raw["props"])
            .iter()
            .filter(|prop| prop["name"].is_string())
            .map(|prop| {
                json!({
                    "name": prop["name"], "type": text(prop, "type"), "required": prop["required"] == true, "deprecated": prop["deprecated"] == true,
                    "description": text(prop, "description"), "default": text(prop, "defaultValue"),
                })
            })
            .collect();
        json!({"name": text(raw, "name"), "props": props})
    };
    let react = raw["implementations"]["react"].is_object().then(|| {
        let react = &raw["implementations"]["react"];
        let parts: Vec<Value> = std::iter::once(react).chain(kit::array(&react["subcomponents"])).filter(|one| one["name"].is_string()).map(part).collect();
        json!({"name": text(react, "name"), "status": text(react, "status"), "reviewed": react["a11yReviewed"] == true, "parts": parts})
    });
    Some(json!({"id": raw["id"].as_str()?, "name": raw["name"].as_str()?, "description": text(raw, "description"), "react": react}))
}

struct Primer;

impl Primer {
    fn components(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let words = |one: &Value| format!("{} {}", text(one, "name"), text(&one["react"], "name"));
        let (found, more) = kit::visible(screen, kit::array(&screen["rows"]), words);
        let mut rows = vec![];
        for one in found {
            let (id, react) = (text(one, "id"), &one["react"]);
            let docs = format!("{DOCS}/{id}");
            let mut actions = vec![kit::open(view, "Open Documentation", &docs)];
            let mut facts = vec![];
            if react.is_object() {
                let name = text(react, "name");
                actions.push(kit::open(view, "Open React Documentation", &format!("{docs}/react")));
                actions.push(kit::copy(view, "Copy React Component Name", name, "Name copied"));
                actions.push(kit::open(view, "Open React Source Code", &format!("https://github.com/primer/react/blob/main/src/{name}")));
                actions.push(view.action("View React Props", "push", json!({"search": "here", "name": name, "docs": format!("{docs}/react#props"), "part": ALL,"parts": react["parts"]})));
                let (status, reviewed) = (text(react, "status"), react["reviewed"] == true);
                facts.push(Fact::Tags("React Implementation", vec![(sentence_case(status), status_colour(status))]));
                let review = if reviewed { ("Reviewed", "purple") } else { ("Not reviewed", "secondary") };
                facts.push(Fact::Tags("React Accessibility", vec![(review.0.into(), review.1)]));
            } else {
                facts.push(Fact::Label("React Implementation", "Not available".into()));
            }
            let mut row = Row { id, title: text(one, "name"), icon: kit::icon("document", "blue"), actions, ..Row::default() }.build();
            kit::aside(&mut row, &format!("# {}\n{}", kit::md(&one["name"]), ui::escape_markdown(text(one, "description"))), facts);
            rows.push(row);
        }
        let root = if rows.is_empty() { kit::nothing("No Components Found", "Try another word.", &[]) } else { ui::section("Components", rows) };
        ("Primer".into(), kit::list(vec![root], kit::also(kit::props(screen, "Search components...", more), "isShowingDetail", true)))
    }

    fn props(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (name, chosen, docs) = (text(screen, "name"), text(screen, "part"), text(screen, "docs"));
        let mut parts = vec![];
        for part in kit::array(&screen["parts"]).iter().filter(|part| chosen == ALL || part["name"] == chosen) {
            let mut rows = vec![];
            for (index, prop) in kit::array(&part["props"]).iter().enumerate().filter(|(_, prop)| kit::matches(text(screen, "query"), text(prop, "name"))) {
                let title = text(prop, "name");
                let actions = vec![kit::copy(view, "Copy Prop Name", title, "Name copied"), kit::open(view, "Open Documentation", docs)];
                let extras = [("required", "Required"), ("deprecated", "Deprecated")].iter().filter(|(flag, _)| prop[*flag] == true).map(|(_, word)| (*word).to_owned()).collect();
                let mut row = Row { id: &format!("{} {index} {title}", text(part, "name")), title, extras, actions, ..Row::default() }.build();
                let about = format!("# {}\n\n{}\n{}", kit::md(&prop["name"]), kit::code_block("typescript", text(prop, "type")), ui::escape_markdown(text(prop, "description")));
                let default = if text(prop, "default").is_empty() { "n/a" } else { text(prop, "default") };
                kit::aside(&mut row, &about, vec![Fact::Label("Default Value", default.into())]);
                rows.push(row);
            }
            if !rows.is_empty() {
                parts.push(ui::section(text(part, "name"), rows));
            }
        }
        if parts.is_empty() {
            parts.push(kit::nothing("No Props Found", "Try another word or another part of the component.", &[]));
        }
        let placeholder = format!("Search {} props...", if chosen == ALL { name } else { chosen });
        (format!("{name} Props"), kit::list(parts, kit::also(kit::props(screen, &placeholder, false), "isShowingDetail", true)))
    }
}

impl App for Primer {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": "here"})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        // The props of one component came along with the list.
        if !screen["parts"].is_array() {
            let answer = kit::fetch(DATA, "Primer").await?;
            let rows: Vec<Value> = kit::rows(&answer["components"], "Primer")?.iter().filter_map(component).collect();
            screen["rows"] = rows.into();
        }
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let parts = screen["parts"].as_array()?;
        let mut options = vec![(ALL.to_owned(), "All".to_owned())];
        options.extend(parts.iter().map(|part| (text(part, "name").to_owned(), kit::show(&part["name"]))));
        Some(kit::choices(view, "Filter by subcomponent", text(screen, "part"), options))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "choose" {
            screen["part"] = json!(kit::chosen(payload));
        }
        Ok(After::Redraw)
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["parts"].is_array() { self.props(screen, view) } else { self.components(screen, view) }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Primer, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn components_are_reduced_to_what_is_shown() {
        let raw = json!({"id": "a", "name": "A", "description": null, "implementations": {"react": {"name": "Aa", "status": "beta", "a11yReviewed": true, "stories": [1],
            "props": [{"name": "x", "type": "string", "required": true}, 5], "subcomponents": [{"name": "Aa.B", "props": null}, {}]}}});
        let made = component(&raw).unwrap();
        assert_eq!(made["react"]["parts"][0]["props"], json!([{"name": "x", "type": "string", "required": true, "deprecated": false, "description": "", "default": ""}]));
        assert_eq!(made["react"]["parts"][1], json!({"name": "Aa.B", "props": []}));
        assert!(made["react"]["parts"][2].is_null());
        assert!(component(&json!({"id": "a", "name": "A"})).unwrap()["react"].is_null());
        assert!(component(&json!([1])).is_none() && component(&json!({"id": 1, "name": "A"})).is_none());
        assert_eq!((sentence_case("beta"), sentence_case("")), ("Beta".into(), String::new()));
    }
}
