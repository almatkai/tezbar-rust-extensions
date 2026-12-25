//! Paper: Markdown notes in coloured categories, kept in the extension's own store.
use crate::kit::{self, text, After, App, Fault, View};
use chrono::{Local, NaiveDate};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "papers";
const ALL: &str = "all";
/// Where deleted papers go. No category can have this name.
const DELETED: &str = "deleted";
const COLOURS: [(&str, &str); 9] = [
    ("Blue", "#3b82f6"),
    ("Green", "green"),
    ("Magenta", "#d946ef"),
    ("Orange", "#f97316"),
    ("Purple", "#8b5cf6"),
    ("Red", "red"),
    ("Yellow", "yellow"),
    ("PrimaryText", "primarytext"),
    ("SecondaryText", "secondarytext"),
];
/// A note is text somebody writes by hand; the store stays quick to read.
const LONGEST: usize = 200_000;

struct Paper {
    command: String,
}

fn starters() -> Value {
    json!([{"id": "personal", "name": "Personal", "color": "Blue"}, {"id": "ideas", "name": "Ideas", "color": "Yellow"}, {"id": "work", "name": "Work", "color": "Magenta"}])
}

/// The saved data in its usual shape, whatever the file contains.
fn shape(saved: &Value) -> (Vec<Value>, Vec<Value>) {
    let categories = if saved["categories"].is_array() { saved["categories"].clone() } else { starters() };
    let whole = |list: &Value| kit::array(list).iter().filter(|v| v["id"].is_string() && v["name"].is_string()).cloned().collect();
    (whole(&categories), whole(&saved["papers"]))
}

async fn edit<T: Send + 'static>(ctx: &ExtensionContext, work: impl FnOnce(&mut Vec<Value>, &mut Vec<Value>) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    kit::change(ctx, STORE, move |saved| {
        let (mut categories, mut papers) = shape(saved);
        let answer = work(&mut categories, &mut papers)?;
        *saved = json!({"categories": categories, "papers": papers});
        Ok(answer)
    })
    .await
}

fn colour(name: &str) -> &'static str {
    COLOURS.iter().find(|(known, _)| *known == name).map_or("secondarytext", |(_, value)| *value)
}

fn category_id(name: &str) -> String {
    name.to_lowercase()
}

/// Why `name` cannot be the name of a category. `own` is the category that is being renamed.
fn name_problem(name: &str, categories: &[Value], own: &str) -> Option<String> {
    if name.is_empty() {
        return Some("A category needs a name".into());
    }
    if name.chars().count() > 40 {
        return Some("The name can have at most 40 characters".into());
    }
    if name.contains(|c: char| c.is_whitespace() || matches!(c, '-' | '_')) {
        return Some("The name cannot contain spaces, \"-\" or \"_\"".into());
    }
    let id = category_id(name);
    let taken = id == ALL || id == DELETED || categories.iter().any(|c| c["id"] == id.as_str() && id != own);
    taken.then(|| "This category exists already".into())
}

/// A day as the app sends it, which may carry a time.
fn day(raw: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(raw.trim().get(..10)?, "%Y-%m-%d").ok()
}

fn shown_day(raw: &str) -> String {
    day(raw).map(|day| day.format("%b %-d, %Y").to_string()).unwrap_or_default()
}

fn page(paper: &Value) -> &str {
    let content = text(paper, "content");
    if content.trim().is_empty() { "*This paper is empty.*" } else { content }
}

impl Paper {
    fn list(&self, screen: &Value, view: &mut View) -> Value {
        let (query, chosen) = (text(screen, "query"), text(screen, "category"));
        let mut groups: Vec<Value> = kit::array(&screen["categories"]).to_vec();
        groups.push(json!({"id": DELETED, "name": "Deleted", "color": "SecondaryText"}));
        let mut children = vec![];
        for group in &groups {
            let id = text(group, "id");
            // Deleted papers are only shown when they are asked for.
            if chosen != id && (chosen != ALL || id == DELETED) {
                continue;
            }
            let papers = kit::array(&screen["papers"]).iter().filter(|p| p["category"] == id);
            let papers = papers.filter(|p| kit::matches(query, &[text(p, "name"), text(p, "description"), text(p, "content")]));
            let rows: Vec<Value> = papers.map(|paper| self.row(paper, group, view)).collect();
            if !rows.is_empty() {
                let title = json!({"title": group["name"], "subtitle": rows.len().to_string()});
                children.push(ui::node("List.Section", title, rows));
            }
        }
        if children.is_empty() {
            let ids = self.general(view);
            let (title, message) = if query.is_empty() { ("No Papers Here", "Create the first one with “Create New Paper”.") } else { ("No Matching Paper", "Try another word or another category.") };
            children.push(ui::empty("List.EmptyView", title, message, &ids));
        }
        ui::node("List", self.frame(screen, view), children)
    }

