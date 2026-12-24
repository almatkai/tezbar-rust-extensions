use crate::ui::{self, Screen};
use chrono::{Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{
    read_store, unchanged, update_store, BoxFuture, CoreResult, Extension, ExtensionContext,
};
use uuid::Uuid;

const STORE: &str = "todos";
const MAX_BACKUP: u64 = 16 * 1024 * 1024;
const PRIORITIES: &[(&str, &str)] = &[("", "None"), ("3", "High"), ("2", "Medium"), ("1", "Low")];

pub struct TodoList;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    title: String,
    completed: bool,
    time_added: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    due_date: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    priority: Option<u8>,
}

#[derive(Debug, Default, Deserialize, PartialEq, Serialize)]
struct Backup {
    pinned: Vec<Item>,
    todo: Vec<Item>,
    completed: Vec<Item>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Record {
    id: String,
    pinned: bool,
    item: Item,
}

#[derive(Deserialize, Serialize)]
enum Action {
    Edit(Option<Record>),
    Save(Option<Record>),
    Toggle(Record),
    Pin(Record),
    Delete(Record),
    Import,
    Export,
    Back,
    FilterTag,
}

impl Extension for TodoList {
    fn id(&self) -> &'static str {
        "com.tezbar.native.todo-list"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn commands(&self) -> &'static [&'static str] {
        if cfg!(target_os = "macos") {
            &["index", "menu_bar", "export-todos", "import-todos"]
        } else {
            &["index", "export-todos", "import-todos"]
        }
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(run(ctx, command, operation, payload, state))
    }
}

async fn run(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if let Some(response) = ui::idle(operation) {
        return Ok(response);
    }
    let menu = command == "menu_bar";
    if operation == "extension:run-command" {
        *state = json!({"tag":""});
    }
    let fields = &payload["formValues"];
    let mut message = None;
    let records = match operation {
        "extension:invoke-action" => match ui::invoke(payload, state)? {
            Action::Edit(record) => return Ok(edit(state, record)),
            Action::FilterTag => {
                state["tag"] = json!(ui::input(fields, "value", 4000)?);
                decode(&read_store(ctx, STORE).await?)?
            }
            Action::Save(previous) => {
                let item = form_item(fields, previous.as_ref())?;
                match previous {
                    Some(record) => change(ctx, record, move |record| record.item = item).await?,
                    None => {
                        mutate(ctx, move |records| {
                            records.push(new_record(false, item));
                            Ok(())
                        })
                        .await?
                    }
                }
            }
            Action::Toggle(record) => {
                change(ctx, record, |record| {
                    record.item.completed = !record.item.completed
                })
                .await?
            }
            Action::Pin(record) => {
                change(ctx, record, |record| record.pinned = !record.pinned).await?
            }
            Action::Delete(record) => {
                if !ui::confirmed(ctx, "Delete task?", &record.item.title).await? {
                    return Ok(unchanged());
                }
                mutate(ctx, move |records| {
                    let index = locate(records, &record)?;
                    records.remove(index);
                    Ok(())
                })
                .await?
            }
            Action::Import => {
                let path = backup_path(fields)?;
                let backup = tokio::task::spawn_blocking(move || read_backup(&path))
                    .await
                    .map_err(|_| "Could not read the Todo backup.")??;
                if !ui::confirmed(
                    ctx,
                    "Restore Todo Backup?",
                    "This replaces the current list. The previous list is retained in storage.",
                )
                .await?
                {
                    return Ok(unchanged());
                }
                let records = from_backup(backup);
                let stored = update_store(ctx, STORE, move |data| {
                    if let Some(previous) = data.get("tasks").cloned() {
                        data["beforeImport"] = previous;
                    }
                    data["tasks"] = json!(records);
                    Ok(())
                })
                .await?;
                message = Some("Todo backup restored.");
                decode(&stored)?
            }
            Action::Export => {
                let path = backup_path(fields)?;
                let records = decode(&read_store(ctx, STORE).await?)?;
                let backup = to_backup(&records);
                tokio::task::spawn_blocking(move || write_backup(&path, &backup))
                    .await
                    .map_err(|_| "Could not export the Todo backup.")??;
                message = Some("Todo backup exported.");
                records
            }
            Action::Back => decode(&read_store(ctx, STORE).await?)?,
        },
        "extension:run-command" | "extension:refresh-session" => {
            if command == "export-todos" || command == "import-todos" {
                return Ok(backup_form(state, command == "import-todos"));
            }
            decode(&read_store(ctx, STORE).await?)?
        }
        _ => return Err("Unsupported Todo List operation.".into()),
    };
    let mut view = render(state, records, menu, &payload["preferences"]);
    if let Some(message) = message {
        view["message"] = json!(message);
    }
    Ok(view)
}

