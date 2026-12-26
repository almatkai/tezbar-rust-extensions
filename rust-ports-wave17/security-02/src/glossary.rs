//! Glossary: the user's own terms and definitions, kept in one store file on this computer.
//!
//! Nothing is replaced without being asked for: an existing term is changed only after a question
//! or from the page that lists what an import would change.
mod csv;

use crate::kit::{self, array, danger, describe, detail, field, form, list, refresh, shortcut, text, After, App, Call, Fault, Page, Row, View};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "glossary";
const SHOWN: usize = 100;
const SORTS: [(&str, &str); 4] = [("a-z", "A → Z"), ("z-a", "Z → A"), ("latest", "Latest Inserted"), ("oldest", "Oldest Inserted")];
const LONGEST: usize = 100_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: String,
    term: String,
    definition: String,
    created_at: String,
    updated_at: String,
}

impl Entry {
    fn new(term: &str, definition: &str) -> Result<Self, String> {
        let [a, b, c, d] = kit::random::<4>()?;
        let time = stamp();
        let id = format!("{}-{a:02x}{b:02x}{c:02x}{d:02x}", kit::now());
        Ok(Self { id, term: term.into(), definition: definition.into(), created_at: time.clone(), updated_at: time })
    }

    fn redefine(&mut self, definition: &str) {
        self.definition = definition.into();
        self.updated_at = stamp();
    }
}

fn stamp() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Terms are the same regardless of capital letters.
fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

fn entries(store: &Value) -> Result<Vec<Entry>, String> {
    match &store["terms"] {
        Value::Null => Ok(vec![]),
        terms => serde_json::from_value(terms.clone()).map_err(|_| "The file with your terms is damaged. It was not changed.".into()),
    }
}

async fn all(ctx: &ExtensionContext) -> Result<Vec<Entry>, String> {
    entries(&sdk::read_store(ctx, STORE).await?)
}

/// Changes the terms in one step, so that nothing is written when `work` fails.
async fn edit<T: Send + 'static>(ctx: &ExtensionContext, work: impl FnOnce(&mut Vec<Entry>) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    kit::change(ctx, STORE, move |store| {
        let mut terms = entries(store)?;
        let done = work(&mut terms)?;
        store["terms"] = json!(terms);
        Ok(done)
    })
    .await
}

fn sort(terms: &mut [Entry], order: &str) {
    match order {
        "z-a" => terms.sort_by_cached_key(|t| std::cmp::Reverse(t.term.to_lowercase())),
        // The time is written the same way everywhere, so the text sorts like the time.
        "latest" => terms.sort_by(|a, b| b.created_at.cmp(&a.created_at)),
        "oldest" => terms.sort_by(|a, b| a.created_at.cmp(&b.created_at)),
        _ => terms.sort_by_cached_key(|t| t.term.to_lowercase()),
    }
}

/// The beginning of a definition without its Markdown signs.
fn preview(definition: &str) -> String {
    let mut out = String::new();
    let mut rest: String = definition.chars().take(100).collect();
    // `[text](address)` becomes `text`.
    while let Some((before, link)) = rest.split_once('[') {
        let found = link.split_once("](").and_then(|(label, tail)| Some((label, tail.split_once(')')?.1)));
        out.push_str(before);
        match found {
            Some((label, tail)) => {
                out.push_str(label);
                rest = tail.to_owned();
            }
            None => {
                out.push('[');
                rest = link.to_owned();
            }
        }
    }
    out.push_str(&rest);
    out.retain(|c| !"#*_~`".contains(c));
    if definition.chars().count() > 100 {
        out.push('…');
    }
    out
}

