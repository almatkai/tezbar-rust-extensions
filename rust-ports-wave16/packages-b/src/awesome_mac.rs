//! Awesome Mac: the public list of macOS apps, read from its README and searched here.
use crate::kit::{self, Catalog, Spec};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const README: &str = "https://raw.githubusercontent.com/jaywcjlove/awesome-mac/master/README.md";
const SPEC: Spec = Spec {
    title: "Search Mac Apps",
    placeholder: "Search apps by name, description or category",
    hint: "The list is empty",
};

struct App {
    name: String,
    about: String,
    url: String,
    category: String,
    marks: Vec<String>,
}

static APPS: Catalog<Vec<App>> = Catalog::new("apps", 12 * 60 * 60, read_apps);

fn read_apps(stored: &Value) -> Result<Vec<App>, String> {
    let apps: Vec<App> = kit::list(stored)
        .iter()
        .map(|app| App {
            name: ui::text(app, "name").into(),
            about: ui::text(app, "about").into(),
            url: ui::text(app, "url").into(),
            category: ui::text(app, "category").into(),
            marks: kit::list(&app["marks"]).iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        })
        .collect();
    if apps.is_empty() { Err("The Awesome Mac list could not be read. Its format may have changed.".into()) } else { Ok(apps) }
}

/// The end of the bracket that opens at the start of `text`, counting nested ones.
fn closing(text: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (index, c) in text.char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

/// Splits `[text](target)` or `[text][mark]` off the start.
fn link(text: &str) -> Option<(&str, &str, &str)> {
    let end = closing(text, '[', ']').filter(|_| text.starts_with('['))?;
    let (label, rest) = (&text[1..end], &text[end + 1..]);
    let close = if rest.starts_with('(') {
        closing(rest, '(', ')')?
    } else if rest.starts_with('[') {
        closing(rest, '[', ']')?
    } else {
        return None;
    };
    Some((label, &rest[1..close], &rest[close + 1..]))
}

/// The words of a description without its badges. Badge names are added to `marks`.
fn words(text: &str, marks: &mut Vec<String>) -> String {
    let (mut out, mut rest) = (String::new(), text);
    while let Some(at) = rest.find('[') {
        let before = &rest[..at];
        let image = before.ends_with('!');
        out.push_str(before.strip_suffix('!').unwrap_or(before));
        rest = &rest[at..];
        let Some((label, target, after)) = link(rest) else {
            out.push('[');
            rest = &rest[1..];
            continue;
        };
        if label.starts_with("![") {
            words(label, marks);
        } else if image {
            let mark = target.trim().to_uppercase();
            let known = match mark.trim_end_matches(" ICON") {
                "OSS" => "Open Source",
                "FREE" | "FREEWARE" => "Free",
                "AS" | "APP-STORE" => "App Store",
                "AL" | "AWESOME-LIST" => "Awesome List",
                _ => "",
            };
            if !known.is_empty() && !marks.iter().any(|m| m == known) {
                marks.push(known.into());
            }
        } else {
            out.push_str(label);
        }
        rest = after;
    }
    out.push_str(rest);
    ui::clean_line(&out.replace(['`', '*'], ""), 500)
}

fn parse(readme: &str) -> Value {
    let (mut group, mut section, mut apps) = (String::new(), String::new(), vec![]);
    for line in readme.lines() {
        if let Some(title) = line.strip_prefix("### ") {
            section = words(title, &mut vec![]);
        } else if let Some(title) = line.strip_prefix("## ") {
            (group, section) = (words(title, &mut vec![]), String::new());
        }
        let Some(entry) = line.trim_start().strip_prefix(['*', '-']).map(str::trim_start) else { continue };
        let Some((name, url, rest)) = link(entry) else { continue };
        // The table of contents and the badges link inside the page or hold images.
        let Some(url) = web::safe_link(url.split_whitespace().next().unwrap_or_default()) else { continue };
        let mut marks = vec![];
        let about = words(rest, &mut marks);
        let name = words(name, &mut vec![]);
        if name.is_empty() {
            continue;
        }
        if url.starts_with("https://apps.apple.com/") && !marks.iter().any(|m| m == "App Store") {
            marks.push("App Store".into());
        }
        let category = if section.is_empty() { group.clone() } else { format!("{group} \u{203A} {section}") };
        let about = about.trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '\u{2013}' | '\u{2014}'));
        apps.push(json!({"name": name, "about": about, "url": url, "category": category, "marks": marks}));
    }
    Value::Array(apps)
}

