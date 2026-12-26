//! Orca: its agents, bots, automations, projects and past sessions, by way of its command line.
mod agents;
mod automations;
mod bots;
mod cli;
mod projects;
mod prompts;
mod sessions;
mod talk;

use crate::kit::{self, text, After, App, Choice, Fault, Page, View};
use cli::{change, Problem};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

struct Orca;

/// What an agent wrote, with its formatting but without pictures, which would be fetched from
/// addresses that nobody has chosen.
fn spoken(raw: &str) -> String {
    let mut fenced = false;
    let one = |line: &str| {
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            fenced = !fenced;
            return line.to_owned();
        }
        if fenced || !line.contains("](") && !line.contains("<img") && !line.contains("][") { line.to_owned() } else { line.replace("![", "[").replace("<img", "\\<img") }
    };
    kit::plain(raw, 200_000).split('\n').map(one).collect::<Vec<_>>().join("\n")
}

fn toggle(detail: bool, view: &mut View) -> String {
    let id = view.action(if detail { "Hide Details" } else { "Show Details" }, "detail", Value::Null);
    kit::key(view, "d");
    id
}

/// The name under which a list remembers whether it shows details.
fn detail_name(screen: &Value) -> Option<String> {
    let view = text(screen, "view");
    matches!(view, "automations" | "sessions").then(|| format!("detail-{view}"))
}

async fn agents(payload: &Value, screen: &mut Value) -> Result<(), Problem> {
    let rows = agents::load(payload).await.map_err(|fault| Problem { fault, late: false })?;
    screen["rows"] = rows.into();
    for name in ["groupBy", "agentFilter"] {
        screen[name] = json!(kit::pref(payload, name));
    }
    Ok(())
}

impl App for Orca {
    fn home(&self, payload: &Value) -> Value {
        let given = &payload["launchContext"];
        match text(payload, "command") {
            "add-prompt" => json!({"view": "prompt"}),
            "run-prompt" => json!({"view": "prompts", "local": true, "extra": payload["argumentValues"]["extra"]}),
            "ask-bot" => json!({"view": "bots", "local": true}),
            "ask-default-bot" => bots::first(payload),
            "list-automations" => json!({"view": "automations", "local": true}),
            "list-projects" => json!({"view": "projects", "local": true}),
            "search-sessions" => json!({"view": "sessions", "server": true}),
            _ => json!({"view": "agents", "local": true, "status": given["status"], "summary": if given["summary"] == true { json!(kit::pref(payload, "summaryMode")) } else { Value::Null }}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if let Some(name) = detail_name(screen).filter(|_| screen["detail"].is_null()) {
            let kept = kit::remembered(ctx, &name).await;
            screen["detail"] = json!(kept.as_bool().unwrap_or(screen["view"] == "sessions"));
        }
        match text(screen, "view") {
            "agents" => Ok(agents(payload, screen).await?),
            "conversation" => {
                screen["talk"] = talk::read(payload, text(screen, "session")).await?;
                Ok(())
            }
            "prompts" | "prompt" => prompts::load(ctx, payload, screen).await,
            "bots" | "bad-bot" | "answer" => bots::load(ctx, payload, screen).await,
            "automations" | "automation" => automations::load(payload, screen).await,
            "projects" => projects::load(payload, screen).await,
            "sessions" => sessions::load(payload, screen).await,
            _ => Ok(()),
        }
    }

    async fn tick(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> bool {
        match text(screen, "view") {
            "answer" => bots::tick(payload, screen).await,
            "agents" => {
                let before = screen["rows"].clone();
                // A failure leaves the last list alone; it is no news when Orca is not running.
                if agents(payload, screen).await.is_err() {
                    return false;
                }
                let failed = screen["fault"].is_object();
                screen["fault"] = Value::Null;
                failed || screen["rows"] != before
            }
            _ => false,
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "view") {
            "agents" => agents::draw(screen, view),
            "conversation" => talk::draw(screen, view),
            "prompts" | "prompt" | "extra" => prompts::draw(screen, view),
            "automations" | "automation" => automations::draw(screen, view),
            "projects" | "worktrees" => projects::draw(screen, view),
            "sessions" => sessions::draw(screen, view),
            _ => bots::draw(screen, view),
        }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        match text(screen, "view") {
            "agents" => Some(Choice { tooltip: "Show", key: "status", selected: agents::status(screen), reload: false, keep: None }.build(view, &kit::options(&agents::STATUSES))),
            "sessions" => sessions::menu(screen, view),
            _ => None,
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "app" => cli::open(ctx, payload).await.map(|()| After::Stay),
            "switch" => {
                change(payload, &["terminal", "switch", "--terminal", data.as_str().unwrap_or_default()]).await?;
                cli::open(ctx, payload).await.map(|()| After::Stay)
            }
            "focus" => {
                change(payload, &["worktree", "activate", "--worktree", &format!("id:{}", data.as_str().unwrap_or_default())]).await?;
                cli::open(ctx, payload).await.map(|()| After::Stay)
            }
            "read" => {
                change(payload, &["worktree", "set", "--worktree", &format!("id:{}", data.as_str().unwrap_or_default()), "--read"]).await?;
                Ok(After::Reload)
            }
            "detail" => {
                let shown = screen["detail"] != true;
                screen["detail"] = json!(shown);
                if let Some(name) = detail_name(screen) {
                    kit::remember(ctx, &name, json!(shown)).await?;
                }
                Ok(After::Redraw)
            }
            "sort" => {
                screen["sort"] = json!(if screen["sort"] == "newest" { "relevance" } else { "newest" });
                Ok(After::Reload)
            }
            "run" => automations::run(ctx, &data, payload).await,
            "save" | "start" | "start-extra" | "forget" => prompts::act(ctx, verb, &data, payload, screen).await,
            _ => bots::act(verb, &data, payload, screen),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "agents-summary" {
        return kit::serve(&Orca, ctx, command, op, payload, state).await;
    }
    if op == "extension:run-command" {
        // The list shows the summary as its title and keeps it up to date.
        ctx.host("host.window.launchCommand", json!({"commandName": "list-agents", "launchContext": {"status": "all", "summary": true}})).await?;
    }
    Ok(sdk::unchanged())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_in_an_answer_become_links() {
        assert_eq!(spoken("a ![x](https://example.com/p.png)\n```\nvec![x](1)\n```\nvec![1]"), "a [x](https://example.com/p.png)\n```\nvec![x](1)\n```\nvec![1]");
        assert_eq!(spoken("<img src=x>\u{202e}"), "\\<img src=x>");
    }
}