/// What the primary action copies or pastes.
fn content(entry: &Entry, target: &str, format: &str) -> String {
    match target {
        "term" => entry.term.clone(),
        "both" => {
            let format = if format.trim().is_empty() { "{term}: {definition}" } else { format };
            // In one pass, because a term can contain `{definition}` itself.
            let (mut out, mut rest) = (String::new(), format);
            while let Some(at) = rest.find('{') {
                let (before, tail) = rest.split_at(at);
                out.push_str(before);
                rest = if let Some(tail) = tail.strip_prefix("{term}") {
                    out.push_str(&entry.term);
                    tail
                } else if let Some(tail) = tail.strip_prefix("{definition}") {
                    out.push_str(&entry.definition);
                    tail
                } else {
                    out.push('{');
                    tail.get(1..).unwrap_or_default()
                };
            }
            out + rest
        }
        _ => entry.definition.clone(),
    }
}

fn markdown(term: &str, definition: &str) -> String {
    // The definition is the user's own Markdown. Two spaces keep its line breaks.
    format!("# {}\n\n{}", ui::escape_markdown(term), definition.replace('\n', "  \n"))
}

fn what(target: &str) -> &'static str {
    match target {
        "term" => "Term",
        "both" => "Term and Definition",
        _ => "Definition",
    }
}

fn insert_form(view: &mut View, term: &str) -> String {
    let id = view.action("Insert Term", "push", json!({"at": "insert", "nested": true, "term": term}));
    shortcut(view, "i");
    id
}

fn search(call: Call, screen: &Value, view: &mut View) -> Page {
    let preferences = call.preferences();
    let (primary, target) = (text(preferences, "primaryAction"), text(preferences, "primaryActionTarget"));
    let query = text(screen, "query");
    let mut rows = vec![];
    for entry in array(&screen["terms"]) {
        let (id, term, definition) = (text(entry, "id"), text(entry, "term"), text(entry, "definition"));
        let mut choices = vec![("copy", "definition"), ("copy", "term"), ("paste", "definition"), ("paste", "term")];
        let first = (if primary == "paste" { "paste" } else { "copy" }, if ["term", "both"].contains(&target) { target } else { "definition" });
        choices.retain(|choice| *choice != first);
        choices.insert(0, first);
        let mut actions: Vec<String> = choices
            .into_iter()
            .map(|(how, target)| {
                let title = format!("{} {}", if how == "paste" { "Paste" } else { "Copy" }, what(target));
                view.action(&title, "take", json!({"id": id, "how": how, "target": target}))
            })
            .collect();
        actions.push(view.action("Edit Term", "push", json!({"at": "edit", "nested": true, "id": id})));
        shortcut(view, "e");
        actions.push(insert_form(view, query));
        actions.push(danger(view, "Delete Term", "delete", json!(id)));
        actions.push(danger(view, "Delete All Terms", "delete-all", Value::Null));
        let mut row = Row { id, title: term, subtitle: &preview(definition), actions, ..Row::default() }.build();
        kit::aside(&mut row, &markdown(term, definition), vec![]);
        rows.push(row);
    }
    let total = screen["total"].as_u64().unwrap_or_default();
    let mut props = kit::searching(query, "Search terms and definitions");
    if rows.is_empty() {
        let actions = [insert_form(view, query)];
        let hint = if query.is_empty() { "Insert the first term, or run Import Terms." } else { "Press Enter to insert it as a new term." };
        rows.push(ui::empty("List.EmptyView", "No Terms Found", hint, &actions));
    } else {
        let heading = if total > SHOWN as u64 { format!("The first {SHOWN} of {total} terms. Type to find others.") } else { String::new() };
        rows = vec![ui::section(&heading, rows)];
        props["isShowingDetail"] = json!(true);
    }
    props["searchBarAccessory"] = view.dropdown("Sort Order", text(screen, "sort"), "sort", SORTS.iter().copied());
    Page::new("Glossary", list(rows, props))
}

