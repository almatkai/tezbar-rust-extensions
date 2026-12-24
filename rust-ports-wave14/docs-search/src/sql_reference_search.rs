//! SQL reference: a small offline collection of syntax, examples and notes for four databases.
use crate::{
    docs::{self, Listing, Step},
    html,
};
use serde_json::{json, Value};
use std::sync::OnceLock;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const DIALECTS: [(&str, &str); 4] = [("postgres", "PostgreSQL"), ("mysql", "MySQL"), ("sqlite", "SQLite"), ("tsql", "T-SQL")];
const KINDS: [(&str, &str, &str); 6] = [
    ("keyword", "Keyword", "Keywords"),
    ("clause", "Clause", "Clauses"),
    ("function", "Function", "Functions"),
    ("operator", "Operator", "Operators"),
    ("datatype", "Data Type", "Data Types"),
    ("pattern", "Pattern", "Patterns"),
];

#[derive(Default)]
struct Block {
    /// Empty for the block that fits every dialect without one of its own.
    dialects: Vec<&'static str>,
    code: String,
}

#[derive(Default)]
struct Entry {
    title: &'static str,
    kind: &'static str,
    tags: &'static str,
    about: &'static str,
    /// Empty when all dialects have it.
    only: Vec<&'static str>,
    syntax: Vec<Block>,
    examples: Vec<Block>,
    notes: Vec<(&'static str, &'static str)>,
    related: Vec<&'static str>,
}

fn entries() -> &'static [Entry] {
    static ENTRIES: OnceLock<Vec<Entry>> = OnceLock::new();
    ENTRIES.get_or_init(|| parse(include_str!("sql_reference_search/entries.txt")))
}

/// The format is described at the top of the file.
fn parse(source: &'static str) -> Vec<Entry> {
    let mut found: Vec<Entry> = vec![];
    let mut in_example = false;
    for line in source.lines() {
        if let Some(head) = line.strip_prefix("# ") {
            let mut parts = head.split('|').map(str::trim);
            let mut next = || parts.next().unwrap_or_default();
            found.push(Entry { title: next(), kind: next(), tags: next(), ..Entry::default() });
            continue;
        }
        let Some(entry) = found.last_mut() else { continue };
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        if let Some(code) = line.strip_prefix("    ") {
            let blocks = if in_example { &mut entry.examples } else { &mut entry.syntax };
            if let Some(block) = blocks.last_mut() {
                if !block.code.is_empty() {
                    block.code.push('\n');
                }
                block.code.push_str(code);
            }
        } else if matches!(word, "syntax" | "example") {
            in_example = word == "example";
            let blocks = if in_example { &mut entry.examples } else { &mut entry.syntax };
            blocks.push(Block { dialects: rest.split_whitespace().collect(), code: String::new() });
        } else if word == "only" {
            entry.only = rest.split_whitespace().collect();
        } else if word == "see" {
            entry.related = rest.split(", ").collect();
        } else if word == "-" {
            let own = rest.split_once(": ").filter(|(name, _)| DIALECTS.iter().any(|(id, _)| id == name));
            entry.notes.push(own.unwrap_or(("", rest)));
        } else if entry.about.is_empty() {
            entry.about = line;
        }
    }
    found
}

fn code<'a>(blocks: &'a [Block], dialect: &str) -> &'a str {
    let own = blocks.iter().find(|block| block.dialects.contains(&dialect));
    own.or(blocks.iter().find(|block| block.dialects.is_empty())).map_or("", |block| &block.code)
}

fn has(entry: &Entry, dialect: &str) -> bool {
    entry.only.is_empty() || entry.only.contains(&dialect)
}

fn label(dialect: &str) -> &'static str {
    DIALECTS.iter().find(|(id, _)| *id == dialect).map_or("", |(_, name)| name)
}

fn known(dialect: &str) -> Option<&'static str> {
    DIALECTS.iter().map(|(id, _)| *id).find(|id| *id == dialect)
}

