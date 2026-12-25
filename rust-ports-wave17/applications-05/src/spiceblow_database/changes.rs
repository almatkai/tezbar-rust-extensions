//! One row: its values, the form that changes it, and the last look before anything is changed.
use super::{db, edits, edits::Row, edits::Target, info, kind, sql, store};
use super::{db::Cell, db::Failure, db::Statement, sql::Column, sql::Family};
use crate::kit::{self, index, text, After, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

/// The longest value that a form edits, and the longest that is shown or copied.
const EDITED: usize = 200_000;
const SHOWN: usize = 1_000_000;

fn row(screen: &Value) -> Row {
    serde_json::from_value(screen["row"].clone()).unwrap_or_default()
}

/// Fetches the rest of a value that was cut for the list.
async fn complete(ctx: &ExtensionContext, screen: &Value, row: &mut Row, at: usize, limit: usize) -> Result<(), Fault> {
    let info = info(screen);
    let whole = Target { kind: kind(screen), info: &info, row }.whole(at, limit);
    let Some(whole) = whole.filter(|_| row.cut.contains(&at)) else { return Ok(()) };
    let failed = |error| Fault::titled("Could Not Read the Value", error);
    let address = store::address(ctx, screen).await?;
    let mut reader = db::quick(&address).await.map_err(failed)?;
    let found = reader.rows(&whole).await.map_err(failed)?;
    reader.finish().await;
    let [one] = found.as_slice() else {
        return Err(Fault::titled("Row Not Found", "This row does not exist any more. Go back and refresh the list."));
    };
    let mut fresh = Row::new(one.clone(), limit);
    if fresh.cut.is_empty() {
        row.cut.retain(|cut| *cut != at);
    }
    if let (Some(place), Some(value)) = (row.cells.get_mut(at), fresh.cells.pop()) {
        *place = value;
    }
    Ok(())
}

pub async fn load_row(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let mut row = row(screen);
    let (wanted, limit) = match (text(screen, "kind"), index(&screen["at"])) {
        ("edit", _) => (row.cut.clone(), EDITED),
        ("value", Some(at)) => (vec![at], SHOWN),
        _ => return Ok(()),
    };
    for at in wanted {
        complete(ctx, screen, &mut row, at, limit).await?;
    }
    screen["row"] = json!(row);
    Ok(())
}

// --- Values -----------------------------------------------------------------------------------

pub fn draw_details(screen: &Value, view: &mut View) -> Page {
    let (info, row) = (info(screen), row(screen));
    let value = |at: usize| row.cell(at).unwrap_or("null");
    let (columns, hidden) = kit::window(screen, info.columns.iter().enumerate(), |(at, column)| format!("{} {}", column.name, value(*at)));
    let mut items = vec![];
    for (at, column) in columns {
        let actions = vec![view.action("Copy Column Value", "copy-value", at), view.action("View", "view", at)];
        let id = format!("column-{at}");
        items.push(kit::Row { id: &id, title: &column.name, subtitle: value(at), accessories: vec![kit::note(column.kind.clone())], actions, ..kit::Row::default() }.build());
    }
    if items.is_empty() {
        items.push(kit::nothing(screen, "No Columns", "", &[]));
    }
    Page::new("Row Details", kit::searchable(screen, "Search columns...", hidden, items))
}

pub async fn act_details(ctx: &ExtensionContext, verb: &str, data: &Value, screen: &mut Value) -> Result<After, Fault> {
    let at = index(data).ok_or("This value is gone. Go back and try again.")?;
    if verb == "view" {
        return Ok(After::Push(kit::screen("value", json!({"info": screen["info"], "row": screen["row"], "at": at}))));
    }
    let mut row = row(screen);
    complete(ctx, screen, &mut row, at, SHOWN).await?;
    ui::checked(tezbar_extension_sdk::copy(ctx, row.cell(at).unwrap_or("null")).await?, "Tezbar could not write to the clipboard")?;
    let part = if row.cut.contains(&at) { "Only its beginning: the whole value is too long or cannot be found again" } else { "" };
    kit::said("Value Copied", part)
}

pub fn draw_value(screen: &Value, view: &mut View) -> Page {
    let (info, row, at) = (info(screen), row(screen), index(&screen["at"]).unwrap_or(0));
    let value = row.cell(at).unwrap_or("null");
    let mut markdown = kit::fenced(value, "");
    if row.cut.contains(&at) {
        markdown = format!("This is only the beginning: the whole value is too long or cannot be found again.\n\n{markdown}");
    }
    let copy = kit::copy(view, "Copy Value", value, "Value copied");
    Page::new(info.columns.get(at).map_or("Value", |column| &column.name), kit::detail(&markdown, vec![copy]))
}

// --- The form ---------------------------------------------------------------------------------

/// Why a column cannot be written.
fn locked(column: &Column, row: &Row, at: usize) -> Option<&'static str> {
    if column.table.is_empty() {
        Some("Calculated by the query")
    } else if column.fixed {
        Some("Filled in by the database")
    } else if column.family == Family::Binary && row.cell(at) == Some("bytes") {
        Some("Binary value, not shown here")
    } else if row.cut.contains(&at) {
        Some("Too long to edit here")
    } else {
        None
    }
}

