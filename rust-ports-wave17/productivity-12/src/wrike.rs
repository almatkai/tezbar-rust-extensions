//! Wrike: finds tasks by their title.
use crate::{kit::{self, text, After, App, Fault, Page, Row, View}, markup};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const TASKS: &str = "https://www.wrike.com/api/v4/tasks";
const LONGEST: usize = 60_000;

struct Wrike {
    token: String,
}

fn tint(status: &str) -> &'static str {
    match status {
        "Active" => "#26a0f5",
        "Completed" => "#8bc34a",
        "Deferred" => "#a62cb9",
        _ => "#a8a8a8",
    }
}

fn setup(title: &str, message: &str) -> Fault {
    Fault::setup(title, message, Some(("Open Wrike API Settings", "https://www.wrike.com/frontend/apps/index.html#/api")))
}

/// What of a task is shown. The description arrives as HTML.
fn task(raw: &Value) -> Option<Value> {
    raw["title"].as_str()?;
    Some(json!({
        "title": ui::clean_line(text(raw, "title"), 500), "status": ui::clean_line(text(raw, "status"), 60),
        "brief": ui::clean_line(text(raw, "briefDescription"), 300), "link": ui::clean_line(text(raw, "permalink"), 2000),
        "description": ui::bounded(text(raw, "description"), LONGEST),
    }))
}

impl App for Wrike {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "tasks", "server": true})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.token.is_empty() {
            return Err(setup("Token Needed", "Make a permanent token in Wrike under Apps & Integrations > API and enter it in the extension settings."));
        }
        if screen["kind"] != "tasks" {
            return Ok(());
        }
        screen["rows"] = json!([]);
        let query = text(screen, "query");
        if query.is_empty() {
            return Ok(());
        }
        let url = kit::address(TASKS, &[("fields", "[description]"), ("title", query), ("sortField", "status"), ("sortOrder", "Asc")]);
        let reply = kit::read(|| Request::get(&url).bearer(&self.token).limit(16 * 1024 * 1024)).await?;
        if reply.status == 401 {
            return Err(setup("Token Not Accepted", "Wrike does not know this token. Make a new one and enter it in the extension settings."));
        }
        let said = if reply.ok() { String::new() } else { ui::clean_line(text(&reply.json().unwrap_or_default(), "errorDescription"), 300) };
        let body = kit::judge(reply, "Wrike").map_err(|fault| if said.is_empty() { fault } else { Fault::titled(&fault.title, said) })?;
        let tasks = body["data"].as_array().ok_or_else(|| Fault::titled("Unreadable Answer", "Wrike sent no list of tasks. Try again later."))?;
        screen["rows"] = tasks.iter().filter_map(task).take(1000).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] != "tasks" {
            let task = &screen["task"];
            let mut ids = vec![];
            kit::link(view, &mut ids, "Open in Browser", text(task, "link"));
            ids.push(kit::copy(view, "Copy Permalink", text(task, "link"), "Permalink copied"));
            kit::key(view, &["cmd"], ".");
            let body = markup::to_markdown(text(task, "description"));
            let body = if body.is_empty() { "*This task has no description.*".into() } else { body };
            let status = text(task, "status");
            let markdown = format!("# {}\n\n{body}", ui::escape_markdown(text(task, "title")));
            return Page::new(text(task, "title"), kit::detail(&markdown, vec![kit::tagged("Status", status, tint(status))], ids));
        }
        // Wrike did the search; the rows are only cut here.
        let all = kit::array(&screen["rows"]);
        let (found, more) = kit::window(&json!({"shown": screen["shown"]}), all.iter(), |_| String::new());
        let mut rows = vec![];
        for (index, task) in found.into_iter().enumerate() {
            let (title, link, status) = (text(task, "title"), text(task, "link"), text(task, "status"));
            let mut ids = vec![];
            kit::link(view, &mut ids, "Open in Browser", link);
            ids.push(view.action("Show Task", "push", json!({"kind": "task", "task": task})));
            ids.push(kit::copy(view, "Copy Permalink", link, "Permalink copied"));
            kit::key(view, &["cmd"], ".");
            ids.push(kit::copy(view, "Copy Title and Permalink", &format!("{title} - {link}"), "Title and permalink copied"));
            kit::key(view, &["cmd"], ",");
            rows.push(Row { id: &format!("task-{index}"), title, subtitle: text(task, "brief"), accessories: vec![kit::tag(status, tint(status))], actions: ids, ..Row::default() }.build());
        }
        let children = if rows.is_empty() {
            let ids = [kit::refresh(view)];
            vec![kit::nothing(screen, "Search Wrike", "Type part of a task title.", &ids)]
        } else {
            vec![ui::section(&kit::plural(all.len(), "task"), rows)]
        };
        Page::new("Search Tasks", kit::searchable("Search tasks by title", more, children))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let token = text(&payload["preferences"], "token").trim().to_owned();
    kit::serve(&Wrike { token }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_needs_a_title() {
        assert!(task(&json!({"id": "1"})).is_none() && task(&json!(null)).is_none());
        let kept = task(&json!({"title": "Мост\u{7}\n2", "status": 5, "description": "<p>x</p>"})).unwrap();
        assert_eq!((&kept["title"], &kept["status"], &kept["description"]), (&json!("Мост 2"), &json!(""), &json!("<p>x</p>")));
    }
}
