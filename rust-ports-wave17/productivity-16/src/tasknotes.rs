//! Tasks of the Obsidian plugin TaskNotes: search, agenda, a form and one typed line.
mod natural;
mod vault;

use crate::{dates, kit::{self, array, text, After, App, Fault, Page, Row, View}};
use chrono::{Days, Local};
use serde_json::{json, Value};
use std::path::Path;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use vault::{New, Setup, Vault};

/// The name under which the default vault is kept.
const DEFAULT: &str = "vault";

struct Tasks;

/// Files are read and written away from the threads that answer the app.
async fn aside<T: Send + 'static>(work: impl FnOnce() -> Result<T, Fault> + Send + 'static) -> Result<T, Fault> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The vault could not be read")?
}

fn link(vault: &str, bare: &str) -> String {
    format!("obsidian://open?vault={}&file={}", sdk::encode_component(vault), sdk::encode_component(bare))
}

/// The earlier one of the two days of a task.
fn agenda_day(task: &Value) -> &str {
    let (due, scheduled) = (text(task, "due"), text(task, "scheduled"));
    let early = !scheduled.is_empty() && (due.is_empty() || vault::sort_key(task, scheduled) < vault::sort_key(task, due));
    if early { scheduled } else { due }
}

/// The section of a day in the agenda.
fn section(day: &str, today: chrono::NaiveDate) -> &'static str {
    match vault::when(day).map(|at| at.date()) {
        Some(day) if day < today => "Overdue",
        Some(day) if day == today => "Today",
        Some(day) if Some(day) == today.checked_add_days(Days::new(1)) => "Tomorrow",
        _ => "Upcoming",
    }
}

fn agenda(tasks: Vec<Value>, today: chrono::NaiveDate) -> Vec<Value> {
    let mut tasks: Vec<Value> = tasks.into_iter().filter(|task| task["done"] == false && !agenda_day(task).is_empty()).collect();
    tasks.sort_by_cached_key(|task| vault::sort_key(task, agenda_day(task)));
    for task in &mut tasks {
        task["section"] = json!(section(agenda_day(task), today));
    }
    // A day that cannot be read comes last, so the sections stay together.
    tasks
}

fn all_tasks(tasks: Vec<Value>, completed: bool) -> Vec<Value> {
    let mut tasks: Vec<Value> = tasks.into_iter().filter(|task| completed || task["done"] == false).collect();
    tasks.sort_by_cached_key(|task| (task["done"] == true, vault::sort_key(task, text(task, "due"))));
    for task in &mut tasks {
        task["section"] = json!(if task["done"] == true { "Completed" } else { "Open" });
    }
    tasks
}

fn subtitle(task: &Value) -> String {
    let contexts: Vec<String> = array(&task["contexts"]).iter().filter_map(Value::as_str).map(|context| format!("@{context}")).collect();
    [text(task, "status"), text(task, "priority"), &contexts.join(" ")].iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(" / ")
}

fn row(task: &Value, screen: &Value, view: &mut View) -> Value {
    let (done, name, file) = (task["done"] == true, text(task, "vault"), text(task, "file"));
    let place = json!({"vault": name, "file": file, "title": task["title"], "done": !done});
    let actions = vec![
        view.action("Open in Obsidian", "obsidian", link(name, text(task, "bare"))),
        view.action(if done { "Reopen Task" } else { "Complete Task" }, "status", place.clone()),
        view.action("Open Markdown File", "file", place.clone()),
        view.action("Show in Folder", "reveal", place.clone()),
        kit::copy(view, "Copy Markdown Link", &format!("[[{}]]", text(task, "bare")), "Link copied"),
        kit::refresh(view),
        kit::danger(view, "Delete Task", "delete", place),
    ];
    kit::key(view, "backspace");
    let is_agenda = screen["kind"] == "agenda";
    let (due, scheduled) = (text(task, "due"), text(task, "scheduled"));
    let mut accessories = vec![];
    if is_agenda && !scheduled.is_empty() && agenda_day(task) == scheduled && due != scheduled {
        accessories.push(kit::tag(format!("Scheduled {scheduled}"), "blue"));
    } else if !due.is_empty() {
        accessories.push(kit::tag(format!("Due {due}"), "red"));
    }
    if screen["multiple"] == true {
        accessories.push(kit::tag(name, "secondaryText"));
    }
    let id = format!("{name}/{file}");
    Row { id: &id, title: text(task, "title"), subtitle: &subtitle(task), icon: kit::glyph(if done { "✅" } else { "○" }), accessories, actions }.build()
}

