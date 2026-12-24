//! Checklists that can be worked through again and again.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "checklists";
const TASKS: usize = 500;

struct Checklists;

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Checklists, ctx, op, payload, state).await
}

fn names(list: &Value) -> Vec<&str> {
    kit::array(&list["tasks"]).iter().map(|task| text(task, "name")).collect()
}

fn completed(list: &Value) -> usize {
    kit::array(&list["tasks"]).iter().filter(|task| task["completed"] == true).count()
}

/// One task per line. A task that was there before keeps its check mark.
fn tasks(typed: &str, before: &Value) -> Vec<Value> {
    let mut known: Vec<&Value> = kit::array(&before["tasks"]).iter().collect();
    typed
        .lines()
        .map(|line| ui::clean_line(line, 500))
        .filter(|name| !name.is_empty())
        .take(TASKS)
        .map(|name| {
            let old = known.iter().position(|task| task["name"] == name.as_str()).map(|index| known.remove(index));
            json!({"name": name, "completed": old.is_some_and(|task| task["completed"] == true)})
        })
        .collect()
}

/// A checklist somebody shared as JSON, with every task open.
fn shared(raw: &str) -> Option<Value> {
    if raw.len() > 500_000 {
        return None;
    }
    let list: Value = serde_json::from_str(raw.trim()).ok()?;
    let title = ui::clean_line(text(&list, "title"), 300);
    let tasks = tasks(&names(&list).join("\n"), &Value::Null);
    (!title.is_empty() && !tasks.is_empty()).then(|| json!({"title": title, "tasks": tasks}))
}

fn share(list: &Value) -> String {
    let tasks: Vec<Value> = names(list).iter().map(|name| json!({"name": name})).collect();
    json!({"title": text(list, "title"), "tasks": tasks}).to_string()
}

fn reset(list: &mut Value) {
    list["started"] = json!(false);
    for task in list["tasks"].as_array_mut().into_iter().flatten() {
        task["completed"] = json!(false);
    }
}

/// Turns one task over. True when that was the last open one: the checklist is ready to start anew.
fn toggle(list: &mut Value, index: usize, name: &str) -> Result<bool, String> {
    let task = list["tasks"].get_mut(index).filter(|task| task["name"] == name).ok_or("The checklist has changed. Refresh it.")?;
    task["completed"] = json!(task["completed"] != true);
    let done = completed(list) == names(list).len();
    if done {
        reset(list);
    }
    Ok(done)
}