/// A copy gets a new key when the database makes one.
fn start<'a>(mode: &str, column: &Column, row: &'a Row, at: usize) -> Option<&'a str> {
    row.cell(at).filter(|_| mode != "duplicate" || !(column.primary && column.default.is_some()))
}

fn heading(mode: &str) -> &'static str {
    match mode {
        "update" => "Update Row",
        "duplicate" => "Duplicate Row",
        _ => "Insert Row",
    }
}

pub fn draw_form(screen: &Value, view: &mut View) -> Page {
    let (info, row, mode) = (info(screen), row(screen), text(screen, "mode"));
    let submit = view.submit(heading(mode), "submit", Value::Null);
    let mut fields = vec![];
    for (at, column) in info.columns.iter().enumerate() {
        let id = format!("c{at}");
        if let Some(reason) = locked(column, &row, at) {
            fields.push(kit::describe(&column.name, reason));
            continue;
        }
        let value = start(mode, column, &row, at);
        let default = json!(value.unwrap_or_default());
        if !column.choices.is_empty() {
            let mut options: Vec<Value> = column.choices.iter().map(|choice| json!([choice, choice])).collect();
            if column.nullable || value.is_none() {
                let empty = column.default.as_deref().filter(|_| mode != "update").unwrap_or(if column.nullable { "null" } else { "Choose a value" });
                options.insert(0, json!(["", empty]));
            }
            fields.push(kit::field("Dropdown", &id, &column.name, screen, default, json!({"options": options})));
            continue;
        }
        let hint = match &column.default {
            Some(default) if mode != "update" => default.clone(),
            _ if column.nullable => "null".into(),
            _ => format!("Enter {}", column.origin),
        };
        let long = column.family == Family::Json || value.is_some_and(|value| value.contains('\n') || value.len() > 200);
        fields.push(kit::field(if long { "TextArea" } else { "TextField" }, &id, &column.name, screen, default, json!({"placeholder": hint})));
    }
    let about = if mode == "update" { "Only the fields you change are written." } else { "Empty fields get the default of the database, or null." };
    fields.push(kit::describe("", &format!("{about} The next screen shows the statement before it runs.")));
    Page::new(heading(mode), kit::form(fields, vec![submit]))
}

/// The new values by position, or the wrong fields with what is wrong.
type Collected = Result<Vec<(usize, Cell)>, Vec<(String, String)>>;

