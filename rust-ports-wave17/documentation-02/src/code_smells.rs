//! The Code Smells Catalog of luzkan.github.io: by name, or by one of three kinds of category.
use crate::{
    kit::{self, text, App, Fault, Row, View},
    public::{self, Table},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const TABLE: Table = Table { path: "code-smells/src/data/code-smells.ts", read };

/// Headline, name in the table and the categories, as the catalog has them.
const KINDS: [(&str, &str, &[&str]); 3] = [
    (
        "Obstructions",
        "Obstruction",
        &["Bloaters", "Change Preventers", "Couplers", "Data Dealers", "Dispensables", "Functional Abusers", "Lexical Abusers", "Obfuscator", "Object Oriented Abusers", "Others"],
    ),
    (
        "Occurrences",
        "Ocurrence",
        &["Conditional Logic", "Data", "Duplication", "Interfaces", "Measured Smells", "Message Calls", "Names", "Responsibility", "Unnecessary Complexity"],
    ),
    (
        "Smell Hierarchies",
        "SmellHierarchies",
        &["Antipattern", "Architecture Smell", "Code Smell", "Design Smell", "Implementation Smell", "Linguistic Smell"],
    ),
];

fn read(source: &str) -> Option<Value> {
    let list = public::list_in(source)?;
    let good = |smell: &Value| !text(smell, "name").is_empty() && text(smell, "link").starts_with("https://") && smell["categories"].is_object();
    list.as_array().is_some_and(|smells| !smells.is_empty() && smells.iter().all(good)).then_some(list)
}

fn contains(name: &str, query: &str) -> bool {
    name.to_lowercase().contains(&query.to_lowercase())
}

fn smell(view: &mut View, smell: &Value) -> Value {
    let (name, link) = (text(smell, "name"), text(smell, "link"));
    let go = kit::open(view, &format!("Go to {name}"), link);
    let copy = kit::copy(view, "Copy Link to Clipboard", link, "Link copied");
    kit::shortcut(view, &["cmd"], ".");
    Row { id: link, title: name, icon: kit::icon("link", "blue"), actions: vec![go, copy], ..Row::default() }.build()
}

struct Smells;

impl App for Smells {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": "here"})
    }

    async fn load(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        // A category brings its smells along.
        if !screen["smells"].is_array() {
            screen["smells"] = public::table(ctx, &TABLE).await?;
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (query, smells) = (text(screen, "query"), kit::array(&screen["smells"]));
        let found: Vec<&Value> = smells.iter().filter(|smell| contains(text(smell, "name"), query)).collect();
        if let Some(category) = screen["category"].as_str() {
            let mut rows: Vec<Value> = found.into_iter().map(|one| smell(view, one)).collect();
            if rows.is_empty() {
                rows.push(kit::nothing("No Smells Found", "Try another word.", &[]));
            }
            return (category.into(), kit::list(rows, kit::props(screen, &format!("Showing {} {category}", smells.len()), false)));
        }
        let mut parts = vec![];
        for (headline, kind, categories) in KINDS {
            let rows: Vec<Value> = categories
                .iter()
                .filter(|name| contains(name, query))
                .map(|name| {
                    let members: Vec<&Value> = smells.iter().filter(|smell| kit::array(&smell["categories"][kind]).iter().any(|one| one == name)).collect();
                    let show = view.action(&format!("Show {name}"), "push", json!({"search": "here", "category": name, "smells": members}));
                    Row { id: &format!("{kind}/{name}"), title: name, icon: kit::icon("folder", "blue"), actions: vec![show], ..Row::default() }.build()
                })
                .collect();
            if !rows.is_empty() {
                parts.push(tezbar_port_kit::ui::node("List.Section", json!({"title": headline, "subtitle": "Category"}), rows));
            }
        }
        if !found.is_empty() {
            let rows = found.into_iter().map(|one| smell(view, one)).collect();
            parts.push(tezbar_port_kit::ui::section("Smells", rows));
        }
        if parts.is_empty() {
            parts.push(kit::nothing("No Smells Found", "Try another word.", &[]));
        }
        ("Search smells".into(), kit::list(parts, kit::props(screen, "Search...", false)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Smells, ctx, command, op, payload, state).await
}
