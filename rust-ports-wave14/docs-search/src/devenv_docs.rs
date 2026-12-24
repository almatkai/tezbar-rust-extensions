//! devenv docs: the pages of devenv.sh, and the options that a page describes as a list.
use crate::{
    docs::{self, Listing, Step},
    markdown,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SITE: &str = "https://devenv.sh";
const INDEX: &str = "https://devenv.sh/llms.txt";
const LIMIT: usize = 4 * 1024 * 1024;

/// Heading for the pages of a folder. Pages outside a folder form the guide.
fn section(folder: &str) -> String {
    match folder {
        "" => "Guide".into(),
        "supported-process-managers" => "Process Managers".into(),
        other => docs::title_case(other),
    }
}

/// `- [Title](https://devenv.sh/languages/ada/index.md): description`
fn entry(line: &str) -> Option<Value> {
    let (title, rest) = line.trim().strip_prefix("- [")?.split_once("](")?;
    let (target, about) = rest.split_once(')')?;
    let path = target.strip_prefix(SITE)?.strip_prefix('/')?.strip_suffix("index.md")?.trim_end_matches('/');
    let (folder, _) = path.split_once('/').unwrap_or((if is_folder(path) { path } else { "" }, ""));
    if path.is_empty() || folder == "blog" || path == "blog" {
        return None;
    }
    let section = section(folder);
    let title = match ui::clean_line(title, 200) {
        title if title == "Overview" => format!("{section} Overview"),
        title if !title.contains('.') && title.chars().all(|c| !c.is_uppercase()) => docs::title_case(&title),
        title => title,
    };
    let about = ui::clean_line(about.trim_start_matches(':'), 300);
    Some(json!({"title": title, "section": section, "keywords": path, "text": about, "path": path}))
}

fn is_folder(path: &str) -> bool {
    matches!(path, "languages" | "services" | "integrations" | "supported-process-managers")
}

fn entries(index: &str) -> Vec<Value> {
    let mut found: Vec<Value> = index.lines().filter_map(entry).collect();
    docs::group(&mut found);
    found.sort_by_key(|entry| match ui::text(entry, "section") {
        "Guide" => 0,
        "Guides" | "Recipes" => 1,
        "Languages" => 2,
        "Services" => 3,
        "Process Managers" => 4,
        _ => 5,
    });
    found
}

async fn index() -> Result<Vec<Value>, String> {
    let found = entries(&docs::get(INDEX, LIMIT).await?);
    if found.is_empty() {
        return Err("The page list of devenv.sh has changed, so no pages were found".into());
    }
    Ok(found)
}

fn page_url(path: &str) -> String {
    format!("{SITE}/{path}/")
}

fn readable(source: &str, path: &str) -> String {
    let base = Url::parse(&page_url(path)).ok();
    markdown::clean(source, &|target| {
        let url = base.as_ref()?.join(target).ok()?;
        web::safe_link(url.as_str())
    })
}

// --- Options ---------------------------------------------------------------------------------

struct Entry {
    name: String,
    text: String,
    kind: String,
    default: String,
}

/// The value after `*Label:*`, on the same line or in the code block that follows.
fn value(text: &str, label: &str) -> String {
    let Some((_, rest)) = text.split_once(&format!("*{label}:*")) else { return String::new() };
    let first = rest.lines().next().unwrap_or_default().split(" \u{b7} *").next().unwrap_or_default().trim();
    if !first.is_empty() && !first.starts_with("```") {
        return ui::clean_line(&unescape(first.trim_matches('`')), 300);
    }
    let mut lines = rest.lines().map(str::trim).skip_while(|line| line.is_empty());
    match lines.next() {
        Some(fence) if fence.starts_with("```") => {
            let code: Vec<&str> = lines.take_while(|line| !line.starts_with("```")).collect();
            ui::clean_line(&code.join(" "), 300)
        }
        Some(line) if !line.starts_with('*') => ui::clean_line(&unescape(line.trim_matches('`')), 300),
        _ => String::new(),
    }
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' || !chars.peek().is_some_and(char::is_ascii_punctuation) {
            out.push(c);
        }
    }
    out
}

/// Headings with a type or a default value below them.
fn options(source: &str) -> Vec<Entry> {
    let mut found: Vec<(String, String)> = vec![];
    let mut in_code = false;
    for line in source.lines() {
        in_code ^= line.trim_start().starts_with("```");
        let heading = line.strip_prefix("### ").or(line.strip_prefix("## ")).or(line.strip_prefix("# "));
        match heading.filter(|_| !in_code) {
            Some(name) => found.push((unescape(name.trim()), String::new())),
            None => {
                if let Some((_, text)) = found.last_mut() {
                    text.push_str(line);
                    text.push('\n');
                }
            }
        }
    }
    found
        .into_iter()
        .map(|(name, text)| Entry { kind: value(&text, "Type"), default: value(&text, "Default"), name, text })
        .filter(|option| !option.kind.is_empty() || !option.default.is_empty())
        .collect()
}