fn text(entry: &Entry, dialect: &str, compare: bool) -> String {
    let kind = KINDS.iter().find(|(id, ..)| *id == entry.kind).map_or("", |(_, name, _)| name);
    let mut out = format!("# {}\n\n**{kind}** \u{b7} {}\n", ui::escape_markdown(entry.title), ui::escape_markdown(entry.about));
    let shown: Vec<&str> = match compare {
        true => DIALECTS.iter().map(|(id, _)| *id).filter(|id| has(entry, id)).collect(),
        false => vec![dialect],
    };
    for (heading, blocks) in [("Syntax", &entry.syntax), ("Example", &entry.examples)] {
        // Dialects that write it the same way share one block.
        let mut groups: Vec<(Vec<&str>, &str)> = vec![];
        for dialect in &shown {
            let code = code(blocks, dialect);
            match groups.iter_mut().find(|(_, known)| *known == code) {
                Some((names, _)) => names.push(label(dialect)),
                None => groups.push((vec![label(dialect)], code)),
            }
        }
        out.push_str(&format!("\n## {heading}\n"));
        for (names, code) in groups.iter().filter(|(_, code)| !code.is_empty()) {
            out.push_str(&format!("\n{}\n\n{}\n", names.join(", "), html::fenced("sql", code)));
        }
    }
    let notes: Vec<String> = entry
        .notes
        .iter()
        .filter(|(own, _)| own.is_empty() || shown.contains(own))
        .map(|(own, note)| match own.is_empty() {
            true => format!("- {}", ui::escape_markdown(note)),
            false => format!("- {}: {}", label(own), ui::escape_markdown(note)),
        })
        .collect();
    if !notes.is_empty() {
        out.push_str(&format!("\n## Notes\n\n{}\n", notes.join("\n")));
    }
    let related: Vec<String> = entry.related.iter().map(|title| ui::escape_markdown(title)).collect();
    out.push_str(&format!("\nSee also: {}", related.join(", ")));
    out
}

// --- Screens ---------------------------------------------------------------------------------

fn show_list(state: &mut Value) -> Value {
    let dialect = known(ui::text(state, "dialect")).unwrap_or("postgres");
    let filter = KINDS.iter().find(|(id, ..)| *id == ui::text(state, "kind"));
    let mut view = ui::View::default();
    let mut shared = vec![];
    if filter.is_some() {
        shared.push(view.action("Show All Types", "kind", ""));
    }
    for (id, _, plural) in KINDS.iter().filter(|(id, ..)| filter.is_none_or(|(chosen, ..)| chosen != id)) {
        shared.push(view.action(&format!("Show Only {plural}"), "kind", *id));
    }
    let rows: Vec<Value> = KINDS
        .iter()
        .filter(|(id, ..)| filter.is_none_or(|(chosen, ..)| chosen == id))
        .flat_map(|(id, _, plural)| {
            let fits = entries().iter().enumerate().filter(move |(_, e)| e.kind == *id && has(e, dialect));
            fits.map(move |(n, e)| json!({"title": e.title, "section": plural, "keywords": e.tags, "text": e.about, "id": n}))
        })
        .collect();
    let title = filter.map_or("SQL Lookup".to_owned(), |(.., plural)| format!("SQL Lookup: {plural}"));
    let listing = Listing {
        title: &title,
        placeholder: "Search SQL syntax, functions and patterns",
        nothing: "No entries",
        detail: true,
        offline: true,
        dropdown: Some(view.dropdown("Database", dialect, "dialect", DIALECTS.into_iter())),
        shared,
        ..Listing::default()
    };
    docs::show_list(view, state, listing, &rows, |view, row| {
        let Some(entry) = row["id"].as_u64().and_then(|n| entries().get(n as usize)) else { return Value::Null };
        let mut actions = vec![
            view.action("Show Full Description", "entry", json!({"title": entry.title, "dialect": dialect})),
            view.action(&format!("Copy {} Syntax", label(dialect)), "copy", code(&entry.syntax, dialect)),
        ];
        for (id, name) in DIALECTS.iter().filter(|(id, _)| *id != dialect && has(entry, id)) {
            actions.push(view.action(&format!("View as {name}"), "entry", json!({"title": entry.title, "dialect": id})));
        }
        let mut item = ui::list_item(entry.title, entry.title, "", None, actions);
        let detail = json!({"markdown": text(entry, dialect, false)});
        item["children"] = json!([ui::node("List.Item.Detail", detail, vec![])]);
        item
    })
}

