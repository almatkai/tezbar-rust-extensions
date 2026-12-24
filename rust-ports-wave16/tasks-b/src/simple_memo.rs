//! Memos kept on this computer.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use crate::time;
use chrono::{Local, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "memos";
const LONGEST: usize = 1_000_000;

struct Memos<'a> {
    command: &'a str,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "quick-memo" {
        return if op == "extension:run-command" { quick(ctx, payload).await } else { Ok(sdk::unchanged()) };
    }
    kit::serve(&Memos { command }, ctx, op, payload, state).await
}

/// Puts a memo at the top: a new one, or the one called `id` with new text.
async fn save(ctx: &ExtensionContext, id: &str, title: &str, content: &str) -> Result<(), String> {
    let (id, title, content) = (id.to_owned(), ui::clean_line(title, 500), content.to_owned());
    let fresh = kit::new_id()?;
    kit::change(ctx, STORE, move |rows| {
        let now = time::iso(Utc::now());
        let mut memo = match rows.iter().position(|row| row["id"] == id.as_str()) {
            Some(index) => rows.remove(index),
            None if id.is_empty() => json!({"id": fresh, "createdAt": now}),
            None => return Err("This memo was deleted".into()),
        };
        memo["title"] = json!(title);
        memo["content"] = json!(content);
        memo["updatedAt"] = json!(now);
        rows.insert(0, memo);
        Ok(())
    })
    .await
}

/// The day and the first twenty characters.
fn quick_title(day: &str, content: &str) -> String {
    let line = ui::clean_line(content, 400);
    let mut start: String = line.chars().take(20).collect();
    if line.chars().count() > 20 {
        start.push('…');
    }
    format!("{day} - {start}")
}

async fn quick(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let content = text(&payload["argumentValues"], "content").trim();
    if content.is_empty() {
        return Err("Type the text of the memo after the command".into());
    }
    let title = quick_title(&Local::now().format("%Y-%m-%d").to_string(), content);
    save(ctx, "", &title, &ui::bounded(content, LONGEST)).await?;
    Ok(sdk::no_view("Memo saved"))
}

impl App for Memos<'_> {
    fn home(&self, _: &Value) -> Value {
        match self.command {
            "create-memo" => json!({"kind": "form"}),
            _ => json!({"kind": "list", "local": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "form" && screen["id"].is_null() {
            return Ok(());
        }
        let rows = kit::saved(ctx, STORE).await?;
        if screen["kind"] == "list" {
            screen["rows"] = json!(rows);
        } else {
            let memo = kit::found(&rows, text(screen, "id"));
            screen["item"] = memo.cloned().ok_or_else(|| Fault::titled("Memo Not Found", "It was deleted."))?;
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let memo = &screen["item"];
        match text(screen, "kind") {
            "form" => {
                let send = view.submit("Save Memo", "save", Value::Null);
                let fields = vec![
                    kit::field("TextField", "title", "Title", screen, json!(text(memo, "title")), json!({"required": true, "placeholder": "What it is about"})),
                    kit::field("TextArea", "content", "Content", screen, json!(text(memo, "content")), json!({"placeholder": "Markdown works here"})),
                ];
                Page::new(if memo.is_null() { "New Memo" } else { "Edit Memo" }, kit::form(fields, vec![send]))
            }
            "memo" => {
                let actions = memo_actions(view, memo, false);
                let facts = [("Created", kit::stamp(text(memo, "createdAt"))), ("Changed", kit::stamp(text(memo, "updatedAt")))];
                Page::new(text(memo, "title"), kit::detail(text(memo, "content"), &facts, actions))
            }
            _ => self.list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let id = data.as_str().unwrap_or_default().to_owned();
        match verb {
            "save" => {
                kit::typed(screen, payload);
                let (title, content) = (kit::entry(payload, "title"), text(&payload["formValues"], "content"));
                if title.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("title", "Enter a title".into())]));
                }
                save(ctx, text(&screen["item"], "id"), title, &ui::bounded(content, LONGEST)).await?;
                Ok(if self.command == "create-memo" {
                    After::Finished(json!({"title": "Memo Saved", "message": ui::clean_line(title, 300)}))
                } else {
                    After::Done("Memo Saved".into(), ui::clean_line(title, 100))
                })
            }
            "delete" => {
                if !kit::confirm(ctx, "Delete this memo?", "It cannot be brought back.", "Delete").await? {
                    return Ok(After::Stay);
                }
                kit::change(ctx, STORE, move |rows| {
                    rows.retain(|row| row["id"] != id.as_str());
                    Ok(())
                })
                .await?;
                let said = "Memo Deleted".to_owned();
                Ok(if screen["kind"] == "list" { After::Changed(said, String::new()) } else { After::Done(said, String::new()) })
            }
            "delete-all" => {
                let count = kit::array(&screen["rows"]).len();
                let message = format!("{} will be deleted. They cannot be brought back.", kit::count(count, "memo"));
                if !kit::confirm(ctx, "Delete all memos?", &message, "Delete All").await? {
                    return Ok(After::Stay);
                }
                kit::change(ctx, STORE, |rows| {
                    rows.clear();
                    Ok(())
                })
                .await?;
                Ok(After::Changed("All Memos Deleted".into(), String::new()))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

fn memo_actions(view: &mut View, memo: &Value, listed: bool) -> Vec<String> {
    let id = text(memo, "id");
    let mut actions = vec![];
    if listed {
        actions.push(view.action("Open Memo", "push", json!({"kind": "memo", "id": id})));
    }
    actions.push(kit::copy(view, "Copy Memo", text(memo, "content"), "Memo copied"));
    actions.push(view.action("Edit Memo", "push", json!({"kind": "form", "id": id})));
    kit::key(view, "e");
    actions.push(kit::danger(view, "Delete Memo", "delete", json!(id)));
    actions
}

impl Memos<'_> {
    fn list(&self, screen: &Value, view: &mut View) -> Page {
        let (memos, more) = kit::matching(screen, |memo| format!("{} {}", text(memo, "title"), text(memo, "content")));
        let create = view.action("New Memo", "push", json!({"kind": "form"}));
        kit::key(view, "n");
        let all = kit::danger(view, "Delete All Memos", "delete-all", Value::Null);
        let mut rows = vec![];
        for memo in memos {
            let mut actions = memo_actions(view, memo, true);
            actions.extend([create.clone(), all.clone()]);
            let mut item = Row {
                id: text(memo, "id"),
                title: text(memo, "title"),
                icon: kit::icon("text", "secondarytext"),
                accessories: vec![kit::note(time::ago(text(memo, "updatedAt")))],
                actions,
                ..Row::default()
            }
            .build();
            kit::aside(&mut item, &ui::bounded(text(memo, "content"), 8_000), &[("Changed", kit::stamp(text(memo, "updatedAt")))]);
            rows.push(item);
        }
        let empty = kit::array(&screen["rows"]).is_empty();
        let (title, message) = if empty { ("No Memos Yet", "Write the first one.") } else { ("No Memo Found", "Try other words.") };
        let mut props = kit::local("Search titles and text", more);
        props["isShowingDetail"] = json!(!rows.is_empty());
        Page::new("Memos", kit::list(kit::rows_or(rows, title, message, &[create]), props))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quick_memo_is_named_after_its_start() {
        assert_eq!(quick_title("2026-05-24", "купить\nхлеб"), "2026-05-24 - купить хлеб");
        assert_eq!(quick_title("2026-05-24", &"😀".repeat(30)), format!("2026-05-24 - {}…", "😀".repeat(20)));
    }
}