/// The heading address that the website gives an option.
fn anchor(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

// --- Screens ---------------------------------------------------------------------------------

async fn show_index(ctx: &ExtensionContext, state: &mut Value, force: bool) -> Value {
    let mut view = ui::View::default();
    let mut listing = Listing {
        title: "DevEnv Docs",
        placeholder: "Search pages, languages and services",
        nothing: "No pages in this section",
        ..Listing::default()
    };
    let loaded = match docs::cached(ctx, "pages", force, index()).await {
        Ok(loaded) => loaded,
        Err(reason) => return docs::show_failure(view, state, listing, &reason, "https://devenv.sh/getting-started/"),
    };
    listing.warning = loaded.warning;
    let sections = docs::sections(docs::list(&loaded.data));
    let chosen = sections.iter().find(|s| *s == ui::text(state, "section")).cloned().unwrap_or_else(|| "all".into());
    let choices = std::iter::once(("all", "All Sections")).chain(sections.iter().map(|s| (s.as_str(), s.as_str())));
    listing.dropdown = Some(view.dropdown("Section", &chosen, "section", choices));
    let pages: Vec<Value> = docs::list(&loaded.data)
        .iter()
        .filter(|page| chosen == "all" || page["section"] == chosen.as_str())
        .cloned()
        .collect();
    docs::show_list(view, state, listing, &pages, |view, page| {
        let (path, title) = (ui::text(page, "path"), ui::text(page, "title"));
        let target = json!({"path": path, "title": title});
        let has_options = ["languages/", "services/", "supported-process-managers/", "reference/yaml"].iter().any(|p| path.starts_with(p));
        let mut actions = vec![view.action("Read Page", "read", target.clone())];
        if has_options {
            actions.insert(0, view.action("View Options", "options", target));
        }
        actions.extend(view.link_actions("Open on devenv.sh", "Copy URL", &page_url(path)));
        ui::list_item(path, title, ui::text(page, "text"), Some(ui::text(page, "section")), actions)
    })
}

async fn show_options(state: &mut Value, force: bool) -> Value {
    let screen = state["screen"].clone();
    let (path, title) = (ui::text(&screen, "path"), ui::text(&screen, "title"));
    let url = page_url(path);
    let mut view = ui::View::default();
    let target = json!({"path": path, "title": title});
    let listing = Listing {
        title,
        placeholder: "Search options",
        nothing: "This page describes no options",
        back: true,
        ..Listing::default()
    };
    let source = match docs::page(&format!("{url}index.md"), LIMIT, force).await {
        Ok(source) => source,
        Err(reason) => return docs::show_failure(view, state, listing, &reason, &url),
    };
    let rows: Vec<Value> = options(&source)
        .into_iter()
        .enumerate()
        .map(|(n, option)| {
            let about = option.text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("*Type:")).unwrap_or_default();
            json!({"title": option.name, "id": n, "kind": option.kind, "default": option.default, "text": ui::clean_line(&unescape(about), 200)})
        })
        .collect();
    let shared = vec![view.action("Read Page", "read", target)];
    docs::show_list(view, state, Listing { shared, ..listing }, &rows, |view, row| {
        let name = ui::text(row, "title");
        let page = format!("{url}#{}", anchor(name));
        let option = json!({"path": path, "title": name, "option": row["id"]});
        let mut actions = vec![view.action("View Option", "option", option), view.action("Copy Option Name", "copy", name)];
        actions.extend(view.link_actions("Open on devenv.sh", "Copy URL", &page));
        let notes: Vec<Value> = [("Type", "kind"), ("Default", "default")]
            .iter()
            .filter(|(_, key)| !ui::text(row, key).is_empty())
            .map(|(label, key)| json!({"text": format!("{label}: {}", shorten(ui::text(row, key), 40))}))
            .collect();
        let mut item = ui::list_item(&row["id"].to_string(), name, ui::text(row, "text"), None, actions);
        item["props"]["accessories"] = notes.into();
        item
    })
}

fn shorten(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}\u{2026}", &text[..end]),
        None => text.to_owned(),
    }
}

