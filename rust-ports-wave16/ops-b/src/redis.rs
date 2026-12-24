//! Redis: the command reference of redis.io, and running a command on the user's server.
mod wire;

use crate::{
    api::Api,
    html,
    kit::{self, array, note, tag, text, After, App, Fault, Page, Row, View},
};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://redis.io";
const LIST: &str = "https://redis.io/docs/latest/commands/";

/// Commands that delete data or stop the server. The second word is empty when any will do.
const DANGEROUS: [(&str, &str); 22] = [
    ("DEL", ""),
    ("UNLINK", ""),
    ("GETDEL", ""),
    ("FLUSHALL", ""),
    ("FLUSHDB", ""),
    ("SHUTDOWN", ""),
    ("SWAPDB", ""),
    ("MIGRATE", ""),
    ("RESTORE", ""),
    ("REPLICAOF", ""),
    ("SLAVEOF", ""),
    ("FAILOVER", ""),
    ("DEBUG", ""),
    ("CONFIG", "SET"),
    ("CONFIG", "REWRITE"),
    ("SCRIPT", "FLUSH"),
    ("FUNCTION", "FLUSH"),
    ("FUNCTION", "DELETE"),
    ("ACL", "DELUSER"),
    ("ACL", "SETUSER"),
    ("CLUSTER", "RESET"),
    ("CLUSTER", "FLUSHSLOTS"),
];

struct Redis<'a> {
    command: &'a str,
    server: wire::Server,
}

fn commands(page: &str) -> Vec<Value> {
    let tags = html::scan(page);
    let mut groups: HashMap<&str, (&str, &str)> = HashMap::new();
    for tag in tags.iter().filter(|t| t.name == "option" && !t.closes) {
        if let (Some(key), Some(kind)) = (tag.attribute("value").filter(|v| !v.is_empty()), tag.attribute("data-kind")) {
            groups.insert(key, (tag.text.trim(), kind));
        }
    }
    let mut rows: Vec<Value> = vec![];
    let mut open: Option<Value> = None;
    for tag in &tags {
        match (tag.name.as_str(), tag.closes) {
            ("article", false) => {
                let group = tag.attribute("data-group").and_then(|g| groups.get(g));
                open = group.zip(tag.attribute("data-name")).map(|((group, kind), name)| {
                    json!({"name": ui::clean_line(name, 100), "group": group, "kind": kind, "summary": "", "url": "",
                           "old": tag.attribute("data-deprecated").is_some_and(|d| !d.is_empty())})
                });
            }
            ("article", true) => rows.extend(open.take().filter(|row| !text(row, "url").is_empty() && !text(row, "name").is_empty())),
            ("p", false) => {
                if let Some(row) = open.as_mut().filter(|row| text(row, "summary").is_empty()) {
                    row["summary"] = json!(ui::clean_line(&tag.text, 300));
                }
            }
            ("a", false) => {
                let url = tag.attribute("href").filter(|u| u.starts_with("/docs/") && u.ends_with('/'));
                if let Some((row, url)) = open.as_mut().filter(|row| text(row, "url").is_empty()).zip(url) {
                    row["url"] = json!(url);
                }
            }
            _ => {}
        }
    }
    rows
}

/// Turns the few HTML tags that the documents use into Markdown.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some((before, from)) = rest.split_once('<') {
        out.push_str(before);
        let name = from.trim_start_matches('/').split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default();
        let mark = match name {
            "summary" | "b" | "strong" => "**",
            "code" => "`",
            // A row of a table must stay in one line.
            "br" if line.starts_with('|') => ", ",
            "br" => "\n",
            "details" | "a" | "p" | "div" | "span" | "sup" | "sub" | "nobr" | "small" => "",
            _ => {
                out.push('<');
                rest = from;
                continue;
            }
        };
        let Some((_, after)) = from.split_once('>') else {
            out.push('<');
            rest = from;
            continue;
        };
        out.push_str(mark);
        rest = after;
    }
    out.push_str(rest);
    out.replace("](/", &format!("]({SITE}/"))
}