impl App for Checklists {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "list", "local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["id"].is_null() && screen["kind"] != "list" {
            return Ok(());
        }
        let rows = kit::saved(ctx, STORE).await?;
        if screen["kind"] == "list" {
            screen["rows"] = json!(rows);
        } else {
            let list = kit::found(&rows, text(screen, "id"));
            screen["item"] = list.cloned().ok_or_else(|| Fault::titled("Checklist Not Found", "It was deleted."))?;
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "form" => form(screen, view),
            "work" => work(screen, view),
            "done" => done(screen, view),
            _ => list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let id = text(&data, "id").to_owned();
        match verb {
            "create" => {
                let given = shared(&kit::clipboard(ctx).await).unwrap_or_default();
                Ok(After::Push(json!({"kind": "form", "item": given})))
            }
            "save" => save(ctx, payload, screen).await,
            "start" => {
                let key = id.clone();
                kit::change(ctx, STORE, move |rows| {
                    kit::found_mut(rows, &key)?["started"] = json!(true);
                    Ok(())
                })
                .await?;
                screen["stale"] = json!(true);
                Ok(After::Push(json!({"kind": "work", "id": id, "filter": "all"})))
            }
            "close" => {
                kit::change(ctx, STORE, move |rows| {
                    reset(kit::found_mut(rows, &id)?);
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Checklist Closed".into(), "Its tasks are open again".into()))
            }
            "delete" => {
                let title = format!("Delete “{}”?", ui::clean_line(text(&data, "title"), 100));
                if !kit::confirm(ctx, &title, "The checklist cannot be brought back.", "Delete").await? {
                    return Ok(After::Stay);
                }
                kit::change(ctx, STORE, move |rows| {
                    rows.retain(|row| row["id"] != id.as_str());
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Checklist Deleted".into(), String::new()))
            }
            "toggle" => {
                let list = text(screen, "id").to_owned();
                let (index, name) = (data["index"].as_u64().unwrap_or_default() as usize, text(&data, "name").to_owned());
                kit::change(ctx, STORE, move |rows| toggle(kit::found_mut(rows, &list)?, index, &name).map(drop)).await?;
                screen["stale"] = json!(true);
                let last = toggle(&mut screen["item"], index, text(&data, "name"))?;
                if last {
                    screen["kind"] = json!("done");
                }
                Ok(After::Redraw)
            }
            _ => Err(Fault::unknown()),
        }
    }
}

async fn save(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let title = ui::clean_line(kit::entry(payload, "title"), 300);
    let lines = text(&payload["formValues"], "tasks").to_owned();
    let mut wrong = vec![];
    if title.is_empty() {
        wrong.push(("title", "Enter a title".to_owned()));
    }
    if tasks(&lines, &Value::Null).is_empty() {
        wrong.push(("tasks", "Write at least one task".into()));
    }
    if !wrong.is_empty() {
        return Err(kit::invalid(screen, payload, &wrong));
    }
    let (fresh, id, name) = (kit::new_id()?, screen["id"].as_str().map(str::to_owned), title.clone());
    kit::change(ctx, STORE, move |rows| {
        if let Some(id) = id {
            let list = kit::found_mut(rows, &id)?;
            list["tasks"] = json!(tasks(&lines, list));
            list["title"] = json!(name);
            if completed(list) == names(list).len() {
                reset(list);
            }
        } else {
            rows.push(json!({"id": fresh, "title": name, "tasks": tasks(&lines, &Value::Null), "started": false}));
        }
        Ok(())
    })
    .await?;
    Ok(After::Done("Checklist Saved".into(), title))
}

fn list(screen: &Value, view: &mut View) -> Page {
    let (lists, more) = kit::matching(screen, |list| text(list, "title").to_owned());
    let create = view.action("New Checklist", "create", Value::Null);
    kit::key(view, "n");
    let (mut open, mut rest) = (vec![], vec![]);
    for list in lists {
        let (id, title, total, checked) = (text(list, "id"), text(list, "title"), names(list).len(), completed(list));
        let started = list["started"] == true;
        let data = json!({"id": id, "title": title});
        let mut actions = vec![view.action(if started { "Resume Checklist" } else { "Start Checklist" }, "start", data.clone())];
        if started {
            actions.push(view.action("Close Checklist", "close", data.clone()));
        }
        actions.push(view.action("Edit Checklist", "push", json!({"kind": "form", "id": id})));
        kit::key(view, "e");
        actions.push(kit::copy(view, "Copy to Share", &share(list), "Checklist copied. New Checklist fills itself from it."));
        actions.push(create.clone());
        actions.push(kit::danger(view, "Delete Checklist", "delete", data));
        let row = Row {
            id,
            title,
            subtitle: &kit::count(total, "task"),
            icon: kit::icon("check-list", if started { "green" } else { "secondarytext" }),
            accessories: if started { vec![kit::note(format!("{checked}/{total}"))] } else { vec![] },
            actions,
            ..Row::default()
        };
        if started { &mut open } else { &mut rest }.push(row.build());
    }
    let mut rows = vec![];
    if !open.is_empty() {
        rows.push(ui::section("Open Checklists", open));
    }
    if !rest.is_empty() {
        rows.push(ui::section("All Checklists", rest));
    }
    let empty = kit::array(&screen["rows"]).is_empty();
    let (title, message) = if empty { ("No Checklists Yet", "Make one, or copy a shared one first and it will be filled in.") } else { ("No Checklist Found", "Try another title.") };
    Page::new("Checklists", kit::list(kit::rows_or(rows, title, message, &[create]), kit::local("Search checklists", more)))
}

fn form(screen: &Value, view: &mut View) -> Page {
    let list = &screen["item"];
    let send = view.submit("Save Checklist", "save", Value::Null);
    let fields = vec![
        kit::field("TextField", "title", "Title", screen, json!(text(list, "title")), json!({"required": true, "placeholder": "Release day"})),
        kit::field("TextArea", "tasks", "Tasks", screen, json!(names(list).join("\n")), json!({"required": true, "placeholder": "One task per line"})),
    ];
    Page::new(if screen["id"].is_null() { "New Checklist" } else { "Edit Checklist" }, kit::form(fields, vec![send]))
}

fn work(screen: &Value, view: &mut View) -> Page {
    let list = &screen["item"];
    let filter = text(screen, "filter");
    let mut rows = vec![];
    for (index, task) in kit::array(&list["tasks"]).iter().enumerate() {
        let checked = task["completed"] == true;
        if filter == "open" && checked || filter == "completed" && !checked {
            continue;
        }
        let name = text(task, "name");
        let action = view.action(if checked { "Mark as Open" } else { "Mark as Completed" }, "toggle", json!({"index": index, "name": name}));
        rows.push(
            Row {
                id: &format!("task-{index}"),
                title: name,
                icon: if checked { kit::icon("check", "green") } else { kit::icon("circle", "secondarytext") },
                actions: vec![action],
                ..Row::default()
            }
            .build(),
        );
    }
    let filters = kit::choice(view, "Tasks", "filter", filter, false, &[("all", "All"), ("open", "Open"), ("completed", "Completed")]);
    let title = format!("{} ({}/{})", text(list, "title"), completed(list), names(list).len());
    let mut root = kit::list(kit::rows_or(rows, "Nothing Here", "Choose another filter.", &[]), json!({"searchBarPlaceholder": "Search tasks"}));
    root["props"]["searchBarAccessory"] = filters;
    Page::new(title, root)
}

fn done(screen: &Value, view: &mut View) -> Page {
    let list = &screen["item"];
    let lines = |mark: &str| names(list).iter().map(|name| format!("{mark} ✅ {name}\n")).collect::<String>();
    let actions = vec![
        kit::copy(view, "Copy as Markdown", &lines("-"), "Copied as Markdown"),
        kit::copy(view, "Copy for Jira", &lines("*"), "Copied for Jira"),
    ];
    let title = text(list, "title");
    let markdown = format!(
        "# All Done\n\nEvery task of **{}** is completed. The checklist is ready for the next time.\n\n{}",
        ui::escape_markdown(title),
        names(list).iter().map(|name| format!("- ✓ {}\n", ui::escape_markdown(name))).collect::<String>()
    );
    Page::new(title, kit::detail(&markdown, &[], actions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edited_tasks_keep_their_marks() {
        let before = json!({"tasks": [{"name": "Чай", "completed": true}, {"name": "b"}, {"name": "Чай", "completed": false}]});
        let after = tasks(" Чай \n\nnew\r\nЧай\nЧай", &before);
        let marks: Vec<bool> = after.iter().map(|t| t["completed"] == true).collect();
        assert_eq!(marks, [true, false, false, false]);
        assert_eq!(after[1]["name"], "new");
    }

    #[test]
    fn the_last_task_starts_the_list_anew() {
        let mut list = json!({"started": true, "tasks": [{"name": "a"}, {"name": "b"}]});
        assert_eq!(toggle(&mut list, 0, "a"), Ok(false));
        assert!(toggle(&mut list, 1, "a").is_err());
        assert!(toggle(&mut list, 7, "a").is_err());
        assert_eq!(toggle(&mut list, 1, "b"), Ok(true));
        assert_eq!((completed(&list), &list["started"]), (0, &json!(false)));
    }

    #[test]
    fn a_shared_list_comes_back() {
        let list = json!({"id": "x", "title": "День 🚀", "tasks": [{"name": "раз", "completed": true}]});
        let back = shared(&share(&list)).unwrap();
        assert_eq!(back, json!({"title": "День 🚀", "tasks": [{"name": "раз", "completed": false}]}));
        for bad in ["", "текст", "[]", "{\"title\":\"x\"}", "{\"title\":1,\"tasks\":[{\"name\":\"a\"}]}"] {
            assert_eq!(shared(bad), None, "{bad}");
        }
    }
}