async fn draw(ctx: &ExtensionContext, state: &mut Value, fresh: bool) -> Value {
    let fetch = async {
        let reply = web::Request::get(README).timeout(20).send().await?.success()?;
        Ok(parse(&reply.text()))
    };
    let loaded = APPS.load(ctx, fresh, fetch).await;
    let mut view = ui::View::default();
    let (mut sections, mut total, limit) = (vec![], 0, kit::shown(state));
    state["error"] = Value::Null;
    let mut notice = None;
    match loaded {
        Err(reason) => state["error"] = json!(reason),
        Ok(loaded) => {
            notice = loaded.notice;
            let query = ui::text(state, "query").to_lowercase();
            let mut found: Vec<(usize, &App)> = loaded
                .data
                .iter()
                .enumerate()
                .filter(|(_, app)| kit::matches(&query, &[&app.name, &app.about, &app.category]))
                .collect();
            total = found.len();
            if !query.is_empty() {
                // Names before mentions in a description.
                found.sort_by_key(|(_, app)| {
                    let name = app.name.to_lowercase();
                    (name != query, !name.starts_with(&query), !name.contains(&query))
                });
            }
            let rows: Vec<Value> = found
                .into_iter()
                .take(limit)
                .map(|(index, app)| {
                    let actions = vec![
                        view.action("Open in Browser", "open", app.url.as_str()),
                        view.action("Copy URL", "copy", app.url.as_str()),
                        view.action("Copy App Name", "copy", app.name.as_str()),
                    ];
                    let icon = if app.marks.iter().any(|m| m == "Open Source") { "raycast-Code" } else { "raycast-AppWindow" };
                    let mut notes: Vec<&str> = app.marks.iter().map(String::as_str).collect();
                    let section = app.category.rsplit(" \u{203A} ").next().unwrap_or_default();
                    notes.push(section);
                    kit::row(&format!("app-{index}"), icon, &app.name, &app.about, &notes, actions)
                })
                .collect();
            if !rows.is_empty() {
                let shown = if total > rows.len() { format!("{} of {} apps", rows.len(), kit::thousands(total as u64)) } else { format!("{total} apps") };
                sections.push(ui::section(&shown, rows));
            }
        }
    }
    let more = json!({"__hasMore": total > limit && limit < kit::MOST_ROWS});
    let mut reply = kit::results(view, state, &SPEC, sections, more);
    if let Some(reason) = notice {
        reply["effects"] = ui::toast("Showing the saved list", &reason, false)["effects"].take();
    }
    reply
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut fresh = false;
    match op {
        kit::RUN | kit::SEARCH => {
            state["query"] = json!(kit::typed(payload));
            state["shown"] = json!(kit::PAGE);
        }
        kit::MORE => state["shown"] = json!((kit::shown(state) + kit::PAGE).min(kit::MOST_ROWS)),
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            fresh = verb == "refresh";
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(ctx, state, fresh).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "# Awesome Mac\n- [Contents](#contents)\n    - [Editors](#editors)\n## Reading and Writing\n### Markdown Tools [![][AL]](https://x.org/a#b)\n\
* [Brackets (beta)](https://brackets.io/a_(b)) - A modern editor, see [docs](https://x.org). [![][OSS]](https://github.com/b/b) ![][FREE]\n\
* [Old](https://old.org) - Old format! [![Open-Source Software][OSS Icon]](https://github.com/o/o) ![Freeware][Freeware Icon]\n\
## Utilities\n* [Store](https://apps.apple.com/app/id1) \u{2014} \u{0427}\u{0430}\u{0441}\u{044B} \u{1F550}\n  * [Nested](http://n.org)\n* [Broken](javascript:1) - x\n* [Open(https://y.org\n* text [a\n";

    #[test]
    fn the_list_is_read_with_its_badges() {
        let apps = read_apps(&parse(LIST)).unwrap();
        let seen: Vec<_> = apps.iter().map(|a| (a.name.as_str(), a.about.as_str(), a.category.as_str(), a.marks.join("+"))).collect();
        assert_eq!(seen, [
            ("Brackets (beta)", "A modern editor, see docs.", "Reading and Writing \u{203A} Markdown Tools", "Open Source+Free".into()),
            ("Old", "Old format!", "Reading and Writing \u{203A} Markdown Tools", "Open Source+Free".into()),
            ("Store", "\u{0427}\u{0430}\u{0441}\u{044B} \u{1F550}", "Utilities", "App Store".into()),
            ("Nested", "", "Utilities", String::new()),
        ]);
        assert_eq!(apps[0].url, "https://brackets.io/a_(b)");
    }

    #[test]
    fn another_page_is_an_error() {
        assert!(read_apps(&parse("<html>Not the list</html>")).is_err());
        assert!(read_apps(&Value::Null).is_err());
    }
}