/// A document of redis.io without its machine-readable parts and the examples in other languages.
fn document(raw: &str) -> String {
    let lines: Vec<&str> = raw.lines().collect();
    let next = |from: usize, wanted: &dyn Fn(&str) -> bool| (from..lines.len()).find(|i| wanted(lines[*i].trim_end()));
    let mut out = String::new();
    let (mut at, mut code) = (0, false);
    while let Some(line) = lines.get(at) {
        at += 1;
        if line.trim_start().starts_with("```") {
            if !code && line.contains("json metadata") {
                at = next(at, &|l| l == "```").map_or(lines.len(), |end| end + 1);
                continue;
            }
            code = !code;
        } else if !code {
            if *line == "## Code Examples Legend" {
                at = next(at, &|l| l == "---").map_or(at, |end| end + 1);
                continue;
            }
            if line.starts_with("**Available in:**") || line.starts_with("**Difficulty:**") {
                continue;
            }
            if let Some(language) = line.strip_prefix("##### ") {
                let start = next(at, &|l| !l.is_empty()).filter(|i| lines[*i].starts_with("```"));
                if let Some(start) = start {
                    if language.trim() != "Redis CLI" {
                        at = next(start + 1, &|l| l == "```").map_or(lines.len(), |end| end + 1);
                    }
                    continue;
                }
            }
        }
        out.push_str(&if code { (*line).to_owned() } else { plain(line) });
        out.push('\n');
    }
    out
}

/// One argument in each line, or one line that is split like in a shell.
fn arguments(raw: &str) -> Result<Vec<String>, &'static str> {
    let lines: Vec<&str> = raw.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.len() != 1 {
        return Ok(lines.into_iter().map(str::to_owned).collect());
    }
    let (mut out, mut word, mut quote) = (vec![], None::<String>, None);
    let mut chars = lines[0].chars();
    while let Some(c) = chars.next() {
        match quote {
            Some(open) if c == open => quote = None,
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if c.is_whitespace() => out.extend(word.take()),
            _ => {
                let word = word.get_or_insert_default();
                match (c, quote) {
                    ('\\', Some('"')) => match chars.next() {
                        Some('n') => word.push('\n'),
                        Some('t') => word.push('\t'),
                        Some('r') => word.push('\r'),
                        Some(other) => word.push(other),
                        None => word.push('\\'),
                    },
                    _ => word.push(c),
                }
            }
        }
    }
    if quote.is_some() {
        return Err("A quotation mark is not closed");
    }
    out.extend(word);
    Ok(out)
}

fn is(words: &[String], first: &str, second: &str) -> bool {
    let same = |at: usize, wanted: &str| words.get(at).is_some_and(|w| w.eq_ignore_ascii_case(wanted));
    same(0, first) && (second.is_empty() || same(1, second))
}

/// Whether the command carries a password.
fn secret(words: &[String]) -> bool {
    is(words, "AUTH", "") || is(words, "HELLO", "") || is(words, "MIGRATE", "") || is(words, "ACL", "SETUSER") || {
        is(words, "CONFIG", "SET") && words.iter().skip(2).any(|w| kit::is_secret(w) || ["requirepass", "masterauth"].contains(&w.to_lowercase().as_str()))
    }
}

/// The command as it is shown again, without passwords.
fn shown(words: &[String]) -> String {
    if secret(words) {
        let clear = if is(words, "ACL", "") || is(words, "CONFIG", "") { 2 } else { 1 };
        return format!("{} ***", words.iter().take(clear).cloned().collect::<Vec<_>>().join(" "));
    }
    let quoted = |w: &String| if w.is_empty() || w.contains(char::is_whitespace) { format!("{w:?}") } else { w.clone() };
    words.iter().map(quoted).collect::<Vec<_>>().join(" ")
}

async fn reference(ctx: &ExtensionContext) -> Result<Vec<Value>, Fault> {
    let api = Api::new("redis.io", SITE, "", vec![]).without_settings();
    let reply = api.send(web::Request::get(LIST).follow().limit(12 * 1024 * 1024).timeout(25), false).await?;
    let rows = commands(&reply.text());
    if rows.is_empty() {
        return Err(Fault::titled("No Commands", "The command list of redis.io could not be read. Try again later."));
    }
    let saved = rows.clone();
    // Not worth an error: the list is fetched again next time.
    let _ = kit::keep(ctx, "commands", move |list| *list = saved).await;
    Ok(rows)
}