fn collect(mode: &str, info: &super::catalog::Info, row: &Row, typed: &Value) -> Collected {
    let plain = |text: &str| text.replace("\r\n", "\n");
    let (mut values, mut errors) = (vec![], vec![]);
    for (at, column) in info.columns.iter().enumerate() {
        let id = format!("c{at}");
        let Some(typed) = typed[&id].as_str().map(plain).filter(|_| locked(column, row, at).is_none()) else { continue };
        let old = start(mode, column, row, at);
        if typed.is_empty() {
            let empty_text = column.family == Family::Text && column.choices.is_empty();
            match mode {
                "update" if old.unwrap_or_default().is_empty() => {}
                "update" if column.nullable => values.push((at, None)),
                "update" if empty_text => values.push((at, Some(typed))),
                // A copy keeps an empty text and an empty value as they are.
                "duplicate" if old == Some("") => values.push((at, Some(typed))),
                "duplicate" if old.is_none() && column.nullable && column.default.is_some() => values.push((at, None)),
                "duplicate" | "insert" if !column.required() => {}
                _ => errors.push((id, "This field is required".to_owned())),
            }
        } else if mode != "update" || plain(old.unwrap_or_default()) != typed {
            values.push((at, Some(typed)));
        }
    }
    if errors.is_empty() { Ok(values) } else { Err(errors) }
}

pub fn submit(screen: &mut Value, payload: &Value) -> Result<After, Fault> {
    let (info, row, mode) = (info(screen), row(screen), text(screen, "mode").to_owned());
    let values = match collect(&mode, &info, &row, &payload["formValues"]) {
        Ok(values) => values,
        Err(errors) => return Err(kit::invalid(screen, payload, &errors)),
    };
    kit::typed(screen, payload);
    if !values.iter().any(|(_, value)| value.is_some() || mode == "update") {
        return Err(Fault::titled("No Fields Changed", "Fill in or change at least one field."));
    }
    let kind = kind(screen);
    let made = if mode == "update" { Target { kind, info: &info, row: &row }.update(&values) } else { edits::insert(kind, &info, &values) };
    let made = made.map_err(|error| Fault::titled("Cannot Change This", error))?;
    Ok(After::Swap(preview(heading(&mode), "Execute Query", &made, false)))
}

// --- The last look ----------------------------------------------------------------------------

/// `queue`: these are the statements that were waiting.
pub fn preview(title: &str, button: &str, statements: &[Statement], queue: bool) -> Value {
    kit::screen("preview", json!({"title": title, "button": button, "statements": statements, "queue": queue}))
}

fn statements(screen: &Value) -> Result<Vec<Statement>, Fault> {
    serde_json::from_value(screen["statements"].clone()).map_err(|_| "These changes cannot be read any more. Go back and start again.".into())
}

pub async fn check(ctx: &ExtensionContext, screen: &Value) -> Result<(), Fault> {
    let address = store::address(ctx, screen).await?;
    db::verify(&address, &statements(screen)?).await.map_err(|error| Fault::titled("Cannot Change This Now", error))
}

pub fn draw_preview(screen: &Value, view: &mut View) -> Page {
    let all = statements(screen).unwrap_or_default();
    let room = 1_400_000 / all.len().max(1) / 2;
    let part = |body: &str| {
        let short = ui::bounded(body, room);
        if short.len() + 100 < body.len() { format!("{short}\n…") } else { short }
    };
    let name = ui::escape_markdown(text(&screen["shared"], "name"));
    let mut markdown = if all.len() == 1 {
        format!("This statement will change **one row** in **{name}**. Run it?")
    } else {
        format!("These {} statements will change **one row each** in **{name}**, all together or not at all. Run them?", all.len())
    };
    for statement in &all {
        markdown += &format!("\n\n{}", kit::fenced(&part(&statement.text.shown()), "sql"));
        if !statement.about.is_empty() {
            markdown += &format!("\n\n{}", kit::fenced(&part(&statement.about), ""));
        }
    }
    let mut actions = vec![];
    if screen["spent"] != true {
        actions.push(kit::danger(view, text(screen, "button"), "execute", Value::Null));
        if screen["queue"] != true {
            actions.push(view.action("Add to Transaction", "queue", Value::Null));
        }
    }
    actions.push(view.action("Cancel", "back", Value::Null));
    Page::new(text(screen, "title"), kit::detail(&markdown, actions))
}

