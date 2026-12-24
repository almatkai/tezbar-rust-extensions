//! What several extensions of this lane need: host calls, a cache on disk, rows and detail panels.
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

pub const RUN: &str = "extension:run-command";
pub const ACTION: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The text typed into the search bar, cut to a sane length.
pub fn typed(payload: &Value) -> String {
    ui::clean_line(ui::text(payload, "searchText"), 400)
}

/// The choice made in a dropdown.
pub fn picked(payload: &Value) -> &str {
    payload["formValues"]["value"].as_str().unwrap_or_default()
}

pub fn argument(payload: &Value, name: &str) -> String {
    ui::clean_line(payload["argumentValues"][name].as_str().unwrap_or_default(), 2000)
}

/// Data that came from the network, and why it may be out of date.
pub struct Stored {
    pub value: Arc<Value>,
    pub warning: Option<String>,
}

type Memory = BTreeMap<String, (i64, Arc<Value>)>;

fn memory() -> std::sync::MutexGuard<'static, Memory> {
    static MEMORY: Mutex<Memory> = Mutex::new(BTreeMap::new());
    MEMORY.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Reads `name` from memory or disk while it is younger than `ttl` seconds, otherwise asks
/// `fetch`. If that fails, an older copy is returned together with the reason.
pub async fn cached<F>(ctx: &ExtensionContext, name: &str, ttl: i64, force: bool, fetch: F) -> Result<Stored, String>
where
    F: Future<Output = Result<Value, String>>,
{
    let key = format!("{}|{name}", ctx.paths.data_dir.display());
    let mut known = memory().get(&key).cloned();
    if known.is_none() {
        // A damaged file counts as no copy.
        let file = sdk::read_store(ctx, name).await.unwrap_or_default();
        if let (Some(at), Some(value)) = (file["at"].as_i64(), file.get("value").filter(|v| !v.is_null())) {
            let entry = (at, Arc::new(value.clone()));
            memory().insert(key.clone(), entry.clone());
            known = Some(entry);
        }
    }
    if let Some((at, value)) = &known {
        if !force && (0..ttl).contains(&(now() - at)) {
            return Ok(Stored { value: value.clone(), warning: None });
        }
    }
    match fetch.await {
        Ok(value) => {
            let (at, value) = (now(), Arc::new(value));
            memory().insert(key, (at, value.clone()));
            let copy = value.clone();
            // Without the file the data is simply fetched again next time.
            let _ = sdk::update_store(ctx, name, move |store| {
                *store = json!({"at": at, "value": *copy});
                Ok(())
            })
            .await;
            Ok(Stored { value, warning: None })
        }
        Err(reason) => match known {
            Some((_, value)) => Ok(Stored { value, warning: Some(reason) }),
            None => Err(reason),
        },
    }
}

pub async fn clipboard_text(ctx: &ExtensionContext) -> Option<String> {
    let reply = ctx.host("host.clipboard.read", json!({})).await.ok()?;
    let text = reply.as_str().or_else(|| reply["text"].as_str())?;
    (!text.trim().is_empty()).then(|| text.to_owned())
}

pub async fn selected_text(ctx: &ExtensionContext) -> Option<String> {
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await.ok()?;
    reply.as_str().filter(|text| !text.trim().is_empty()).map(str::to_owned)
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let request = json!({"title": title, "message": title, "detail": message, "buttons": ["Cancel", button], "type": "warning"});
    let reply = ctx.host("host.dialog.confirm", request).await?;
    Ok(reply["response"] == 1 || reply == true)
}

/// Verbs that mean the same everywhere: `open`, `copy` and `settings`.
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    Some(match verb {
        "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => ui::copy_text(ctx, ui::text(data, "text"), ui::text(data, "hud")).await,
        "settings" => {
            ctx.host("host.settings.open", json!({"section": "extensions"})).await.map(|_| sdk::unchanged())
        }
        _ => return None,
    })
}

pub fn copy(view: &mut View, title: &str, text: &str, hud: &str) -> String {
    view.action(title, "copy", json!({"text": text, "hud": hud}))
}

/// Gives the action `id` a shortcut with Ctrl, or Cmd on a Mac.
pub fn shortcut(view: &mut View, id: &str, key: &str, shift: bool) {
    let mut modifiers = vec![if cfg!(target_os = "macos") { "cmd" } else { "ctrl" }];
    if shift {
        modifiers.push("shift");
    }
    if let Some(action) = view.actions.iter_mut().find(|a| a["id"] == id) {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
    }
}