fn capital(raw: &str) -> String {
    let mut rest = raw.chars();
    rest.next().map(|first| first.to_uppercase().chain(rest).collect()).unwrap_or_default()
}

fn task_form(screen: &Value, view: &mut View) -> Page {
    let mut fields = vec![];
    if screen["multiple"] == true {
        fields.push(kit::field("Dropdown", "vaultName", "Vault", screen, screen["vaults"][0][0].clone(), json!({"options": screen["vaults"]})));
    }
    let (open, done) = (text(screen, "open"), text(screen, "completed"));
    let mut statuses = vec![json!(["", "TaskNotes Default"])];
    for (value, title) in [(open, capital(open)), ("in-progress", "In Progress".into()), (done, capital(done))] {
        if statuses.iter().all(|known| known[0] != value) {
            statuses.push(json!([value, title]));
        }
    }
    let priorities = json!([["", "None"], ["normal", "Normal"], ["highest", "Highest"], ["high", "High"], ["medium", "Medium"], ["low", "Low"], ["lowest", "Lowest"]]);
    let day = json!({"type": "date", "placeholder": "2027-01-31, tomorrow or friday"});
    fields.extend([
        kit::input("title", "Title", screen, "", "What is to be done?"),
        kit::field("TextArea", "details", "Details", screen, json!(""), json!({"placeholder": "Notes in Markdown, if you like"})),
        kit::field("Dropdown", "status", "Status", screen, json!(""), json!({"options": statuses})),
        kit::field("Dropdown", "priority", "Priority", screen, json!(""), json!({"options": priorities})),
        kit::field("DatePicker", "due", "Due", screen, Value::Null, day.clone()),
        kit::field("DatePicker", "scheduled", "Scheduled", screen, Value::Null, day),
        kit::input("contexts", "Contexts", screen, "", "work, home, errands"),
        kit::input("projects", "Projects", screen, "", "website, client launch"),
        kit::input("tags", "Tags", screen, "", "work, urgent"),
    ]);
    Page::new("Create Task", kit::form(fields, vec![view.submit("Create Task", "create", Value::Null)]))
}