fn new_record(pinned: bool, item: Item) -> Record {
    Record {
        id: Uuid::new_v4().to_string(),
        pinned,
        item,
    }
}

fn decode(data: &Value) -> Result<Vec<Record>, String> {
    match data.get("tasks") {
        None => Ok(Vec::new()),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|_| "Could not read the saved Todo List.".into()),
    }
}

async fn mutate(
    ctx: &ExtensionContext,
    change: impl FnOnce(&mut Vec<Record>) -> Result<(), String> + Send + 'static,
) -> Result<Vec<Record>, String> {
    let saved = update_store(ctx, STORE, move |data| {
        let mut records = decode(data)?;
        change(&mut records)?;
        data["tasks"] = json!(records);
        Ok(())
    })
    .await?;
    decode(&saved)
}

fn locate(records: &[Record], snapshot: &Record) -> Result<usize, String> {
    records
        .iter()
        .position(|record| record == snapshot)
        .ok_or("This task changed in another view. Refresh the list and try again.".into())
}

async fn change(
    ctx: &ExtensionContext,
    snapshot: Record,
    edit: impl FnOnce(&mut Record) + Send + 'static,
) -> Result<Vec<Record>, String> {
    mutate(ctx, move |records| {
        let index = locate(records, &snapshot)?;
        edit(&mut records[index]);
        Ok(())
    })
    .await
}

fn backup_path(fields: &Value) -> Result<PathBuf, String> {
    let path = PathBuf::from(ui::input(fields, "path", 4000)?.trim());
    if !path.is_absolute() || path.file_name().is_none() {
        return Err("Enter the absolute path of a JSON backup file.".into());
    }
    Ok(path)
}

fn read_backup(path: &Path) -> Result<Backup, String> {
    if !path.is_file() {
        return Err("Choose a regular Todo JSON backup file.".into());
    }
    let file = File::open(path).map_err(|_| "Could not open the Todo backup.")?;
    let mut bytes = Vec::new();
    file.take(MAX_BACKUP + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read the Todo backup.")?;
    if bytes.len() as u64 > MAX_BACKUP {
        return Err("The Todo backup exceeds 16 MiB.".into());
    }
    parse_backup(&bytes)
}

fn parse_backup(bytes: &[u8]) -> Result<Backup, String> {
    let value: Value =
        serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes))
            .map_err(|_| "The Todo backup is invalid JSON.")?;
    let backup: Backup = if value.is_array() {
        let (pinned, items): (Vec<Item>, Vec<Item>) = serde_json::from_value(value)
            .map_err(|_| "Expected the original two-section Todo List format.")?;
        let (completed, todo) = items.into_iter().partition(|item| item.completed);
        Backup {
            pinned,
            todo,
            completed,
        }
    } else {
        serde_json::from_value(value).map_err(|_| "Expected a Todo List JSON backup.")?
    };
    if backup
        .pinned
        .iter()
        .chain(&backup.todo)
        .chain(&backup.completed)
        .any(|item| {
            item.priority
                .is_some_and(|priority| !(1..=3).contains(&priority))
                || item
                    .due_date
                    .is_some_and(|date| Local.timestamp_millis_opt(date).single().is_none())
        })
    {
        return Err("The Todo backup contains an invalid due date or priority.".into());
    }
    Ok(backup)
}

fn write_backup(path: &Path, backup: &Backup) -> Result<(), String> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().ok_or("No backup directory.")?)
        .map_err(|_| "Could not create the Todo backup in this directory.")?;
    serde_json::to_writer_pretty(&mut temp, backup)
        .map_err(|_| "Could not write the Todo backup.")?;
    temp.flush()
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| "Could not save the Todo backup.")?;
    temp.persist_noclobber(path).map_err(|_| {
        "Could not save the Todo backup. Choose a new file name in a writable folder."
    })?;
    Ok(())
}

fn from_backup(backup: Backup) -> Vec<Record> {
    backup
        .pinned
        .into_iter()
        .map(|item| new_record(true, item))
        .chain(
            backup
                .todo
                .into_iter()
                .chain(backup.completed)
                .map(|item| new_record(false, item)),
        )
        .collect()
}