/// Finishes a view that changes only when something happens.
pub fn finish(view: View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

pub fn with_notice(mut reply: Value, text: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(text, "", success)["effects"].clone();
    reply
}

/// The screen shown when nothing could be loaded. The caller handles the verb `refresh`.
pub fn failure(state: &mut Value, title: &str, reason: &str, settings: bool) -> Value {
    let mut view = View::default();
    let mut ids = vec![view.action("Try Again", "refresh", Value::Null)];
    if settings {
        ids.push(view.action("Open Settings", "settings", Value::Null));
    }
    let mut note = ui::empty("List.EmptyView", title, reason, &ids);
    note["props"]["icon"] = json!("Warning");
    finish(view, state, title, ui::node("List", json!({"actionIds": ids}), vec![note]))
}

pub fn row(id: &str, title: &str, subtitle: &str, icon: &str, ids: Vec<String>) -> Value {
    let mut row = ui::list_item(id, title, subtitle, None, ids);
    row["props"]["icon"] = json!(icon);
    row
}

pub enum Fact {
    Label(&'static str, String),
    Link(&'static str, String, String),
    Tags(&'static str, Vec<String>),
    Line,
}

/// `kind` is `Detail` or `List.Item.Detail`. Facts without a value are left out.
fn facts(kind: &str, facts: Vec<Fact>) -> Value {
    let mut nodes: Vec<Value> = vec![];
    let clean = |text: &str| ui::clean_line(text, 600);
    for fact in facts {
        let (name, props, children) = match fact {
            Fact::Label(title, text) if !text.is_empty() => ("Label", json!({"title": title, "text": clean(&text)}), vec![]),
            Fact::Link(title, text, url) => match web::safe_link(&url) {
                Some(url) => ("Link", json!({"title": title, "text": clean(&text), "target": url}), vec![]),
                None => continue,
            },
            Fact::Tags(title, tags) if !tags.is_empty() => {
                let item = |tag: &String| ui::node(&format!("{kind}.Metadata.TagList.Item"), json!({"text": clean(tag)}), vec![]);
                ("TagList", json!({"title": title}), tags.iter().map(item).collect())
            }
            Fact::Line => {
                let separator = format!("{kind}.Metadata.Separator");
                if nodes.last().is_none_or(|last| last["type"] == separator) {
                    continue;
                }
                ("Separator", json!({}), vec![])
            }
            _ => continue,
        };
        nodes.push(ui::node(&format!("{kind}.Metadata.{name}"), props, children));
    }
    ui::node(&format!("{kind}.Metadata"), json!({}), nodes)
}

fn panel(kind: &str, markdown: &str, rows: Vec<Fact>, ids: &[String]) -> Value {
    let mut props = json!({"markdown": markdown});
    if !ids.is_empty() {
        props["actionIds"] = json!(ids);
    }
    let mut node = ui::node(kind, props, vec![]);
    if !rows.is_empty() {
        node["metadata"] = facts(kind, rows);
    }
    node
}

/// The panel beside a row.
pub fn item_detail(markdown: &str, rows: Vec<Fact>) -> Value {
    panel("List.Item.Detail", markdown, rows, &[])
}

/// A full page.
pub fn detail(markdown: &str, rows: Vec<Fact>, ids: &[String]) -> Value {
    panel("Detail", markdown, rows, ids)
}

/// Markdown from outside, cut at a line. Raw HTML stays text because the app does not run it.
pub fn excerpt(markdown: &str, max_bytes: usize) -> String {
    if markdown.len() <= max_bytes {
        return ui::bounded(markdown, max_bytes);
    }
    let cut = ui::bounded(markdown, max_bytes);
    let mut text = cut.rsplit_once('\n').map_or(cut.as_str(), |(before, _)| before).to_owned();
    if text.lines().filter(|line| line.trim_start().starts_with("```")).count() % 2 == 1 {
        text.push_str("\n```");
    }
    text.push_str("\n\n*The rest is on the website.*");
    text
}

/// A code span that a backtick in the text cannot end.
pub fn code(text: &str) -> String {
    format!("`{}`", ui::clean_line(text, 600).replace('`', "'"))
}

/// Owner and name of a GitHub repository, from a web address, a clone address or `owner/name`.
pub fn github_repo(input: &str) -> Option<(String, String)> {
    let text = input.trim();
    // Same length as `text`, so offsets fit both.
    let lower = text.to_ascii_lowercase();
    let mut at = 0;
    for prefix in ["https://", "http://", "ssh://", "git@", "www."] {
        if lower[at..].starts_with(prefix) {
            at += prefix.len();
        }
    }
    let named = ["github.com/", "github.com:"].iter().any(|host| lower[at..].starts_with(host));
    if named {
        at += "github.com/".len();
    } else if at > 0 {
        // Another website.
        return None;
    }
    let rest = &text[at..];
    let rest = rest.split(['?', '#']).next()?;
    let mut parts = rest.split('/').filter(|part| !part.is_empty());
    let (owner, name) = (parts.next()?, parts.next()?);
    if !named && parts.next().is_some() {
        return None;
    }
    let name = name.strip_suffix(".git").unwrap_or(name);
    let valid = |part: &str| {
        !part.is_empty()
            && part.len() <= 100
            && part.chars().any(|c| c != '.')
            && part.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    (valid(owner) && !owner.contains('.') && valid(name)).then(|| (owner.to_owned(), name.to_owned()))
}

/// Text of an HTML fragment as Markdown: paragraphs, lists, emphasis, code and links.
pub fn html_markdown(html: &str, link: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut targets: Vec<Option<String>> = vec![];
    let mut rest = html;
    let push_text = |out: &mut String, text: &str| out.push_str(&ui::escape_markdown(&entities(text)));
    while let Some(open) = rest.find('<') {
        push_text(&mut out, &rest[..open]);
        let Some(length) = rest[open..].find('>') else {
            push_text(&mut out, &rest[open..]);
            rest = "";
            break;
        };
        let tag = &rest[open + 1..open + length];
        rest = &rest[open + length + 1..];
        let closing = tag.starts_with('/');
        let name = tag.trim_start_matches('/').split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default();
        match (name.to_ascii_lowercase().as_str(), closing) {
            ("p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "ul" | "ol" | "blockquote" | "pre", true) => out.push_str("\n\n"),
            ("br", _) => out.push('\n'),
            ("li", false) => out.push_str("\n- "),
            ("strong" | "b", _) => out.push_str("**"),
            ("em" | "i", _) => out.push('*'),
            ("a", false) => {
                let target = attribute(tag, "href").and_then(|href| link(&href));
                if target.is_some() {
                    out.push('[');
                }
                targets.push(target);
            }
            ("a", true) => {
                if let Some(Some(target)) = targets.pop() {
                    out.push_str(&format!("]({target})"));
                }
            }
            _ => {}
        }
    }
    push_text(&mut out, rest);
    let mut text = out.trim().to_owned();
    while text.contains("\n\n\n") {
        text = text.replace("\n\n\n", "\n\n");
    }
    text
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let after = tag.split_once(&format!("{name}="))?.1;
    let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let value = after[1..].split(quote).next()?;
    Some(entities(value))
}

pub fn entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let name = rest[1..].split(';').next().unwrap_or_default();
        let known = match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "rsquo" | "lsquo" => Some('\''),
            "nbsp" => Some(' '),
            "mdash" => Some('—'),
            "ndash" => Some('–'),
            "hellip" => Some('…'),
            "ldquo" | "rdquo" => Some('"'),
            _ => match name.strip_prefix('#') {
                Some(code) => match code.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => code.parse().ok(),
                }
                .and_then(char::from_u32),
                None => None,
            },
        };
        match known {
            Some(c) if rest[1 + name.len()..].starts_with(';') => {
                out.push(c);
                rest = &rest[name.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repositories_are_recognised() {
        let expected = Some(("Owner".to_owned(), "my.repo".to_owned()));
        for text in [
            "Owner/my.repo",
            " https://github.com/Owner/my.repo ",
            "HTTPS://GitHub.com/Owner/my.repo.git",
            "http://www.github.com/Owner/my.repo/tree/main?x=1#readme",
            "github.com/Owner/my.repo",
            "git@github.com:Owner/my.repo.git",
        ] {
            assert_eq!(github_repo(text), expected, "{text}");
        }
        let long = format!("a/{}", "b".repeat(500));
        for text in ["", "owner", "a/b/c", "https://example.com/a/b", "example.com/a", "привет/мир", "😀/😀", "../..", "github.com/owner", "a b/c", &long] {
            assert_eq!(github_repo(text), None, "{text}");
        }
    }

    #[test]
    fn html_becomes_markdown() {
        let link = |href: &str| href.starts_with("https://").then(|| href.to_owned());
        let html = "<p>One of <a href=\"https://e.com/a?x=1&amp;y=2\">element &amp; types</a>, <a href='../x.md'>no</a>.</p><ul><li>a*b</li><li><em>c</em></li></ul>";
        assert_eq!(html_markdown(html, link), "One of [element \\& types](https://e.com/a?x=1&y=2), no\\.\n\n- a\\*b\n- *c*");
        assert_eq!(html_markdown("Привет 😀 <", link), "Привет 😀 \\<");
        assert_eq!(html_markdown("</a></a><script>alert(1)</script>", link), "alert\\(1\\)");
        assert_eq!(entities("&#8217;&#x1F600;&bad; & &#99999999; &amp"), "’😀&bad; & &#99999999; &amp");
    }

    #[test]
    fn long_text_is_cut_at_a_line() {
        let text = format!("Начало\n```\n{}", "код 😀\n".repeat(1000));
        let cut = excerpt(&text, 300);
        assert!(cut.len() < 400 && cut.contains("\n```\n\n*The rest"), "{cut}");
        assert_eq!(excerpt("short", 300), "short");
        assert_eq!(code("a`b\nc"), "`a'b c`");
    }
}