    fn row(&self, paper: &Value, group: &Value, view: &mut View) -> Value {
        let (id, name) = (text(paper, "id"), text(paper, "name"));
        let mut actions = vec![view.action("Read Paper", "push", json!({"kind": "read", "id": id})), view.action("Edit Paper", "push", json!({"kind": "paper", "id": id}))];
        kit::key(view, &["cmd"], "e");
        if group["id"] != DELETED {
            actions.push(view.action("Delete Paper", "delete", json!({"id": id, "name": name})));
            kit::key(view, &["ctrl"], "x");
        }
        actions.extend(self.general(view));
        let mut row = kit::row(id, name, text(paper, "description"), "", &[&shown_day(text(paper, "created"))], actions);
        row["props"]["icon"] = json!({"source": "raycast-document", "tintColor": colour(text(group, "color"))});
        row
    }

    fn general(&self, view: &mut View) -> Vec<String> {
        let screens = [("Create New Paper", "paper", "n"), ("Create New Category", "new-category", ""), ("Update Category", "edit-category", ""), ("Delete Category", "drop-category", "")];
        let ids = screens.map(|(title, kind, key)| {
            let id = view.action(title, "push", json!({"kind": kind}));
            if !key.is_empty() {
                kit::key(view, &["cmd"], key);
            }
            id
        });
        ids.into()
    }

    fn form(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let options: Vec<Value> = kit::array(&screen["categories"]).iter().map(|c| json!([c["id"], c["name"]])).collect();
        let first = options.first().map_or(json!(""), |option| option[0].clone());
        let colours: Vec<Value> = COLOURS.iter().map(|(name, _)| json!([name, name])).collect();
        let choice = |title: &str| kit::field("Dropdown", "category", title, screen, first.clone(), json!({"options": options}));
        let paint = kit::field("Dropdown", "color", "Color", screen, "Blue", json!({"options": colours}));
        let (title, button, fields) = match text(screen, "kind") {
            "new-category" => {
                ("Create New Category", "Create Category", vec![kit::field("TextField", "name", "New Category", screen, "", json!({"placeholder": "One word, for example Recipes"})), paint])
            }
            "edit-category" => {
                let name = kit::field("TextField", "name", "New Name", screen, "", json!({"placeholder": "Leave empty to change only the color"}));
                ("Update Category", "Update Category", vec![choice("Category"), name, paint])
            }
            "drop-category" => ("Delete Category", "Delete Category", vec![choice("Category"), kit::describe("", "Its papers move to Deleted.")]),
            _ => {
                let today = Local::now().format("%Y-%m-%d").to_string();
                let fields = vec![
                    kit::field("TextField", "name", "Name", screen, "", json!({"placeholder": "Name of your paper"})),
                    kit::field("DatePicker", "created", "Created At", screen, today, json!({})),
                    kit::field("TextArea", "content", "Content", screen, "", json!({"placeholder": "Write anything, in Markdown if you like", "enableMarkdown": true})),
                    choice("Category"),
                    kit::field("TextField", "description", "Description", screen, "", json!({"placeholder": "A short description"})),
                ];
                if screen["id"].is_string() { ("Edit Paper", "Save Paper", fields) } else { ("Create New Paper", "Create Paper", fields) }
            }
        };
        let id = view.submit(button, "save", Value::Null);
        (title.into(), ui::node("Form", json!({"actionIds": [id]}), fields))
    }