fn to_backup(records: &[Record]) -> Backup {
    let mut backup = Backup::default();
    for record in records {
        let section = match (record.pinned, record.item.completed) {
            (true, _) => &mut backup.pinned,
            (false, true) => &mut backup.completed,
            (false, false) => &mut backup.todo,
        };
        section.push(record.item.clone());
    }
    backup
}

fn date_text(item: &Item) -> String {
    item.due_date
        .and_then(|millis| Local.timestamp_millis_opt(millis).single())
        .map(|value| value.date_naive().to_string())
        .unwrap_or_default()
}

fn form_item(fields: &Value, record: Option<&Record>) -> Result<Item, String> {
    let old = record.map(|record| &record.item);
    let tag = ui::input(fields, "tag", 200)?.trim();
    let date = ui::string(fields, "date").trim();
    let due_date = if let Some(old) = old.filter(|old| date_text(old) == date) {
        old.due_date
    } else {
        ui::date(date)?.map(local_midday).transpose()?
    };
    let priority = match ui::string(fields, "priority") {
        "" => None,
        value @ ("1" | "2" | "3") => value.parse().ok(),
        _ => return Err("Choose a supported priority.".into()),
    };
    Ok(Item {
        title: ui::title(fields, "title")?.into(),
        completed: old.is_some_and(|item| item.completed),
        time_added: old.map_or_else(|| Local::now().timestamp_millis(), |item| item.time_added),
        tag: (!tag.is_empty()).then(|| tag.to_owned()),
        due_date,
        priority,
    })
}

fn local_midday(date: NaiveDate) -> Result<i64, String> {
    Local
        .from_local_datetime(&date.and_hms_opt(12, 0, 0).unwrap())
        .earliest()
        .map(|value| value.timestamp_millis())
        .ok_or("This date is unavailable in the local time zone.".into())
}

fn backup_form(state: &mut Value, import: bool) -> Value {
    let mut screen = Screen::new();
    let label = if import {
        "Import Todo Backup"
    } else {
        "Export Todo Backup"
    };
    let action = if import {
        Action::Import
    } else {
        Action::Export
    };
    screen.children.push(ui::field(
        "path",
        "Absolute JSON file path",
        "",
        true,
        false,
    ));
    let submit = screen.submit(label, action);
    screen.form(state, label, &submit)
}

fn edit(state: &mut Value, record: Option<Record>) -> Value {
    let item = record.as_ref().map(|record| &record.item);
    let default_tag = if item.is_none() {
        ui::string(state, "tag")
    } else {
        ""
    };
    let priority = item
        .and_then(|item| item.priority)
        .map(|value| value.to_string())
        .unwrap_or_default();
    let mut screen = Screen::new();
    screen.children.extend([
        ui::field(
            "title",
            "Title",
            item.map_or("", |item| &item.title),
            true,
            false,
        ),
        ui::field(
            "tag",
            "Tag",
            item.and_then(|item| item.tag.as_deref())
                .unwrap_or(default_tag),
            false,
            false,
        ),
        ui::field(
            "date",
            "Due date (YYYY-MM-DD)",
            &item.map(date_text).unwrap_or_default(),
            false,
            false,
        ),
        ui::dropdown("priority", "Priority", &priority, PRIORITIES),
    ]);
    let submit = screen.submit("Save Todo", Action::Save(record));
    let back = screen.action("Back", Action::Back);
    screen.form_with_back(state, "Todo", &submit, &back)
}