impl App for Tasks {
    fn home(&self, payload: &Value) -> Value {
        match text(payload, "command") {
            "switch-default-vault" => json!({"kind": "vaults", "local": true}),
            "show-agenda" => json!({"kind": "agenda", "local": true}),
            "create-task" => json!({"kind": "create"}),
            _ => json!({"kind": "search", "local": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if kind == "made" {
            return Ok(());
        }
        let setup = Setup::new(payload)?;
        screen["multiple"] = json!(setup.multiple);
        if kind == "vaults" || kind == "create" {
            (screen["open"], screen["completed"]) = (json!(setup.open), json!(setup.done));
            let vaults = aside(move || Ok(setup.vaults()?.into_iter().map(|vault| (vault.name, vault.path.to_string_lossy().into_owned())).collect::<Vec<_>>())).await?;
            let kept = kit::remembered(ctx, DEFAULT).await.unwrap_or_default().to_lowercase();
            let is_default = |name: &str| name.to_lowercase() == kept || (kept.is_empty() && vaults.len() == 1);
            let mut rows: Vec<Value> = vaults.iter().map(|(name, path)| json!({"name": name, "path": path, "default": is_default(name)})).collect();
            rows.sort_by_key(|row| row["default"] != true);
            screen["vaults"] = rows.iter().map(|row| json!([row["name"], row["name"]])).collect();
            screen["rows"] = Value::Array(rows);
            return Ok(());
        }
        let completed = payload["preferences"]["showCompletedTasks"] != false;
        let rows = aside(move || {
            let mut tasks = vec![];
            for vault in setup.vaults()? {
                tasks.extend(vault.tasks()?);
            }
            Ok(if kind == "agenda" { agenda(tasks, vault::today()) } else { all_tasks(tasks, completed) })
        });
        let rows = rows.await?;
        screen["sections"] = vault::sections(&rows);
        screen["rows"] = Value::Array(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "create" => return task_form(screen, view),
            "made" => {
                let place = json!({"vault": screen["vault"], "file": screen["file"]});
                let actions = vec![
                    view.action("Open in Obsidian", "obsidian", link(text(screen, "vault"), text(screen, "bare"))),
                    view.action("Create Another Task", "back", Value::Null),
                    view.action("Show in Folder", "reveal", place),
                ];
                let markdown = format!("# Task created\n\n{}", kit::prose(text(screen, "title")));
                let facts = [kit::fact("Note", text(screen, "file")), kit::fact("Vault", text(screen, "vault")), kit::fact("Due", text(screen, "due")), kit::fact("Scheduled", text(screen, "scheduled"))];
                return Page::new("Task Created", kit::detail(&markdown, &facts, actions));
            }
            "vaults" => {
                let again = kit::refresh(view);
                let (vaults, more) = kit::matching(screen, |row| format!("{} {}", text(row, "name"), text(row, "path")));
                let rows = vaults.into_iter().map(|row| {
                    let (name, chosen) = (text(row, "name"), row["default"] == true);
                    let actions = vec![view.action("Set as Default Vault", "default", name), again.clone()];
                    Row { id: name, title: name, subtitle: text(row, "path"), icon: kit::glyph(if chosen { "✅" } else { "○" }), accessories: vec![kit::note(if chosen { "Default" } else { "" })], actions }.build()
                });
                let rows = kit::rows_or(rows.collect(), "No Vaults Found", "No vault has this name.", std::slice::from_ref(&again));
                return Page::new("Switch Default Vault", kit::list(rows, kit::searched("Search vaults", screen, more)));
            }
            _ => {}
        }
        let is_agenda = screen["kind"] == "agenda";
        let (tasks, more) = kit::matching(screen, |task| format!("{} {}", text(task, "title"), subtitle(task)));
        let mut sections: Vec<(&str, Vec<Value>)> = vec![];
        for task in tasks {
            let (name, row) = (text(task, "section"), row(task, screen, view));
            match sections.last_mut() {
                Some((last, rows)) if *last == name => rows.push(row),
                _ => sections.push((name, vec![row])),
            }
        }
        let children: Vec<Value> = sections
            .into_iter()
            .map(|(name, rows)| {
                let mut section = ui::section(name, rows);
                section["props"]["subtitle"] = json!(kit::id(&screen["sections"][name]));
                section
            })
            .collect();
        let children = if children.is_empty() {
            let (title, message) = match (array(&screen["rows"]).is_empty(), is_agenda) {
                (false, _) => ("Nothing Found", "No task holds all of these words."),
                (_, true) => ("Nothing on the Agenda", "Open tasks with a due or a scheduled day appear here."),
                _ => ("No Tasks Found", "Check the folder in the extension settings, and that your notes have the tag or property which TaskNotes uses for tasks."),
            };
            let actions = [view.action("Open Settings", "settings", Value::Null), kit::refresh(view)];
            kit::rows_or(vec![], title, message, &actions)
        } else {
            children
        };
        let (title, hint) = if is_agenda { ("Agenda", "Search the agenda") } else { ("Tasks", "Search tasks") };
        Page::new(title, kit::list(children, kit::searched(hint, screen, more)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "obsidian" => {
                ui::checked(sdk::open(ctx, data.as_str().unwrap_or_default()).await?, "Obsidian could not be opened")?;
                return Ok(After::Stay);
            }
            "default" => {
                kit::remember(ctx, DEFAULT, data.clone()).await?;
                return Ok(After::Changed("Default vault updated".into(), kit::line(data.as_str().unwrap_or_default())));
            }
            "create" => return create(payload, screen).await,
            _ => {}
        }
        let setup = Setup::new(payload)?;
        let (vault, file, title) = (text(&data, "vault").to_owned(), text(&data, "file").to_owned(), text(&data, "title").to_owned());
        let find = move |setup: &Setup| -> Result<(Vault, String), Fault> { Ok((setup.named(&vault)?, file)) };
        match verb {
            "file" | "reveal" => {
                let path = aside(move || {
                    let (vault, file) = find(&setup)?;
                    vault.note(&file)
                });
                let path = path.await?.to_string_lossy().into_owned();
                let reply = if verb == "file" { ctx.host("host.shell.open", json!({"target": path})).await? } else { ctx.host("host.shell.reveal", json!({"path": path})).await? };
                ui::checked(reply, "The note could not be opened")?;
                Ok(After::Stay)
            }
            "status" => {
                let done = data["done"] == true;
                aside(move || {
                    let (vault, file) = find(&setup)?;
                    vault.finish(&file, done, Local::now().fixed_offset())
                })
                .await?;
                Ok(After::Changed(if done { "Task completed" } else { "Task reopened" }.into(), title))
            }
            "delete" => {
                if !kit::confirm(ctx, "Move this task to the trash?", &format!("{title}\n{}", text(&data, "file")), "Move to Trash").await? {
                    return Ok(After::Stay);
                }
                let folder = ctx.paths.data_dir.clone();
                aside(move || {
                    let (vault, file) = find(&setup)?;
                    discard(&vault.note(&file)?, &folder)
                })
                .await?;
                Ok(After::Changed("Task moved to the trash".into(), title))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

/// Tests have a trash of their own.
#[cfg(feature = "fixture-network")]
fn discard(path: &Path, data: &Path) -> Result<(), Fault> {
    let trash = data.join("fixture-trash");
    std::fs::create_dir_all(&trash).map_err(|error| error.to_string())?;
    Ok(std::fs::rename(path, trash.join(path.file_name().unwrap_or_default())).map_err(|error| error.to_string())?)
}

#[cfg(not(feature = "fixture-network"))]
fn discard(path: &Path, _data: &Path) -> Result<(), Fault> {
    #[allow(unused_mut)]
    let mut trash = trash::TrashContext::default();
    #[cfg(target_os = "macos")]
    {
        // The other way asks for permission to control the Finder.
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        trash.set_delete_method(DeleteMethod::NsFileManager);
    }
    trash.delete(path).map_err(|_| "The note could not be moved to the trash. Another program may be using it.".into())
}

async fn create(payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    let setup = Setup::new(payload)?;
    kit::typed(screen, payload);
    let entry = |name: &str| kit::entry(payload, name).to_owned();
    let mut errors = vec![];
    if entry("title").is_empty() {
        errors.push(("title".to_owned(), "A title is needed".to_owned()));
    }
    let now = dates::now();
    let mut day = |name: &str| {
        let raw = entry(name);
        let day = dates::day(&raw, now);
        if day.is_none() && !raw.is_empty() {
            errors.push((name.to_owned(), "Write the day as 2027-01-31, or as tomorrow or friday".to_owned()));
        }
        day
    };
    let (due, scheduled) = (day("due"), day("scheduled"));
    kit::check(screen, errors)?;
    let list = |name: &str| vault::parts(kit::entry(payload, name));
    let new = New {
        title: entry("title"),
        details: kit::plain(kit::entry(payload, "details"), kit::MAX_TEXT),
        status: entry("status"),
        priority: entry("priority"),
        due,
        scheduled,
        contexts: list("contexts"),
        projects: list("projects"),
        tags: list("tags"),
    };
    let vault = entry("vaultName");
    let mut made = aside(move || setup.named(&vault)?.create(&new, Local::now().fixed_offset())).await?;
    // The form below is empty again when the user comes back to it.
    kit::reset(screen);
    made["kind"] = json!("made");
    Ok(After::Push(made))
}

/// Writes the typed line as a task and says its title.
async fn quick_add(ctx: &ExtensionContext, payload: &Value) -> Result<String, Fault> {
    let line = kit::plain(text(&payload["argumentValues"], "text"), 20_000);
    if line.trim().is_empty() {
        return Err(Fault::titled("Nothing to Add", "Type the task behind the command."));
    }
    let setup = Setup::new(payload)?;
    let vault = if setup.multiple { kit::remembered(ctx, DEFAULT).await.unwrap_or_default() } else { String::new() };
    let made = aside(move || {
        let vault = setup.named(&vault)?;
        let found = natural::parse(&line, dates::now(), vault.settings.scheduled_first);
        let new = New { title: found.title, details: found.details, status: String::new(), priority: found.priority, due: found.due, scheduled: found.scheduled, contexts: found.contexts, projects: found.projects, tags: found.tags };
        vault.create(&new, Local::now().fixed_offset())
    });
    Ok(text(&made.await?, "title").to_owned())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "quick-add-task" {
        return kit::serve(&Tasks, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    Ok(match quick_add(ctx, payload).await {
        Ok(title) => ui::hud(&format!("Created task: {title}")),
        Err(fault) => ui::toast(&fault.title, &fault.message, false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(title: &str, done: bool, due: &str, scheduled: &str) -> Value {
        json!({"title": title, "done": done, "due": due, "scheduled": scheduled})
    }

    fn titles(tasks: &[Value]) -> Vec<(&str, &str)> {
        tasks.iter().map(|task| (text(task, "section"), text(task, "title"))).collect()
    }

    #[test]
    fn the_agenda_has_four_sections() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 3, 4).unwrap();
        let tasks = vec![
            task("later", false, "2026-03-09", ""),
            task("b", false, "2026-03-04T18:00", ""),
            task("a", false, "2026-03-10", "2026-03-04"),
            task("done", true, "2026-03-04", ""),
            task("old", false, "2026-03-01", "2026-03-20"),
            task("next", false, "", "2026-03-05"),
            task("odd", false, "soon", ""),
            task("no day", false, "", ""),
        ];
        let sorted = agenda(tasks, today);
        assert_eq!(titles(&sorted), [("Overdue", "old"), ("Today", "a"), ("Today", "b"), ("Tomorrow", "next"), ("Upcoming", "later"), ("Upcoming", "odd")]);
    }

    #[test]
    fn open_tasks_come_first() {
        let tasks = || vec![task("я", false, "", ""), task("done", true, "2026-01-01", ""), task("B", false, "", ""), task("due", false, "2026-05-01", "")];
        assert_eq!(titles(&all_tasks(tasks(), true)), [("Open", "due"), ("Open", "B"), ("Open", "я"), ("Completed", "done")]);
        assert_eq!(all_tasks(tasks(), false).len(), 3);
    }

    #[test]
    fn links_are_encoded() {
        assert_eq!(link("My & Vault", "a/б#1"), "obsidian://open?vault=My%20%26%20Vault&file=a%2F%D0%B1%231");
        assert_eq!(subtitle(&json!({"status": "open", "priority": "", "contexts": ["a", "b"]})), "open / @a @b");
    }
}