    async fn save_paper(&self, ctx: &ExtensionContext, values: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (name, content) = (ui::clean_line(text(values, "name"), 200), text(values, "content").to_owned());
        let created = day(text(values, "created"));
        let category = text(values, "category").to_owned();
        let mut problems = vec![];
        if name.is_empty() {
            problems.push(("name", "A paper needs a name".to_owned()));
        }
        if created.is_none() {
            problems.push(("created", "Choose the day it was created".into()));
        }
        if content.len() > LONGEST {
            problems.push(("content", "This text is too long for a paper".into()));
        }
        if !kit::array(&screen["categories"]).iter().any(|c| c["id"] == category.as_str()) {
            problems.push(("category", "Choose a category. Create one first if there is none.".into()));
        }
        kit::wrong(screen, problems)?;
        let id = screen["id"].as_str().map(str::to_owned);
        let mut paper = json!({
            "id": id, "name": name, "content": content, "category": category, "created": created.map(|d| d.format("%Y-%m-%d").to_string()),
            "description": ui::clean_line(text(values, "description"), 500),
        });
        let known = id.is_some();
        edit(ctx, move |_, papers| {
            match id {
                Some(id) => {
                    let old = papers.iter_mut().find(|p| p["id"] == id.as_str());
                    *old.ok_or("This paper does not exist any more")? = paper;
                }
                None => {
                    paper["id"] = json!(kit::fresh_id());
                    papers.insert(0, paper);
                }
            }
            Ok(())
        })
        .await?;
        if known {
            return Ok(After::Return("Paper Saved".into(), name));
        }
        if self.command == "create-paper" {
            // The command is only this form, so it is ready for the next paper.
            kit::restart(screen, json!({}));
            return Ok(After::Said("Paper Created".into(), name));
        }
        Ok(After::Return("Paper Created".into(), name))
    }

    async fn save_category(&self, ctx: &ExtensionContext, values: &Value, screen: &mut Value) -> Result<After, Fault> {
        let known = kit::array(&screen["categories"]).to_vec();
        let (name, paint) = (text(values, "name").trim().to_owned(), text(values, "color").to_owned());
        let own = if screen["kind"] == "new-category" { String::new() } else { text(values, "category").to_owned() };
        let old = known.iter().find(|c| c["id"] == own.as_str());
        if screen["kind"] != "new-category" && old.is_none() {
            return kit::wrong(screen, vec![("category", "Choose a category".into())]).map(|()| After::Redraw);
        }
        let name = if name.is_empty() { old.map(|c| text(c, "name").to_owned()).unwrap_or_default() } else { name };
        if let Some(problem) = name_problem(&name, &known, &own) {
            return kit::wrong(screen, vec![("name", problem)]).map(|()| After::Redraw);
        }
        let entry = json!({"id": category_id(&name), "name": name, "color": if COLOURS.iter().any(|(c, _)| *c == paint) { &paint } else { "Blue" }});
        let created = own.is_empty();
        edit(ctx, move |categories, papers| {
            match categories.iter_mut().find(|c| c["id"] == own.as_str()) {
                Some(old) => {
                    for paper in papers.iter_mut().filter(|p| p["category"] == own.as_str()) {
                        paper["category"] = entry["id"].clone();
                    }
                    *old = entry;
                }
                None if created => categories.push(entry),
                None => return Err("This category does not exist any more".into()),
            }
            Ok(())
        })
        .await?;
        Ok(After::Return(if created { "Category Created" } else { "Category Updated" }.into(), name))
    }

    async fn drop_category(&self, ctx: &ExtensionContext, values: &Value, screen: &Value) -> Result<After, Fault> {
        let id = text(values, "category").to_owned();
        let Some(category) = kit::array(&screen["categories"]).iter().find(|c| c["id"] == id.as_str()) else {
            return Err(Fault::titled("Check the Form", "Choose a category"));
        };
        let name = text(category, "name").to_owned();
        let count = kit::array(&screen["papers"]).iter().filter(|p| p["category"] == id.as_str()).count();
        if !kit::confirm(ctx, &format!("Delete the category {name}?"), &format!("It has {}, which move to Deleted.", kit::plural(count, "paper")), "Delete").await? {
            return Ok(After::Redraw);
        }
        edit(ctx, move |categories, papers| {
            categories.retain(|c| c["id"] != id.as_str());
            for paper in papers.iter_mut().filter(|p| p["category"] == id.as_str()) {
                paper["category"] = json!(DELETED);
            }
            Ok(())
        })
        .await?;
        Ok(After::Return("Category Deleted".into(), name))
    }
}

