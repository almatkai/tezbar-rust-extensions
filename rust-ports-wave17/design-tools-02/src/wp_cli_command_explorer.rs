//! WP-CLI commands: a list to browse, with pages that explain each command and texts to copy.
use crate::{
    files::{self, Public},
    kit::{self, text, App, Fault, View, UPSTREAM},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

fn parse(raw: &str) -> Vec<Value> {
    let known = |command: &Value| !text(command, "command").is_empty();
    match serde_json::from_str(raw) {
        Ok(Value::Array(commands)) => commands.into_iter().filter(known).collect(),
        _ => vec![],
    }
}

async fn commands(ctx: &ExtensionContext) -> Result<Vec<Value>, Fault> {
    let source = Public {
        name: "wpcli-commands.json".into(),
        url: format!("{UPSTREAM}/wp-cli-command-explorer/src/wpcli-commands.json"),
        limit: 1 << 20,
        good: |raw| !parse(raw).is_empty(),
    };
    Ok(parse(&files::public(&ctx.paths.data_dir, &source).await?))
}

/// The command a page is about: the whole command, or one of its subcommands.
struct Topic<'a> {
    name: String,
    about: &'a str,
    url: &'a str,
}

fn topic<'a>(command: &'a Value, sub: &'a Value) -> Topic<'a> {
    let (parent, url) = (text(command, "command"), text(command, "url"));
    match text(sub, "name") {
        "" => Topic { name: parent.into(), about: text(command, "description"), url },
        name => Topic { name: format!("{parent} {name}"), about: text(sub, "description"), url },
    }
}

fn page(command: &Value, sub: &Value, view: &mut View) -> (String, Value) {
    let Topic { name, about, url } = topic(command, sub);
    let mut markdown = format!("# {}\n\n{}\n\n", ui::escape_markdown(&name), ui::escape_markdown(about));
    if sub.is_object() {
        let parent = topic(command, &Value::Null);
        markdown.push_str(&format!("**Belongs to:** {} – {}\n\n", ui::escape_markdown(&parent.name), ui::escape_markdown(parent.about)));
    }
    markdown.push_str(&format!("## Usage\n\n```bash\n# Run it\n{name}\n\n# Read its help\n{name} --help\n\n# The general form\n{name} [arguments] [--option=value]\n```\n\n"));
    let subs = kit::array(&command["subcommands"]);
    if !sub.is_object() && !subs.is_empty() {
        markdown.push_str(&format!("## {}\n\n", kit::plural(subs.len(), "Subcommand")));
        for sub in subs {
            markdown.push_str(&format!("- **{}**: {}\n", ui::escape_markdown(text(sub, "name")), ui::escape_markdown(text(sub, "description"))));
        }
        markdown.push('\n');
    }
    markdown.push_str(&format!("Every argument and option is described in the {}.", kit::md_link("WP-CLI documentation", url)));
    let mut ids = vec![];
    for (title, copied) in [
        ("Copy Command", name.clone()),
        ("Copy with Help Flag", format!("{name} --help")),
        ("Copy Example Code", format!("# {about}\n{name}")),
        ("Copy Usage Examples", format!("# {about}\n# Basic usage\n{name}\n\n# Get help\n{name} --help")),
    ] {
        ids.push(kit::copy(view, title, &copied, "Copied to Clipboard"));
    }
    ids.push(view.action("Open Documentation", "open", url));
    (name, kit::detail(&markdown, vec![], ids))
}

/// A row for `command` that leads to `screen`.
fn row(id: String, topic: &Topic, icon: &str, extra: String, lead: (&str, Value), view: &mut View) -> Value {
    let ids = vec![
        view.action(lead.0, "push", lead.1),
        kit::copy(view, "Copy Command", &topic.name, "Copied to Clipboard"),
        view.action("Open Documentation", "open", topic.url),
    ];
    kit::row(&id, &topic.name, topic.about, kit::icon(icon, "PrimaryText"), &[extra], ids)
}

struct Explorer;

impl App for Explorer {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"kind": "commands"})
    }

    /// Pushed screens carry their command, so only the first one reads the file.
    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "commands" {
            screen["commands"] = Value::Array(commands(ctx).await?);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let command = &screen["command"];
        let subs = kit::array(&command["subcommands"]);
        match text(screen, "kind") {
            "page" => page(command, &screen["sub"], view),
            "subcommands" => {
                let name = text(command, "command");
                let show = |sub: &Value| ("Show Details", json!({"kind": "page", "command": command, "sub": sub}));
                let parent = row("parent".into(), &topic(command, &Value::Null), "terminal", String::new(), show(&Value::Null), view);
                let rows = subs.iter().enumerate().map(|(index, sub)| {
                    let slim = json!({"command": command["command"], "description": command["description"], "url": command["url"]});
                    let lead = ("Show Details", json!({"kind": "page", "command": slim, "sub": sub}));
                    row(index.to_string(), &topic(command, sub), "terminal", String::new(), lead, view)
                });
                let rows = ui::section("Subcommands", rows.collect());
                (name.into(), ui::node("List", json!({"searchBarPlaceholder": format!("Search {name} subcommands...")}), vec![parent, rows]))
            }
            _ => {
                let rows = kit::array(&screen["commands"]).iter().enumerate().map(|(index, command)| {
                    let subs = kit::array(&command["subcommands"]).len();
                    let (icon, extra, lead, kind) = match subs {
                        0 => ("terminal", String::new(), "Show Details", "page"),
                        _ => ("folder", kit::plural(subs, "subcommand"), "Show Subcommands", "subcommands"),
                    };
                    row(index.to_string(), &topic(command, &Value::Null), icon, extra, (lead, json!({"kind": kind, "command": command})), view)
                });
                let rows = rows.collect();
                ("WP-CLI Commands".into(), ui::node("List", json!({"searchBarPlaceholder": "Search WP-CLI commands..."}), rows))
            }
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Explorer, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_named_commands_are_kept() {
        assert_eq!(parse(r#"[{"command":"wp a"},{"command":""},5,{}]"#).len(), 1);
        for broken in ["", "{}", "[]", "<html>", "null"] {
            assert!(parse(broken).is_empty(), "{broken}");
        }
    }

    #[test]
    fn subcommands_have_whole_names() {
        let command = json!({"command": "wp cache", "description": "Cache.", "url": "https://e.org"});
        assert_eq!(topic(&command, &Value::Null).name, "wp cache");
        let sub = json!({"name": "add", "description": "Adds."});
        let found = topic(&command, &sub);
        assert_eq!((found.name.as_str(), found.about, found.url), ("wp cache add", "Adds.", "https://e.org"));
    }
}
