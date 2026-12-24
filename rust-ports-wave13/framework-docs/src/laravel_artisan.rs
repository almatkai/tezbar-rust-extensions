//! Laravel Artisan: console commands per Laravel version, from the public artisan-api data files.
use crate::docs::{self, Listing, Step};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const DATA: &str = "https://raw.githubusercontent.com/KevinBatdorf/artisan-api/main/lib/data";
const SITE: &str = "https://laravel.com/docs/artisan";

/// Quoted names like "13.x" in the index file, newest first as written there.
fn versions(index: &str) -> Vec<Value> {
    let mut seen = HashSet::new();
    index
        .split('"')
        .filter(|text| {
            text.strip_suffix(".x")
                .is_some_and(|n| (1..=3).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .filter(|text| seen.insert(text.to_string()))
        .map(Value::from)
        .collect()
}

fn joined(value: &Value) -> String {
    match value {
        Value::Array(parts) => parts.iter().map(joined).collect::<Vec<_>>().join(", "),
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Drops internal commands (leading underscore) and the repeats the files contain.
fn commands(data: &Value) -> Vec<Value> {
    let mut seen = HashSet::new();
    docs::list(data)
        .iter()
        .filter(|c| {
            let name = ui::text(c, "name");
            !name.is_empty() && !name.starts_with('_') && seen.insert(name.to_owned())
        })
        .map(|c| {
            let details: Vec<&str> = docs::list(&c["options"])
                .iter()
                .chain(docs::list(&c["arguments"]))
                .flat_map(|part| [ui::text(part, "name"), ui::text(part, "description")])
                .collect();
            json!({
                "title": ui::clean_line(ui::text(c, "name"), 200),
                "subtitle": ui::clean_line(ui::text(c, "description"), 1000),
                "keywords": joined(&c["aliases"]),
                "text": details.join(" "),
                "synopsis": ui::clean_line(ui::text(c, "synopsis"), 4000),
                "options": c["options"],
                "arguments": c["arguments"],
            })
        })
        .collect()
}

fn code(text: &str) -> String {
    text.replace('`', "'")
}

fn describe(command: &Value) -> String {
    let mut out = format!(
        "# {}\n\n{}\n\n```bash\nphp artisan {}\n```\n",
        ui::escape_markdown(ui::text(command, "title")),
        ui::escape_markdown(ui::text(command, "subtitle")),
        code(ui::text(command, "synopsis")),
    );
    let mut part = |heading: &str, rows: Vec<(String, String, &str)>| {
        if rows.is_empty() {
            return;
        }
        out.push_str(&format!("\n## {heading}\n"));
        for (name, note, about) in rows {
            out.push_str(&format!("\n- `{}` ({}) ", code(&name), ui::escape_markdown(&note)));
            out.push_str(&ui::escape_markdown(&ui::clean_line(about, 1000)));
        }
        out.push('\n');
    };
    let arguments = docs::list(&command["arguments"]).iter().map(|a| {
        let default = joined(&a["default"]);
        let mut note = if a["required"] == true { "required" } else { "optional" }.to_owned();
        if !default.is_empty() {
            note.push_str(&format!(", default: {default}"));
        }
        (ui::text(a, "name").to_owned(), note, ui::text(a, "description"))
    });
    part("Arguments", arguments.collect());
    let options = docs::list(&command["options"]).iter().map(|o| {
        let note = match (o["value_required"] == true, o["value_optional"] == true) {
            (true, _) => "needs a value",
            (_, true) => "value optional",
            _ => "no value",
        };
        (format!("--{}", ui::text(o, "name")), note.to_owned(), ui::text(o, "description"))
    });
    part("Options", options.collect());
    let aliases = ui::text(command, "keywords");
    if !aliases.is_empty() {
        out.push_str(&format!("\nAlso available as {}\n", ui::escape_markdown(aliases)));
    }
    ui::bounded(&out, 20_000)
}

async fn load_versions(ctx: &ExtensionContext, force: bool) -> Result<docs::Loaded, String> {
    docs::cached(ctx, "versions", force, async {
        let found = versions(&docs::get(&format!("{DATA}/index.ts"), 256 * 1024).await?);
        if found.is_empty() {
            return Err("The list of Laravel versions has changed and could not be read".into());
        }
        Ok(found)
    })
    .await
}

async fn load_commands(ctx: &ExtensionContext, version: &str, force: bool) -> Result<docs::Loaded, String> {
    let store = format!("commands-{}", version.trim_end_matches(".x"));
    docs::cached(ctx, &store, force, async {
        let found = commands(&docs::get_json(&format!("{DATA}/{version}.json"), 8 * 1024 * 1024).await?);
        if found.is_empty() {
            return Err(format!("No commands were found for Laravel {version}"));
        }
        Ok(found)
    })
    .await
}

/// Asks Tezbar AI once and keeps the answer on the screen until the user retries.
async fn show_answer(ctx: &ExtensionContext, state: &mut Value, force: bool) -> Value {
    let name = ui::text(&state["screen"], "name").to_owned();
    if force || !state["screen"]["answer"].is_string() {
        let prompt = ui::text(&state["screen"], "prompt");
        let reply = ctx.host("host.ai.ask", json!({"prompt": prompt, "options": {"stream": false}})).await;
        let answer = reply.ok().and_then(|r| r.as_str().map(|text| ui::bounded(text.trim(), 96_000)));
        // Answers may not load pictures from the web.
        state["screen"]["answer"] = answer.filter(|a| !a.is_empty()).map(|a| a.replace("![", "[")).into();
    }
    let mut view = ui::View::default();
    let mut actions = vec![];
    let text = match state["screen"]["answer"].as_str() {
        Some(answer) => {
            actions.push(view.action("Copy Answer", "copy", answer));
            actions.push(view.action("Ask Again", "refresh", Value::Null));
            format!("# {}\n\n{answer}", ui::escape_markdown(&name))
        }
        None => {
            actions.push(view.action("Try Again", "refresh", Value::Null));
            actions.push(view.action("Open Settings", "settings", Value::Null));
            "# Tezbar AI did not answer\n\nCheck that an AI provider is set up in the AI settings, then try again.".into()
        }
    };
    docs::show_page(view, state, "Ask AI", &text, actions, vec![])
}

async fn show(ctx: &ExtensionContext, state: &mut Value, force: bool) -> Value {
    if state["screen"].is_object() {
        return show_answer(ctx, state, force).await;
    }
    let mut listing = Listing {
        title: "Laravel Artisan",
        placeholder: "Search for a command",
        nothing: "No commands",
        ..Listing::default()
    };
    let known = match load_versions(ctx, force).await {
        Ok(known) => known,
        Err(reason) => return docs::show_failure(ui::View::default(), state, listing, &reason, SITE),
    };
    let names: Vec<&str> = docs::list(&known.data).iter().filter_map(Value::as_str).collect();
    if !state["version"].is_string() {
        state["version"] = docs::remembered(ctx, "version").await.into();
    }
    let wanted = ui::text(state, "version");
    let version = names.iter().find(|n| **n == wanted).or(names.first()).copied().unwrap_or_default().to_owned();
    let mut view = ui::View::default();
    listing.dropdown =
        Some(view.dropdown("Laravel Version", &version, "version", names.iter().map(|name| (*name, *name))));
    let loaded = match load_commands(ctx, &version, force).await {
        Ok(loaded) => loaded,
        Err(reason) => return docs::show_failure(view, state, listing, &reason, SITE),
    };
    listing.warning = loaded.warning.or(known.warning);
    listing.detail = true;
    docs::show_list(view, state, listing, docs::list(&loaded.data), |view, command| {
        let name = ui::text(command, "title");
        let prompt = format!(
            "Explain what `php artisan {name}` does in Laravel {version}, when to use it, and give a short example. \
             Usage: php artisan {}. Purpose: {}",
            ui::text(command, "synopsis"),
            ui::text(command, "subtitle"),
        );
        let actions = vec![
            view.action("Copy to Clipboard", "copy", name),
            view.action("Copy with php artisan", "copy", format!("php artisan {name}")),
            view.action("Ask AI", "ask", json!({"page": true, "name": name, "prompt": prompt})),
        ];
        let mut row = ui::list_item(name, name, "", None, actions);
        row["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": describe(command)}), vec![])]);
        row
    })
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, data) => match verb.as_str() {
            "ask" => {
                docs::push(state, data);
                false
            }
            "version" => {
                let choice = docs::chosen(payload).to_owned();
                docs::remember(ctx, "version", &choice).await?;
                state["version"] = choice.into();
                state["shown"] = docs::PAGE.into();
                false
            }
            "settings" => {
                let reply = ctx.host("host.settings.open", json!({"section": "ai"})).await?;
                ui::checked(reply, "Tezbar could not open the settings")?;
                return Ok(sdk::unchanged());
            }
            _ => return Ok(sdk::unchanged()),
        },
    };
    Ok(show(ctx, state, force).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_from_the_index_file() {
        let index = "import v13 from \"./13.x.json\"\nconst c = {\n\t\"13.x\": v13,\n\t\"12.x\": v12,\n\t\"13.x\": v13,\n\"../../x.x\": 1, \"\": 2}";
        assert_eq!(versions(index), [json!("13.x"), json!("12.x")]);
        assert!(versions("").is_empty());
    }

    #[test]
    fn internal_and_repeated_commands_are_dropped() {
        let data = json!([{"name": "_complete"}, {"name": "tinker"}, {"name": "tinker"}, {}, null]);
        assert_eq!(commands(&data).len(), 1);
        assert!(commands(&json!({"a": 1})).is_empty());
    }

    #[test]
    fn details_name_every_argument_and_option() {
        let row = &commands(&json!([{
            "name": "queue:retry", "description": "Retry *failed* jobs", "synopsis": "queue:retry [--queue [QUEUE]] [<id>...]",
            "aliases": ["queue:again"],
            "arguments": [
                {"name": "id", "description": "The ID", "default": ["a", "b"], "required": false},
                {"name": "list", "description": "", "default": [], "required": true}],
            "options": [
                {"name": "queue", "description": "Which `queue`", "value_required": false, "value_optional": true},
                {"name": "force", "description": "", "value_required": false, "value_optional": false},
                {"name": "range", "description": "", "value_required": true, "value_optional": false}],
        }]))[0];
        let text = describe(row);
        for part in [
            "php artisan queue:retry [--queue [QUEUE]] [<id>...]",
            "Retry \\*failed\\* jobs",
            "`id` (optional, default: a, b) The ID",
            "`list` (required) \n",
            "`--queue` (value optional) Which \\`queue\\`",
            "`--force` (no value)",
            "`--range` (needs a value)",
            "Also available as queue:again",
        ] {
            assert!(text.contains(part), "{part} in {text}");
        }
        describe(&json!({}));
        describe(&json!({"title": "Ж`🚀", "options": [null], "arguments": [{"default": 3}]}));
    }

    #[test]
    fn search_reaches_aliases_and_option_text() {
        let rows = commands(&json!([
            {"name": "make:model", "description": "Create a model"},
            {"name": "make:queue-table", "aliases": ["queue:table"]},
            {"name": "serve", "options": [{"name": "port", "description": "The port to listen on"}]},
        ]));
        let first = |query: &str| docs::rank(&rows, query).first().map(|r| ui::text(r, "title").to_owned());
        assert_eq!(first("make modl").as_deref(), Some("make:model"));
        assert_eq!(first("queue:table").as_deref(), Some("make:queue-table"));
        assert_eq!(first("listen").as_deref(), Some("serve"));
        assert_eq!(first("zzzz"), None);
    }
}