impl Redis<'_> {
    fn reference_list(&self, screen: &Value, view: &mut View) -> Page {
        let query = text(screen, "query").to_lowercase();
        let place = |row: &&Value| {
            let name = text(row, "name").to_lowercase();
            [name == query, name.starts_with(&query), name.contains(&query)].iter().position(|hit| *hit).unwrap_or(3)
        };
        let mut sorted: Vec<&Value> = array(&screen["rows"]).iter().collect();
        sorted.sort_by_cached_key(place);
        let window = kit::window(screen, sorted, |r| ["name", "summary", "group"].map(|k| text(r, k)).join(" "));
        let rows: Vec<Value> = window.rows.iter().map(|command| {
            let (name, url) = (text(command, "name"), text(command, "url"));
            let actions = vec![
                view.action("Read Documentation", "push", json!({"kind": "doc", "name": name, "url": url})),
                view.action("Open in Browser", "open", format!("{SITE}{url}")),
                kit::copy(view, "Copy Command Name", name, "Command name copied"),
                view.action("Reload Command List", "reload", Value::Null),
            ];
            let accessories = vec![
                tag(if command["old"] == true { "Deprecated" } else { "" }, "orange"),
                note(text(command, "group")),
                tag(if text(command, "kind") == "stack" { "Stack" } else { "Core" }, "secondaryText"),
            ];
            Row { id: url, title: name, subtitle: text(command, "summary"), icon: kit::icon("terminal", "red"), accessories, actions, ..Row::default() }.build()
        }).collect();
        let children = if rows.is_empty() {
            let reload = [view.action("Reload Command List", "reload", Value::Null)];
            vec![window.nothing("No Commands", "Reload the list.", &reload)]
        } else {
            vec![kit::section("Commands", window.total, rows)]
        };
        Page::new("Redis Commands", window.list("Search Redis commands", children, json!({})))
    }
}