pub async fn act(ctx: &ExtensionContext, verb: &str, screen: &mut Value) -> Result<After, Fault> {
    let all = statements(screen)?;
    if verb == "queue" {
        let count = store::queue(ctx, screen, &screen["statements"]).await?;
        screen["shared"]["pending"] = json!(count);
        return kit::done("Added to the Transaction", format!("{} waiting. Run them from any list.", kit::plural(count, "statement")));
    }
    if verb != "execute" || screen["spent"] == true {
        return Ok(After::Redraw);
    }
    let shown: Vec<String> = all.iter().take(20).map(|one| sql::shortened(&one.text.shown(), 400)).collect();
    let about = format!("{} in “{}”:\n\n{}", kit::plural(all.len(), "statement"), text(&screen["shared"], "name"), shown.join(";\n\n"));
    if !kit::confirm(ctx, &format!("{}?", text(screen, "title").trim_end_matches('?')), &about, text(screen, "button")).await? {
        return Ok(After::Stay);
    }
    let address = store::address(ctx, screen).await?;
    match db::change(&address, &all).await {
        Ok(()) => {}
        Err(Failure::Nothing(error)) => return Err(Fault::titled("Nothing Was Changed", error)),
        Err(Failure::Unknown(error)) => {
            screen["spent"] = json!(true);
            return Err(Fault::titled("Outcome Unknown", error));
        }
    }
    let mut said = format!("{} changed", kit::plural(all.len(), "row"));
    if screen["queue"] == true {
        match store::clear_queue(ctx, screen).await {
            Ok(()) => screen["shared"]["pending"] = json!(0),
            Err(error) => said = format!("{said}, but the waiting statements could not be removed: {error}. Empty the transaction state before you run anything else."),
        }
    }
    kit::done("Changes Made", said)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spiceblow_database::{catalog::Info, sql::column};

    fn sample() -> (Info, Row) {
        let mut id = column("id", Family::Int);
        (id.primary, id.nullable, id.default) = (true, false, Some("next number".into()));
        let mut name = column("name", Family::Text);
        name.nullable = false;
        let mut made = column("made", Family::Text);
        made.fixed = true;
        let info = Info { columns: vec![id, name, column("note", Family::Text), made], ..Info::default() };
        (info, Row { cells: vec![Some("7".into()), Some("Аня".into()), Some("a\r\nb".into()), Some("x".into())], ..Row::default() })
    }

    #[test]
    fn only_changed_fields_are_written() {
        let (info, row) = sample();
        let typed = |mode, value: Value| collect(mode, &info, &row, &value);
        let same = json!({"c0": "7", "c1": "Аня", "c2": "a\nb", "c3": "hack"});
        assert_eq!(typed("update", same.clone()), Ok(vec![]));
        assert_eq!(typed("update", json!({"c1": "", "c2": ""})), Ok(vec![(1, Some(String::new())), (2, None)]));
        assert_eq!(typed("update", json!({"c0": ""})).unwrap_err()[0].0, "c0");
        assert_eq!(typed("duplicate", json!({"c0": "", "c1": "Аня", "c2": "a\nb"})), Ok(vec![(1, Some("Аня".into())), (2, Some("a\nb".into()))]));
        assert_eq!(typed("insert", json!({"c0": "", "c1": "", "c2": ""})).unwrap_err()[0].0, "c1");
        assert_eq!(typed("insert", json!(null)), Ok(vec![]));
    }

    #[test]
    fn the_preview_shows_values_and_no_run_after_an_unknown_end() {
        let text = sql::Text::of("DELETE FROM x WHERE id = ").value(json!("7`")).clone();
        let mut screen = preview("Delete Rows?", "Delete", &[Statement { text, check: None, about: "id: '7'".into() }], false);
        let mut view = View::default();
        let page = draw_preview(&screen, &mut view);
        assert!(page.root["props"]["markdown"].as_str().unwrap().contains("WHERE id = '7`'"));
        assert_eq!(view.actions.iter().map(|a| a["title"].as_str().unwrap()).collect::<Vec<_>>(), ["Delete", "Add to Transaction", "Cancel"]);
        screen["spent"] = json!(true);
        let mut view = View::default();
        draw_preview(&screen, &mut view);
        assert_eq!(view.actions.len(), 1);
    }
}