fn render(state: &mut Value, records: Vec<Record>, menu: bool, preferences: &Value) -> Value {
    let mut screen = Screen::new();
    let mut props = json!({"searchBarPlaceholder":"Filter by title, tag or status"});
    let mut tag = ui::string(state, "tag").to_owned();
    if !menu {
        let tags: std::collections::BTreeSet<_> = records
            .iter()
            .filter_map(|record| record.item.tag.as_deref())
            .filter(|tag| !tag.is_empty())
            .collect();
        if !tags.contains(tag.as_str()) {
            tag.clear();
            state["tag"] = json!("");
        }
        let callback = screen.action("Filter by Tag", Action::FilterTag);
        let mut options =
            vec![json!({"type":"List.Dropdown.Item","props":{"title":"All Tags","value":""}})];
        options.extend(
            tags.into_iter()
                .map(|tag| json!({"type":"List.Dropdown.Item","props":{"title":tag,"value":tag}})),
        );
        props["searchBarAccessory"] = json!({"type":"List.Dropdown","props":{"actionId":callback,"value":tag},"children":options});
        let add = screen.action("Add Todo", Action::Edit(None));
        screen.row("Add Todo", "", &[add]);
    }

    let backup = to_backup(&records);
    let title = format!(
        "Todo List ({})",
        backup
            .pinned
            .iter()
            .chain(&backup.todo)
            .filter(|item| !item.completed)
            .count()
    );
    let completed = match ui::string(preferences, "completed") {
        "latest" if menu => 3,
        "show_all" => usize::MAX,
        _ if menu => 0,
        _ => usize::MAX,
    };
    let sort_order = ui::string(preferences, "sortOrder");
    let grouping = ui::string(preferences, "groupByPriority");
    for (name, pinned, done, limit) in [
        ("Pinned", true, false, usize::MAX),
        ("Todo", false, false, usize::MAX),
        ("Completed", false, true, completed),
    ] {
        let matches_tag =
            |record: &Record| tag.is_empty() || record.item.tag.as_deref() == Some(tag.as_str());
        let mut section: Vec<_> = records
            .iter()
            .filter(|record| {
                record.pinned == pinned
                    && (pinned || record.item.completed == done)
                    && matches_tag(record)
            })
            .collect();
        let group_by_priority = !matches!(
            (done, grouping),
            (_, "none") | (true, "group_todo") | (false, "group_completed")
        );
        section.sort_by(|a, b| {
            let (a, b) = (&a.item, &b.item);
            let priority = if group_by_priority {
                b.priority.cmp(&a.priority)
            } else {
                std::cmp::Ordering::Equal
            };
            priority
                .then_with(|| a.due_date.unwrap_or(0).cmp(&b.due_date.unwrap_or(0)))
                .then_with(|| match sort_order {
                    "title_ascending" => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
                    "title_descending" => b.title.to_lowercase().cmp(&a.title.to_lowercase()),
                    "creation_date_descending" => b.time_added.cmp(&a.time_added),
                    _ if done && limit == 3 => b.time_added.cmp(&a.time_added),
                    _ => a.time_added.cmp(&b.time_added),
                })
        });
        if menu && !section.is_empty() && limit > 0 {
            screen.menu_item(name, None);
        }
        let available = if menu {
            100_usize.saturating_sub(screen.children.len())
        } else {
            usize::MAX
        };
        for record in section.into_iter().take(limit.min(available)) {
            let item = &record.item;
            let toggle = screen.action(
                if item.completed { "Reopen" } else { "Complete" },
                Action::Toggle(record.clone()),
            );
            if menu {
                let label = format!(
                    "{} {}",
                    if item.completed { "[x]" } else { "[ ]" },
                    item.title
                );
                screen.menu_item(&label, Some(&toggle));
                continue;
            }
            let edit = screen.action("Edit Todo", Action::Edit(Some(record.clone())));
            let pin = screen.action(
                if pinned { "Unpin" } else { "Pin" },
                Action::Pin(record.clone()),
            );
            let delete = screen.action("Delete Todo", Action::Delete(record.clone()));
            let section_status = if pinned && item.completed {
                "Pinned / Completed"
            } else {
                name
            };
            let date = date_text(item);
            let priority = match item.priority {
                Some(3) => "High",
                Some(2) => "Medium",
                Some(1) => "Low",
                _ => "",
            };
            let subtitle = [
                section_status,
                item.tag.as_deref().unwrap_or_default(),
                &date,
                priority,
            ]
            .into_iter()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" / ");
            screen.row(&item.title, &subtitle, &[edit, toggle, pin, delete]);
        }
    }
    if menu {
        if screen.children.is_empty() {
            screen.menu_item("No Todos", None);
        }
        return screen.finish(state, "Todo List", "MenuBarExtra", json!({"title": title}));
    }
    screen.finish(state, "Manage Todo List", "List", props)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_legacy_and_current_backups() {
        let legacy = br#"[[{"title":"pinned","completed":true,"timeAdded":1}],[{"title":"open","completed":false,"timeAdded":2,"tag":"Work","dueDate":1735732800000,"priority":1},{"title":"done","completed":true,"timeAdded":3}]]"#;
        let backup = parse_backup(legacy).unwrap();
        assert_eq!(backup.pinned[0].title, "pinned");
        assert_eq!(backup.todo[0].tag.as_deref(), Some("Work"));
        assert_eq!(backup.completed[0].title, "done");
        assert_eq!(
            parse_backup(&serde_json::to_vec(&backup).unwrap()).unwrap(),
            backup
        );
        let records = from_backup(backup);
        assert_ne!(records[0].id, records[1].id);
        assert!(records[0].pinned && records[0].item.completed);
    }
}