fn write_form(screen: &Value, view: &mut View) -> Page {
    let edit = text(screen, "at") == "edit";
    let title = if edit { "Edit Term" } else { "Insert Term" };
    let submit = view.submit(if edit { "Save Term" } else { "Insert Term" }, if edit { "save" } else { "insert" }, Value::Null);
    let fields = vec![
        field("TextField", "term", "Term", screen, json!(text(screen, "term")), json!({"placeholder": "Enter the term"})),
        field("TextArea", "definition", "Definition", screen, json!(text(screen, "definition")), json!({"placeholder": "Enter the definition"})),
        describe("", if edit { "The definition can use Markdown." } else { "The definition can use Markdown. If the term exists already, you are asked before anything is replaced." }),
    ];
    Page::new(title, form(fields, vec![submit]))
}

/// What an import would do, worked out against the terms of now.
#[derive(Debug, Default, PartialEq)]
struct Plan {
    /// Term and definition.
    added: Vec<(String, String)>,
    /// Term, new definition and the present one.
    changed: Vec<(String, String, String)>,
    same: usize,
    skipped: Vec<String>,
}

fn plan(lines: Vec<csv::Line>, present: &[Entry]) -> Plan {
    let mut plan = Plan::default();
    let known: HashMap<String, &Entry> = present.iter().rev().map(|entry| (entry.term.trim().to_lowercase(), entry)).collect();
    let mut seen: HashMap<String, (usize, String)> = HashMap::new();
    for line in lines {
        let at = line.number;
        if line.term.is_empty() || line.definition.trim().is_empty() {
            plan.skipped.push(format!("Line {at}: the {} is missing", if line.term.is_empty() { "term" } else { "definition" }));
            continue;
        }
        if line.definition.len() > LONGEST || line.term.len() > 1_000 {
            plan.skipped.push(format!("Line {at}: the text is too long"));
            continue;
        }
        let key = line.term.to_lowercase();
        if let Some((first, definition)) = seen.get(&key) {
            if *definition != line.definition {
                plan.skipped.push(format!("Line {at}: “{}” is already in line {first} with another definition", line.term));
            }
            continue;
        }
        seen.insert(key.clone(), (at, line.definition.clone()));
        match known.get(&key) {
            Some(entry) if entry.definition == line.definition => plan.same += 1,
            Some(entry) => plan.changed.push((entry.term.clone(), line.definition, entry.definition.clone())),
            None => plan.added.push((line.term, line.definition)),
        }
    }
    plan
}

fn plural(number: usize) -> String {
    kit::count(number, "term")
}

fn plan_page(screen: &Value, view: &mut View) -> Page {
    let (added, changed, skipped) = (array(&screen["added"]), array(&screen["changed"]), array(&screen["skipped"]));
    let same = screen["same"].as_u64().unwrap_or_default();
    let mut actions = vec![];
    if !added.is_empty() && !changed.is_empty() {
        actions.push(view.action(&format!("Add {} and Change {}", added.len(), changed.len()), "import", json!(true)));
        actions.push(view.action(&format!("Only Add {}", plural(added.len())), "import", json!(false)));
    } else if !added.is_empty() {
        actions.push(view.action(&format!("Add {}", plural(added.len())), "import", json!(false)));
    } else if !changed.is_empty() {
        actions.push(view.action(&format!("Change {}", plural(changed.len())), "import", json!(true)));
    }
    let short = |value: &Value| ui::escape_markdown(&ui::clean_line(&preview(value.as_str().unwrap_or_default()), 400));
    let mut page = format!("# {}\n\n", if actions.is_empty() { "Nothing to Import" } else { "Check the Import" });
    page.push_str(&format!("Nothing has been saved yet. New: {}. Changed: {}. Already the same: {same}. Skipped: {}.\n\n", added.len(), changed.len(), skipped.len()));
    let mut part = |title: &str, lines: Vec<String>| {
        if !lines.is_empty() {
            let more = lines.len().saturating_sub(SHOWN);
            page.push_str(&format!("## {title}\n\n"));
            lines.iter().take(SHOWN).for_each(|line| page.push_str(&format!("- {line}\n")));
            if more > 0 {
                page.push_str(&format!("- and {more} more\n"));
            }
            page.push('\n');
        }
    };
    part("Changed", changed.iter().map(|row| format!("**{}**: “{}” becomes “{}”", short(&row[0]), short(&row[2]), short(&row[1]))).collect());
    part("New", added.iter().map(|row| format!("**{}**: {}", short(&row[0]), short(&row[1]))).collect());
    part("Skipped", skipped.iter().map(short).collect());
    Page::new("Import Terms", detail(&page, vec![], actions))
}