impl App for Redis<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.command})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "index" => {
                let saved = kit::kept(ctx, "commands").await.unwrap_or_default();
                screen["rows"] = json!(if saved.is_empty() { reference(ctx).await? } else { saved });
            }
            "doc" => {
                let api = Api::new("redis.io", SITE, "", vec![]).without_settings();
                let request = web::Request::get(format!("{SITE}{}index.html.md", text(screen, "url"))).follow();
                let reply = api.send(request, false).await?;
                screen["markdown"] = json!(ui::bounded(&document(&reply.text()), 300_000));
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "index" => self.reference_list(screen, view),
            "doc" => {
                let url = format!("{SITE}{}", text(screen, "url"));
                let actions = vec![
                    view.action("Open in Browser", "open", url.as_str()),
                    kit::copy(view, "Copy Link", &url, "Link copied"),
                    kit::refresh(view),
                ];
                Page::new(text(screen, "name"), kit::detail(text(screen, "markdown"), &[], actions))
            }
            "result" => {
                let answer = text(screen, "answer");
                let actions = vec![kit::copy(view, "Copy Result", answer, "Result copied"), view.action("Edit Command", "back", Value::Null)];
                let markdown = format!("## Command\n\n{}\n\n## Result\n\n{}", kit::code(text(screen, "shown"), 4000), kit::code(answer, 200_000));
                Page::new("Result", kit::detail(&markdown, &[("Server", self.server.address())], actions))
            }
            _ => {
                let hint = "One argument in each line, or everything in one line: SET greeting \"hello world\"";
                let fields = vec![
                    kit::field("TextArea", "args", "Command", screen, json!(""), json!({"placeholder": hint})),
                    kit::describe("Server", &self.server.address()),
                ];
                let actions = vec![view.submit("Run Command", "run", Value::Null), view.action("Open Settings", "settings", Value::Null)];
                Page::new("Run Redis Command", kit::form(fields, actions))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "reload" => {
                let rows = reference(ctx).await?;
                let said = format!("{} commands", rows.len());
                screen["rows"] = json!(rows);
                Ok(After::Said("Command list reloaded".into(), said))
            }
            "run" => {
                let words = arguments(text(&payload["formValues"], "args"));
                let words = words.and_then(|w| if w.is_empty() { Err("Enter a command") } else { Ok(w) });
                let words = words.map_err(|problem| kit::invalid(screen, payload, &[("args", problem.into())]))?;
                kit::typed(screen, payload);
                let command = shown(&words);
                if DANGEROUS.iter().any(|(first, second)| is(&words, first, second)) {
                    let message = format!("{}\n\nThis runs on {} and cannot be undone.", ui::clean_line(&command, 500), self.server.address());
                    if !kit::confirm(ctx, "Run this command?", &message, "Run").await? {
                        return Ok(After::Stay);
                    }
                }
                if secret(&words) {
                    screen["values"] = Value::Null;
                }
                let answer = self.server.run(&words).await?;
                Ok(After::Push(json!({"kind": "result", "shown": command, "answer": answer})))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Redis { command, server: wire::Server::new(&payload["preferences"]) };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(raw: &str) -> Vec<String> {
        arguments(raw).unwrap()
    }

    #[test]
    fn the_command_list_is_read() {
        let page = r#"<select><option value>Filter</option><option value="string" data-kind="core">String</option></select>
            <article data-name="Redis 8 Reference" data-group=""><p>All</p><a href="/docs/x/"></a></article>
            <article data-name="GET" data-group="string" data-deprecated=""><h1>GET</h1><p class="x"> Returns the
             value &amp; more. </p><a data-card-link href="/docs/latest/commands/get/"><span>x</span></a></article>
            <article data-name="BAD" data-group="string"><p>x</p><a href="//evil.example/"></a></article>"#;
        assert_eq!(commands(page), [json!({"name": "GET", "group": "String", "kind": "core", "summary": "Returns the value & more.",
                                            "url": "/docs/latest/commands/get/", "old": false})]);
        assert!(commands("<html>").is_empty());
    }

    #[test]
    fn documents_lose_what_only_machines_need() {
        let raw = "# GET\n\n```json metadata\n{\"a\": 1}\n```\n\n## Code Examples Legend\n\n- x\n\n---\n\nGet `key`.\n<details open><summary><code>key</code></summary>\n\
                   See [SET](/docs/set/) a < b.\n\n##### Redis CLI\n\n```\n> GET <key>\n```\n\n##### Go\n\n```go\n# x\n```\n\n##### Note\n\nПривет<br/>мир\n| a<br>b |\n**Available in:** Go\n```go";
        let shown = document(raw);
        assert!(shown.starts_with("# GET\n\n\nGet `key`.") || shown.contains("Get `key`."), "{shown}");
        for wanted in ["**`key`**", "[SET](https://redis.io/docs/set/) a < b.", "> GET <key>", "##### Note\n\nПривет\nмир\n| a, b |"] {
            assert!(shown.contains(wanted), "{wanted}: {shown}");
        }
        for gone in ["metadata", "Legend", "# x", "Available", "##### Go", "details"] {
            assert!(!shown.contains(gone), "{gone}: {shown}");
        }
    }

    #[test]
    fn commands_are_split_like_in_a_shell() {
        assert_eq!(words("SET greeting \"hello \\\"мир\\\" 🚀\" ''"), ["SET", "greeting", "hello \"мир\" 🚀", ""]);
        assert_eq!(words(" SET \n my key \n\n it's "), ["SET", "my key", "it's"]);
        assert_eq!(words("GET a\\b"), ["GET", "a\\b"]);
        assert!(words(" \n ").is_empty());
        assert!(arguments("GET \"x").is_err());
    }

    #[test]
    fn passwords_are_not_shown_again() {
        assert_eq!(shown(&words("auth me hunter2")), "auth ***");
        assert_eq!(shown(&words("CONFIG SET requirepass hunter2")), "CONFIG SET ***");
        assert_eq!(shown(&words("ACL SETUSER me >hunter2")), "ACL SETUSER ***");
        assert_eq!(shown(&words("SET a 'b c'")), "SET a \"b c\"");
        assert!(is(&words("flushall async"), "FLUSHALL", "") && !is(&words("CONFIG GET x"), "CONFIG", "SET"));
    }
}