impl App for Paper {
    fn home(&self, _: &Value) -> Value {
        if self.command == "create-paper" { json!({"kind": "paper"}) } else { json!({"kind": "list", "server": true, "query": "", "category": ALL}) }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let saved = sdk::read_store(ctx, STORE).await.map_err(|error| Fault::titled("The Papers Cannot Be Read", error))?;
        let (categories, papers) = shape(&saved);
        if let Some(id) = screen["id"].as_str() {
            let mut paper = papers.iter().find(|p| p["id"] == id).cloned().ok_or_else(|| Fault::titled("Not Found", "This paper does not exist any more."))?;
            if screen["kind"] == "read" {
                screen["paper"] = paper;
            } else if screen["values"].is_null() {
                // A deleted paper comes back into the category that is chosen in the form.
                if paper["category"] == DELETED {
                    paper["category"] = Value::Null;
                }
                screen["values"] = paper;
            }
        }
        if screen["kind"] == "list" && ![ALL, DELETED].contains(&text(screen, "category")) && !categories.iter().any(|c| c["id"] == screen["category"]) {
            screen["category"] = json!(ALL);
        }
        (screen["categories"], screen["papers"]) = (Value::Array(categories), Value::Array(papers));
        Ok(())
    }

    /// A paper can also be edited from its own page, and Back leads from there to the list.
    fn stale(&self, screen: &Value) -> bool {
        screen["kind"] == "list"
    }

    fn frame(&self, screen: &Value, view: &mut View) -> Value {
        let mut props = kit::searched(screen, "Search papers");
        let known = kit::array(&screen["categories"]).iter().filter_map(|c| Some((c["id"].as_str()?, c["name"].as_str()?)));
        let options = [(ALL, "All")].into_iter().chain(known).chain([(DELETED, "Deleted")]);
        props["searchBarAccessory"] = view.dropdown("Category", text(screen, "category"), "category", options);
        props
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "list" => ("Papers".into(), self.list(screen, view)),
            "read" => {
                let paper = &screen["paper"];
                let ids = [view.action("Edit Paper", "push", json!({"kind": "paper", "id": paper["id"]})), kit::copy(view, "Copy Content", text(paper, "content"), "Content Copied")];
                (text(paper, "name").into(), ui::node("Detail", json!({"markdown": page(paper), "actionIds": ids}), vec![]))
            }
            _ => self.form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "category" => screen["category"] = json!(text(&payload["formValues"], "value")),
            "save" => {
                let values = kit::typed(payload, screen);
                return match text(screen, "kind") {
                    "paper" => self.save_paper(ctx, &values, screen).await,
                    "drop-category" => self.drop_category(ctx, &values, screen).await,
                    _ => self.save_category(ctx, &values, screen).await,
                };
            }
            "delete" => {
                let (id, name) = (text(&data, "id").to_owned(), text(&data, "name").to_owned());
                if !kit::confirm(ctx, &format!("Delete {name}?"), "The paper moves to Deleted.", "Delete").await? {
                    return Ok(After::Redraw);
                }
                edit(ctx, move |_, papers| {
                    let paper = papers.iter_mut().find(|p| p["id"] == id.as_str()).ok_or("This paper does not exist any more")?;
                    paper["category"] = json!(DELETED);
                    Ok(())
                })
                .await?;
                return Ok(After::Changed("Paper Deleted".into(), name));
            }
            _ => {}
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Paper { command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_names_are_checked() {
        let known = [json!({"id": "работа", "name": "Работа"})];
        for bad in ["", "two words", "a-b", "a_b", "All", "Deleted", "РАБОТА", &"x".repeat(41)] {
            assert!(name_problem(bad, &known, "").is_some(), "{bad}");
        }
        assert_eq!(name_problem("Работа", &known, "работа"), None);
        assert_eq!(name_problem("Идеи💡", &known, ""), None);
    }

    #[test]
    fn days_and_damaged_stores() {
        assert_eq!(shown_day("2026-03-05T10:00:00Z"), "Mar 5, 2026");
        for bad in ["", "2026-13-01", "вчера утром", "20260305xx"] {
            assert_eq!(shown_day(bad), "", "{bad}");
        }
        for bad in [json!(null), json!([]), json!({"papers": 5}), json!({"papers": [1, {"id": 2}]})] {
            let (categories, papers) = shape(&bad);
            assert_eq!((categories.len(), papers.len()), (3, 0), "{bad}");
        }
        assert_eq!(shape(&json!({"categories": []})).0.len(), 0);
        assert_eq!(page(&json!({"content": "# Ё"})), "# Ё");
        assert!(page(&json!({})).contains("empty"));
    }
}