struct Glossary<'a>(&'a str);

impl Glossary<'_> {
    async fn insert(&self, call: Call<'_>, screen: &mut Value) -> Result<After, Fault> {
        let (term, definition) = checked(call, screen)?;
        let present = all(call.ctx).await?.into_iter().find(|entry| same(&entry.term, &term));
        let mut replaced = String::new();
        if let Some(present) = &present {
            if present.definition != definition {
                let question = format!("“{}” has this definition now:\n\n{}\n\nIt cannot be brought back afterwards.", present.term, ui::bounded(&present.definition, 800));
                if !kit::confirm(call.ctx, "Replace the definition?", &question, "Replace").await? {
                    screen["values"] = json!({"term": term, "definition": definition});
                    screen["errors"] = Value::Null;
                    return Ok(After::Redraw);
                }
            }
            replaced.clone_from(&present.definition);
        }
        let (name, text) = (term.clone(), definition.clone());
        edit(call.ctx, move |terms| {
            match terms.iter_mut().find(|entry| same(&entry.term, &name)) {
                // Only what the user has just seen is replaced.
                Some(entry) if entry.definition == replaced => {
                    if entry.definition != text {
                        entry.redefine(&text);
                    }
                }
                Some(_) => return Err("This term was changed in the meantime. Look at it again.".into()),
                None => terms.push(Entry::new(&name, &text)?),
            }
            Ok(())
        })
        .await?;
        let said = format!("{} “{}”", if present.is_some() { "Updated" } else { "Added" }, ui::clean_line(&term, 100));
        if screen["nested"] == true {
            return Ok(After::Done(said));
        }
        *screen = json!({"at": "inserted", "term": term, "definition": definition});
        Ok(After::Said(said))
    }

    async fn save(&self, call: Call<'_>, screen: &mut Value) -> Result<After, Fault> {
        let id = text(screen, "id").to_owned();
        let (term, definition) = checked(call, screen)?;
        let (name, before) = (term.clone(), text(screen, "definition").to_owned());
        let taken = edit(call.ctx, move |terms| {
            if terms.iter().any(|entry| entry.id != id && same(&entry.term, &name)) {
                return Ok(true);
            }
            let entry = terms.iter_mut().find(|entry| entry.id == id).ok_or("This term is no longer there")?;
            if entry.definition != before && entry.definition != definition {
                return Err("This term was changed in the meantime. Go back and open it again.".into());
            }
            entry.term = name;
            entry.redefine(&definition);
            Ok(false)
        })
        .await?;
        if taken {
            return Err(kit::invalid(call, screen, &["term", "definition"], &[("term", format!("“{}” exists already", ui::clean_line(&term, 100)))]));
        }
        Ok(After::Done("Term saved".into()))
    }
}

/// The term and the definition of a form, without the ends of lines that Windows adds.
fn checked(call: Call, screen: &mut Value) -> Result<(String, String), Fault> {
    let (term, definition) = (call.field("term").trim().to_owned(), call.field("definition").replace("\r\n", "\n").trim_end().to_owned());
    let mut errors = vec![];
    if term.is_empty() {
        errors.push(("term", "Enter a term".to_owned()));
    } else if term.len() > 1_000 || term.contains('\n') {
        errors.push(("term", "Use one line of at most 1,000 bytes".to_owned()));
    }
    if definition.trim().is_empty() {
        errors.push(("definition", "Enter a definition".to_owned()));
    } else if definition.len() > LONGEST {
        errors.push(("definition", "This definition is too long".to_owned()));
    }
    if errors.is_empty() { Ok((term, definition)) } else { Err(kit::invalid(call, screen, &["term", "definition"], &errors)) }
}