fn show_entry(state: &mut Value) -> CoreResult {
    let screen = state["screen"].clone();
    let entry = entries().iter().find(|e| e.title == ui::text(&screen, "title")).ok_or("This entry does not exist")?;
    let dialect = known(ui::text(&screen, "dialect")).filter(|id| has(entry, id)).ok_or("This database does not have that")?;
    let compare = screen["compare"] == true;
    let go = |dialect: &str, compare: bool| json!({"title": entry.title, "dialect": dialect, "compare": compare});
    let mut view = ui::View::default();
    let mut actions = vec![
        view.action(&format!("Copy {} Syntax", label(dialect)), "copy", code(&entry.syntax, dialect)),
        view.action(&format!("Copy {} Example", label(dialect)), "copy", code(&entry.examples, dialect)),
    ];
    let others: Vec<_> = DIALECTS.iter().filter(|(id, _)| *id != dialect && has(entry, id)).collect();
    if compare {
        actions.push(view.action(&format!("Show Only {}", label(dialect)), "entry", go(dialect, false)));
    } else if !others.is_empty() {
        actions.push(view.action("Compare All Databases", "entry", go(dialect, true)));
    }
    for (id, name) in others {
        actions.push(view.action(&format!("View as {name}"), "entry", go(id, false)));
    }
    for title in &entry.related {
        let target = entries().iter().find(|e| e.title == *title);
        // A related entry may only exist in another database.
        if let Some(id) = target.and_then(|e| if has(e, dialect) { Some(dialect) } else { e.only.first().copied() }) {
            actions.push(view.action(&format!("Show {title}"), "entry", json!({"title": title, "dialect": id})));
        }
    }
    let markdown = text(entry, dialect, compare);
    Ok(docs::show_page(view, state, entry.title, &markdown, actions, vec![]))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(_) if op == "extension:run-command" => {
            let last = docs::remembered(ctx, "dialect").await;
            let chosen = known(&last).or(known(ui::text(&payload["preferences"], "preferredDialect")));
            state["dialect"] = chosen.unwrap_or("postgres").into();
        }
        Step::Show(_) => {}
        Step::Verb(verb, data) => match verb.as_str() {
            "dialect" => {
                let Some(dialect) = known(docs::chosen(payload)) else { return Ok(sdk::unchanged()) };
                state["dialect"] = dialect.into();
                docs::remember(ctx, "dialect", dialect).await?;
            }
            "kind" => state["kind"] = data,
            "entry" => {
                let screen = json!({"page": true, "title": data["title"], "dialect": data["dialect"], "compare": data["compare"]});
                if state["screen"].is_object() {
                    state["screen"] = screen;
                } else {
                    docs::push(state, screen);
                }
            }
            _ => return Ok(sdk::unchanged()),
        },
    }
    if state["screen"].is_object() { show_entry(state) } else { Ok(show_list(state)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_is_complete_in_every_dialect_it_names() {
        assert!(entries().len() >= 55, "{}", entries().len());
        for entry in entries() {
            let title = entry.title;
            assert!(KINDS.iter().any(|(id, ..)| *id == entry.kind), "{title}");
            assert!(!entry.tags.is_empty() && entry.about.ends_with('.') && !entry.notes.is_empty(), "{title}");
            let named = entry.syntax.iter().chain(&entry.examples).flat_map(|b| &b.dialects).chain(&entry.only);
            for dialect in named {
                assert!(known(dialect).is_some() && has(entry, dialect), "{title}: {dialect}");
            }
            for (dialect, _) in DIALECTS.iter().filter(|(id, _)| has(entry, id)) {
                assert!(!code(&entry.syntax, dialect).is_empty(), "{title}: no {dialect} syntax");
                assert!(!code(&entry.examples, dialect).is_empty(), "{title}: no {dialect} example");
            }
            for (dialect, note) in &entry.notes {
                assert!(note.ends_with(['.', ')']) && (dialect.is_empty() || has(entry, dialect)), "{title}: {note}");
            }
            assert!(!entry.related.is_empty(), "{title}");
            for related in &entry.related {
                assert!(*related != title && entries().iter().any(|e| e.title == *related), "{title}: {related}");
            }
            assert_eq!(entries().iter().filter(|e| e.title == title).count(), 1, "{title}");
        }
    }

    #[test]
    fn dialects_share_a_block_when_they_agree() {
        let upsert = entries().iter().find(|e| e.title == "Upsert").unwrap();
        let all = text(upsert, "mysql", true);
        assert_eq!(all.matches("PostgreSQL, SQLite\n").count(), 2, "{all}");
        let one = text(upsert, "mysql", false);
        assert!(one.contains("ON DUPLICATE KEY") && !one.contains("MERGE") && !one.contains("HOLDLOCK"), "{one}");
    }
}