/// A whole page, or one option of it.
async fn show_page(state: &mut Value, force: bool) -> Value {
    let screen = state["screen"].clone();
    let (path, title) = (ui::text(&screen, "path"), ui::text(&screen, "title"));
    let mut url = page_url(path);
    let source = docs::page(&format!("{url}index.md"), LIMIT, force).await;
    let mut view = ui::View::default();
    let (mut actions, mut facts) = (vec![], vec![]);
    let text = source.and_then(|source| {
        let Some(number) = screen["option"].as_u64() else { return Ok(readable(&source, path)) };
        let found = options(&source).into_iter().nth(number as usize).filter(|option| option.name == title);
        let option = found.ok_or("This option is no longer on the page. Go back and refresh the list.")?;
        if !option.kind.is_empty() {
            facts.push(docs::fact("Type", &option.kind));
        }
        if !option.default.is_empty() {
            facts.push(docs::fact("Default", &option.default));
        }
        Ok(format!("# {}\n\n{}", ui::escape_markdown(title), readable(&option.text, path)))
    });
    let refresh = view.callback("refresh", Value::Null);
    if screen["option"].is_u64() {
        url = format!("{url}#{}", anchor(title));
        actions.push(view.action("Copy Option Name", "copy", title));
    }
    actions.extend(view.link_actions("Open on devenv.sh", "Copy URL", &url));
    view.actions.push(json!({"kind": "action", "id": refresh, "title": "Refresh"}));
    let markdown = match text {
        Ok(text) => {
            actions.push(refresh);
            ui::bounded(&text, 1_500_000)
        }
        Err(reason) => {
            actions.insert(0, refresh);
            docs::failure_text("Could not load this page", &reason)
        }
    };
    docs::show_page(view, state, title, &markdown, actions, facts)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, data) => {
            match verb.as_str() {
                "section" => {
                    state["section"] = docs::chosen(payload).into();
                    state["shown"] = docs::PAGE.into();
                }
                "options" => docs::push(state, json!({"path": data["path"], "title": data["title"]})),
                "read" => docs::push(state, json!({"page": true, "path": data["path"], "title": data["title"]})),
                "option" => docs::push(state, json!({"page": true, "path": data["path"], "title": data["title"], "option": data["option"]})),
                _ => return Ok(sdk::unchanged()),
            }
            false
        }
    };
    Ok(match (&state["screen"], state["screen"]["page"] == true) {
        (Value::Object(_), true) => show_page(state, force).await,
        (Value::Object(_), false) => show_options(state, force).await,
        _ => show_index(ctx, state, force).await,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_list_is_grouped_without_the_blog() {
        let found = entries(
            "# devenv\n- [Complete](https://devenv.sh/llms-full.txt)\n- [Overview](https://devenv.sh/languages/index.md)\n\
             - [ada](https://devenv.sh/languages/ada/index.md)\n- [Old](https://devenv.sh/blog/2022/x/index.md)\n\
             - [Basics](https://devenv.sh/basics/index.md): Start here.\n- [devenv.yaml](https://devenv.sh/reference/yaml/index.md)\n- [Else](https://other.example/a/index.md)\n\
             - [SecretSpec](https://devenv.sh/integrations/secretspec/index.md)",
        );
        let short: Vec<_> = found.iter().map(|e| ["section", "title", "path"].map(|k| ui::text(e, k)).join("|")).collect();
        assert_eq!(
            short,
            ["Guide|Basics|basics", "Languages|Languages Overview|languages", "Languages|Ada|languages/ada", "Reference|devenv.yaml|reference/yaml", "Integrations|SecretSpec|integrations/secretspec"]
        );
        assert_eq!(found[0]["text"], "Start here.");
    }

    #[test]
    fn options_have_types_and_defaults() {
        let page = "# ada\n\n## Options\n\n### languages.ada.enable\n\nTurns it on.\n\n*Type:* boolean\n\n*Default:*\n\n```nix\n# not a heading\nfalse\n```\n\n\
            ### inputs.\\<name>.a\\_b\n\nText.\n\n*Type:* `list of string` \u{b7} *Default:* `[]`\n\n## Notes\n\nNone.";
        let found: Vec<_> = options(page).into_iter().map(|o| (o.name, o.kind, o.default)).collect();
        let row = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
        assert_eq!(found, [row("languages.ada.enable", "boolean", "# not a heading false"), row("inputs.<name>.a_b", "list of string", "[]")]);
        assert_eq!(anchor("inputs.<name>.a_b"), "inputsnamea_b");
        for odd in ["", "### x\n*Type:*", "### x\n*Default:*\n```", "### \n*Type:* \u{1f642}"] {
            options(odd);
        }
    }

    #[test]
    fn site_links_become_absolute() {
        assert_eq!(readable("[a](/inputs/) [b](#x) [c](https://d.example/)", "basics"),
            "[a](https://devenv.sh/inputs/) [b](https://devenv.sh/basics/#x) [c](https://d.example/)");
        assert_eq!(shorten("\u{43f}\u{440}\u{438}\u{1f642}", 3), "\u{43f}\u{440}\u{438}\u{2026}");
    }
}
