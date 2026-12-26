//! NPM Registry Manager: shows which registry npm uses and switches to another one. The list can
//! come from a GitHub gist of the user's own.
use crate::kit::{self, After, App, Fault, Row, View};
use crate::{places, process};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

/// Id, name, website and address of the well-known registries.
const KNOWN: [[&str; 3]; 5] = [
    ["npm", "https://www.npmjs.org", "https://registry.npmjs.org/"],
    ["yarn", "https://yarnpkg.com", "https://registry.yarnpkg.com/"],
    ["cnpm", "https://cnpmjs.org", "https://r.cnpmjs.org/"],
    ["taobao", "https://npmmirror.com", "https://registry.npmmirror.com/"],
    ["npmMirror", "https://skimdb.npmjs.com/", "https://skimdb.npmjs.com/registry/"],
];

struct Registries;

fn known() -> Vec<Value> {
    KNOWN.iter().map(|[name, site, address]| json!({"title": name, "about": site, "registry": address})).collect()
}

/// An address that npm can use and that cannot do anything else on a command line.
fn address(raw: &str) -> Option<String> {
    let harmless = |c: char| c.is_ascii_alphanumeric() || "-._~:/@+=,".contains(c);
    let url = Url::parse(raw.trim()).ok()?;
    let good = matches!(url.scheme(), "https" | "http") && url.host_str().is_some() && url.username().is_empty() && url.password().is_none();
    let url = url.to_string();
    (good && url.len() <= 500 && url.chars().all(harmless)).then_some(url)
}

/// npm writes the address with or without a slash at the end.
fn same(one: &str, other: &str) -> bool {
    !one.is_empty() && one.trim_end_matches('/') == other.trim_end_matches('/')
}

/// The list in the user's file: `[{"id", "title", "subtitle", "registry"}]`.
fn own_list(content: &str) -> Result<Vec<Value>, String> {
    let file: Value = serde_json::from_str(content.trim()).map_err(|_| "The file in your gist is no valid JSON")?;
    let read = |entry: &Value| {
        let registry = address(kit::text(entry, "registry"))?;
        let title = [&entry["title"], &entry["id"]].map(kit::line).into_iter().find(|title| !title.is_empty()).unwrap_or_else(|| registry.clone());
        Some(json!({"title": title, "about": kit::line(&entry["subtitle"]), "registry": registry}))
    };
    let found: Vec<Value> = file.as_array().ok_or("The file in your gist holds no list")?.iter().take(500).filter_map(read).collect();
    if found.is_empty() { Err("The file in your gist names no usable registry".into()) } else { Ok(found) }
}

/// The user's own list, or `None` when no gist is set up.
async fn from_gist(payload: &Value) -> Result<Option<Vec<Value>>, String> {
    let (Some(gist), Some(token)) = (kit::setting(payload, "gist-id"), kit::key(payload, "access-token")) else { return Ok(None) };
    if !gist.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("The gist ID in the settings is not valid; it is the last part of the gist's address".into());
    }
    let request = web::Request::get(format!("https://api.github.com/gists/{gist}")).bearer(token);
    let reply = request.header("Accept", "application/vnd.github+json").header("X-GitHub-Api-Version", "2022-11-28").send().await?;
    let answer = kit::judge(&reply, "GitHub").map_err(|fault| fault.message)?;
    let name = kit::setting(payload, "filename").unwrap_or("register.json");
    let content = answer["files"][name]["content"].as_str().filter(|content| !content.trim().is_empty());
    own_list(content.ok_or_else(|| format!("Your gist has no file called {name}, or it is empty"))?).map(Some)
}

async fn npm(args: &[&str]) -> Result<String, Fault> {
    let program = places::program("npm").ok_or_else(|| Fault::titled("npm Not Found", "Install Node.js, which brings npm, then try again.").link("Get Node.js", "https://nodejs.org/en/download"))?;
    // In the home folder no project's own .npmrc gets in the way.
    let output = process::run(&program, args, places::home(), Duration::from_secs(25)).await?;
    if output.success { Ok(output.stdout) } else { Err(Fault::titled("npm Reported a Problem", output.reason())) }
}