impl App for Glossary<'_> {
    fn home(&self, call: Call) -> Value {
        match self.0 {
            "insert-term" => json!({"at": "insert"}),
            "import-terms" => json!({"at": "import"}),
            "export-terms" => json!({"at": "export"}),
            _ => json!({"at": "search", "server": true, "query": ui::clean_line(text(&call.payload["argumentValues"], "term"), 1000)}),
        }
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "at") {
            "search" => {
                let store = sdk::read_store(call.ctx, STORE).await?;
                let order = SORTS.iter().map(|(id, _)| *id).find(|id| store["sort"] == *id).unwrap_or("a-z");
                let query = text(screen, "query").to_lowercase();
                let mut terms = entries(&store)?;
                terms.retain(|t| t.term.to_lowercase().contains(&query) || t.definition.to_lowercase().contains(&query));
                sort(&mut terms, order);
                screen["total"] = json!(terms.len());
                terms.truncate(SHOWN);
                screen["terms"] = json!(terms);
                screen["sort"] = json!(order);
            }
            "edit" => {
                let entry = all(call.ctx).await?.into_iter().find(|entry| entry.id == text(screen, "id")).ok_or("This term is no longer there")?;
                screen["term"] = json!(entry.term);
                screen["definition"] = json!(entry.definition);
            }
            "export" => screen["count"] = json!(all(call.ctx).await?.len()),
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, call: Call, screen: &Value, view: &mut View) -> Page {
        match text(screen, "at") {
            "insert" | "edit" => write_form(screen, view),
            "inserted" => {
                let actions = vec![view.action("Insert Another Term", "again", Value::Null), view.action("Copy Definition", "copy", text(screen, "definition"))];
                Page::new("Insert Term", detail(&markdown(text(screen, "term"), text(screen, "definition")), vec![], actions))
            }
            "import" => {
                let submit = view.submit("Check Import", "check", Value::Null);
                let hint = "One term and one definition per line, separated by a comma. Put a text with a comma, a quotation mark or a line break in quotation marks; without them, \\n stands for a line break. You see what changes before anything is saved.";
                let example = json!({"placeholder": "term 1,definition 1\nterm 2,\"definition 2, with a comma\""});
                Page::new("Import Terms", form(vec![describe("CSV", hint), field("TextArea", "csvContent", "CSV Content", screen, json!(""), example)], vec![submit]))
            }
            "plan" => plan_page(screen, view),
            "imported" => Page::new("Import Terms", detail(text(screen, "report"), vec![], vec![view.action("Import More", "more", Value::Null)])),
            "export" => {
                let count = usize::try_from(screen["count"].as_u64().unwrap_or_default()).unwrap_or_default();
                let (hint, actions) = if count == 0 {
                    ("There are no terms yet.".to_owned(), vec![refresh(view)])
                } else {
                    (format!("Copies {} as CSV to the clipboard: one term and one definition per line, separated by a comma.", plural(count)), vec![view.submit("Export Terms", "export", Value::Null)])
                };
                Page::new("Export Terms", form(vec![describe("CSV", &hint)], actions))
            }
            _ => search(call, screen, view),
        }
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        let ctx = call.ctx;
        match verb {
            "sort" => {
                let order = call.field("value").to_owned();
                kit::change(ctx, STORE, move |store| {
                    if SORTS.iter().any(|(id, _)| *id == order) {
                        store["sort"] = json!(order);
                    }
                    Ok(())
                })
                .await?;
                Ok(After::Reload)
            }
            "take" => {
                let entry = all(ctx).await?.into_iter().find(|entry| entry.id == text(&data, "id")).ok_or("This term is no longer there")?;
                let target = text(&data, "target");
                let content = content(&entry, target, text(call.preferences(), "pasteFormat"));
                if text(&data, "how") == "paste" {
                    kit::paste(ctx, &content).await?;
                    return Ok(After::Said(format!("{} pasted", what(target))));
                }
                kit::copy(ctx, &content).await?;
                Ok(After::Said(format!("{} copied", what(target))))
            }
            "insert" => self.insert(call, screen).await,
            "save" => self.save(call, screen).await,
            "again" => {
                *screen = json!({"at": "insert"});
                Ok(After::Redraw)
            }
            "more" => {
                *screen = json!({"at": "import"});
                Ok(After::Redraw)
            }
            "delete" => {
                let id = data.as_str().unwrap_or_default().to_owned();
                let entry = all(ctx).await?.into_iter().find(|entry| entry.id == id).ok_or("This term is no longer there")?;
                if !kit::confirm(ctx, "Delete this term?", &format!("“{}” and its definition are deleted for good.", entry.term), "Delete").await? {
                    return Ok(After::Stay);
                }
                edit(ctx, move |terms| {
                    terms.retain(|entry| entry.id != id);
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Term deleted".into()))
            }
            "delete-all" => {
                let shown = all(ctx).await?;
                let question = format!("All {} of your glossary are deleted for good, not only the ones in the list. Export Terms makes a copy first.", plural(shown.len()));
                if !kit::confirm(ctx, "Delete all terms?", &question, "Delete All").await? {
                    return Ok(After::Stay);
                }
                // Terms added while the question was open stay.
                edit(ctx, move |terms| {
                    terms.retain(|entry| !shown.contains(entry));
                    Ok(())
                })
                .await?;
                Ok(After::Changed("All terms deleted".into()))
            }
            "check" => {
                let lines = csv::read(call.field("csvContent"));
                let lines = match lines {
                    Ok(lines) if !lines.is_empty() => lines,
                    Ok(_) => return Err(kit::invalid(call, screen, &["csvContent"], &[("csvContent", "Paste at least one line with a term and a definition".into())])),
                    Err(reason) => return Err(kit::invalid(call, screen, &["csvContent"], &[("csvContent", reason)])),
                };
                let plan = plan(lines, &all(ctx).await?);
                // Back leads to the text as it was typed.
                screen["values"] = json!({"csvContent": call.field("csvContent")});
                screen["errors"] = Value::Null;
                Ok(After::Push(json!({"at": "plan", "added": plan.added, "changed": plan.changed, "same": plan.same, "skipped": plan.skipped})))
            }
            "import" => {
                let rows = |name: &str| -> Vec<Vec<String>> { serde_json::from_value(screen[name].clone()).unwrap_or_default() };
                let (added, changed) = (rows("added"), if data == true { rows("changed") } else { vec![] });
                let left = if data == true { 0 } else { array(&screen["changed"]).len() };
                let (new, updated, late) = edit(ctx, move |terms| apply(terms, &added, &changed)).await?;
                let skipped = array(&screen["skipped"]);
                let mut report = format!("# Import Finished\n\n- Added: {new}\n- Changed: {updated}\n");
                for (number, why) in [(left, "Left as they were, because you chose to only add"), (late, "Left as they were, because they changed in the meantime"), (skipped.len(), "Skipped lines")] {
                    if number > 0 {
                        report.push_str(&format!("- {why}: {number}\n"));
                    }
                }
                *screen = json!({"at": "imported", "report": report});
                Ok(After::Said(format!("{} added, {updated} changed", plural(new))))
            }
            "export" => {
                let terms = all(ctx).await?;
                kit::copy(ctx, &csv::write(terms.iter().map(|t| (t.term.as_str(), t.definition.as_str())))).await?;
                Ok(After::Said(format!("Copied {}", plural(terms.len()))))
            }
            _ => Ok(After::Stay),
        }
    }
}

/// Saves a checked import. Answers how many terms were added, changed and left alone.
fn apply(terms: &mut Vec<Entry>, added: &[Vec<String>], changed: &[Vec<String>]) -> Result<(usize, usize, usize), String> {
    let (mut new, mut updated, mut late) = (0, 0, 0);
    let known: HashMap<String, usize> = terms.iter().enumerate().rev().map(|(at, entry)| (entry.term.trim().to_lowercase(), at)).collect();
    for row in changed {
        let [term, definition, before] = row.as_slice() else { continue };
        match known.get(&term.trim().to_lowercase()).and_then(|at| terms.get_mut(*at)) {
            Some(entry) if entry.definition == *before => {
                entry.redefine(definition);
                updated += 1;
            }
            _ => late += 1,
        }
    }
    for row in added {
        let [term, definition] = row.as_slice() else { continue };
        if known.contains_key(&term.trim().to_lowercase()) {
            late += 1;
        } else {
            terms.push(Entry::new(term, definition)?);
            new += 1;
        }
    }
    Ok((new, updated, late))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Glossary(command), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(term: &str, definition: &str) -> Entry {
        Entry::new(term, definition).unwrap()
    }

    #[test]
    fn an_import_says_what_it_does() {
        let present = [entry("Мост", "через реку"), entry("API", "Interface")];
        let lines = csv::read("МОСТ,другой\napi,Interface\nnew,\"1\n2\"\nNEW,3\nnew,\"1\n2\"\nalone\n").unwrap();
        let plan = plan(lines, &present);
        assert_eq!(plan.added, [("new".to_owned(), "1\n2".to_owned())]);
        assert_eq!(plan.changed, [("Мост".to_owned(), "другой".to_owned(), "через реку".to_owned())]);
        assert_eq!((plan.same, plan.skipped.len()), (1, 2));
        assert!(plan.skipped[0].contains("Line 5") && plan.skipped[1].contains("definition is missing"), "{:?}", plan.skipped);
    }

    #[test]
    fn applying_never_overwrites_what_was_not_shown() {
        let mut terms = vec![entry("a", "seen"), entry("b", "newer")];
        let rows = |rows: &[&[&str]]| rows.iter().map(|r| r.iter().map(|s| (*s).to_owned()).collect()).collect::<Vec<Vec<String>>>();
        let done = apply(&mut terms, &rows(&[&["B", "x"], &["c", "y"]]), &rows(&[&["A", "1", "seen"], &["b", "2", "older"], &["gone", "3", "z"]]));
        assert_eq!(done, Ok((1, 1, 3)));
        let all: Vec<_> = terms.iter().map(|t| (t.term.as_str(), t.definition.as_str())).collect();
        assert_eq!(all, [("a", "1"), ("b", "newer"), ("c", "y")]);
        assert_ne!(terms[0].id, terms[2].id);
    }

    #[test]
    fn the_format_applies_to_both_only() {
        let entry = entry("{definition}", "D");
        assert_eq!(content(&entry, "definition", "{term}!"), "D");
        assert_eq!(content(&entry, "term", "{term}!"), "{definition}");
        assert_eq!(content(&entry, "both", " "), "{definition}: D");
        assert_eq!(content(&entry, "both", "{x} {term} = {definition}{"), "{x} {definition} = D{");
    }

    #[test]
    fn previews_are_plain() {
        assert_eq!(preview("# A **b** [link](https://x.y) [open"), " A b link [open");
        assert_eq!(preview(&"я".repeat(150)).chars().count(), 101);
    }

    #[test]
    fn sorting() {
        let mut terms = vec![entry("б", ""), entry("А", ""), entry("в", "")];
        terms[0].created_at = "2020".into();
        let mut names = |order: &str| {
            sort(&mut terms, order);
            terms.iter().map(|t| t.term.clone()).collect::<String>()
        };
        assert_eq!((names("a-z"), names("z-a")), ("Абв".into(), "вбА".into()));
        assert!(names("oldest").starts_with('б') && names("latest").ends_with('б'));
    }

    #[test]
    fn a_damaged_file_is_not_taken_for_an_empty_one() {
        assert_eq!(entries(&json!({})), Ok(vec![]));
        assert!(entries(&json!({"terms": [{"id": 1}]})).is_err() && entries(&json!({"terms": "x"})).is_err());
    }
}