/// The registry that npm uses now. It may print notes before the answer.
async fn current() -> Result<String, Fault> {
    let said = npm(&["config", "get", "registry"]).await?;
    Ok(said.lines().rev().map(str::trim).find(|line| line.starts_with("http")).map(|line| ui::clean_line(line, 500)).unwrap_or_default())
}

impl App for Registries {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let (now, gist) = tokio::join!(current(), from_gist(payload));
        screen["now"] = json!(now?);
        let (rows, note) = match gist {
            Ok(own) => (own.unwrap_or_else(known), String::new()),
            Err(why) => (known(), why),
        };
        screen["rows"] = json!(rows);
        screen["note"] = json!(note);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (now, note) = (kit::text(screen, "now"), kit::text(screen, "note"));
        let mut rows = vec![];
        if !note.is_empty() {
            let actions = vec![view.action("Open Settings", "settings", Value::Null), kit::refresh(view)];
            rows.push(Row { id: "note", title: "Your own list could not be loaded", subtitle: note, icon: kit::icon("warning", "red"), actions, ..Row::default() }.build());
        }
        let mut row = |id: &str, title: &str, about: &str, registry: &str| {
            let used = same(registry, now);
            let actions = vec![
                view.action(&format!("Select {title}"), "select", json!({"title": title, "registry": registry})),
                kit::copy(view, "Copy Registry URL", registry, "Registry URL copied"),
                kit::refresh(view),
            ];
            let icon = if used { kit::icon("checkmark", "green") } else { kit::icon("circle", "secondaryText") };
            let extras = vec![if used { "In use".into() } else { String::new() }];
            rows.push(Row { id, title, subtitle: about, icon, extras, keywords: vec![registry.into()], actions }.build());
        };
        let known = kit::array(&screen["rows"]);
        if address(now).is_some() && !known.iter().any(|entry| same(kit::text(entry, "registry"), now)) {
            row("current", "Current registry", now, now);
        }
        for (at, entry) in known.iter().enumerate() {
            row(&at.to_string(), kit::text(entry, "title"), kit::text(entry, "about"), kit::text(entry, "registry"));
        }
        ("NPM Registry".into(), kit::list(rows, json!({"searchBarPlaceholder": "Search registries"})))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "select" {
            return Ok(After::Redraw);
        }
        let registry = address(kit::text(&data, "registry")).ok_or("This registry address cannot be used")?;
        npm(&["config", "set", &format!("registry={registry}")]).await?;
        // Ask npm itself, because a variable or another file can overrule the user's setting.
        let now = current().await?;
        screen["now"] = json!(now);
        if !same(&now, &registry) {
            return Err(Fault::titled("Registry Not in Use", format!("npm saved it, but still uses {now}. Another npm setting on this computer overrules it.")));
        }
        Ok(After::Said(format!("npm now uses {}", kit::text(&data, "title"))))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Registries, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_addresses_reach_npm() {
        assert_eq!(address(" https://registry.npmjs.org ").as_deref(), Some("https://registry.npmjs.org/"));
        assert_eq!(address("http://localhost:4873/").as_deref(), Some("http://localhost:4873/"));
        for bad in ["", "npm", "file:///srv/x", "https://u:p@e.org/", "https://e.org/&calc", "https://e.org/%PATH%", "https://e.org/?a=1", "https://e.org/\"x"] {
            assert_eq!(address(bad), None, "{bad}");
        }
        assert!(KNOWN.iter().all(|entry| address(entry[2]).as_deref() == Some(entry[2])));
    }

    #[test]
    fn the_users_list_is_checked() {
        let good = r#" [{"id": "a", "title": "Дом 🏠", "subtitle": "s", "registry": "https://npm.example.org"}, {"registry": "x"}, 5] "#;
        assert_eq!(own_list(good).unwrap(), vec![json!({"title": "Дом 🏠", "about": "s", "registry": "https://npm.example.org/"})]);
        for bad in ["", "{}", "[]", "[1]", "[{\"registry\": \"javascript:1\"}]"] {
            assert!(own_list(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_slash_makes_no_difference() {
        assert!(same("https://a.b", "https://a.b/") && !same("", "") && !same("https://a.b", "https://a.c"));
    }
}
