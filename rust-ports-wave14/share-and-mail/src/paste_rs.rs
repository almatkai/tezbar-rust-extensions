//! paste.rs: anonymous pastes from typed, copied or selected text, and a local history of them.
use crate::kit;
use chrono::Utc;
use kit::{array, change_stored, confirm, copy, danger, note, refresh, stored, tag, text, After, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://paste.rs/";
const STORE: &str = "history";
const KEEP: usize = 50;
const LANGUAGES: [(&str, &str); 29] = [
    ("", "Plain Text"), ("bash", "Bash"), ("c", "C"), ("cpp", "C++"), ("cs", "C#"), ("clj", "Clojure"), ("css", "CSS"),
    ("diff", "Diff"), ("erl", "Erlang"), ("go", "Go"), ("hs", "Haskell"), ("html", "HTML"), ("java", "Java"),
    ("js", "JavaScript"), ("json", "JSON"), ("lua", "Lua"), ("md", "Markdown"), ("ml", "OCaml"), ("pl", "Perl"),
    ("php", "PHP"), ("py", "Python"), ("r", "R"), ("rb", "Ruby"), ("rs", "Rust"), ("scala", "Scala"), ("sh", "Shell"),
    ("sql", "SQL"), ("xml", "XML"), ("yaml", "YAML"),
];

struct Pastes {
    language: String,
}

/// The id in a paste address. An ending such as `.md` only changes how the page looks.
fn paste_id(link: &str) -> Option<&str> {
    let path = link.trim().strip_prefix(SITE)?;
    let id = path.split('.').next()?;
    (!id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(id)
}

fn refusal(reply: web::Reply) -> String {
    let (limited, said) = (reply.status == 429, ui::clean_line(&reply.text(), 200));
    match reply.success() {
        Err(reason) if limited || said.is_empty() || said.starts_with('<') => reason,
        _ => format!("paste.rs says: {said}"),
    }
}

/// Uploads the text and returns the link and whether only a part was accepted.
async fn send(content: &str, language: &str) -> Result<(String, bool), String> {
    if !LANGUAGES.iter().any(|(value, _)| *value == language) {
        return Err("Choose a language from the list".into());
    }
    let body = web::Body::Bytes(content.as_bytes().to_vec(), "text/plain; charset=utf-8".into());
    let reply = web::Request::new(reqwest::Method::POST, SITE).body(body).timeout(30).send().await?;
    if !matches!(reply.status, 201 | 206) {
        return Err(if reply.ok() { "paste.rs answered in an unexpected way".into() } else { refusal(reply) });
    }
    let said = reply.text();
    let id = paste_id(&said).ok_or("paste.rs did not answer with a link")?;
    let ending = if language.is_empty() { String::new() } else { format!(".{language}") };
    Ok((format!("{SITE}{id}{ending}"), reply.status == 206))
}

fn preview(content: &str) -> String {
    let start: String = content.chars().take(200).collect();
    let more = if content.chars().nth(200).is_some() { "…" } else { "" };
    format!("This makes a public page on paste.rs. Anyone with the link can read it.\n\n{start}{more}")
}

/// Asks, uploads, remembers and copies. Returns the link and what to say, or `None` for a no.
async fn create(ctx: &ExtensionContext, content: &str, language: &str) -> Result<Option<(String, String)>, String> {
    if !confirm(ctx, "Create a public paste?", &preview(content), "Create Paste").await? {
        return Ok(None);
    }
    let (url, partial) = send(content, language).await?;
    let entry = json!({"url": url, "content": content, "partial": partial, "createdAt": Utc::now().timestamp_millis()});
    let saved = change_stored(ctx, STORE, move |rows| {
        rows.retain(|row| row["url"] != entry["url"]);
        rows.insert(0, entry);
        rows.truncate(KEEP);
    });
    let saved = saved.await;
    let copied = ui::copy_text(ctx, &url, "").await.is_ok();
    let mut said = if partial { "The text was too long, so only the first part was uploaded." } else { "Paste created." }.to_owned();
    said.push_str(&if copied { " The link is on your clipboard.".to_owned() } else { format!(" The link could not be copied: {url}") });
    if let Err(reason) = saved {
        said.push_str(&format!(" {reason}."));
    }
    Ok(Some((url, said)))
}

async fn forget(ctx: &ExtensionContext, url: String) -> Result<(), String> {
    change_stored(ctx, STORE, move |rows| rows.retain(|row| row["url"] != url)).await
}

async fn delete(ctx: &ExtensionContext, url: String) -> Result<After, Fault> {
    let id = paste_id(&url).ok_or("This paste has no usable link")?;
    let detail = "It disappears from paste.rs for everyone and from your history. This cannot be undone.";
    if !confirm(ctx, "Delete this paste?", detail, "Delete").await? {
        return Ok(After::Redraw);
    }
    let reply = web::Request::new(reqwest::Method::DELETE, format!("{SITE}{id}")).timeout(30).send().await?;
    // A paste that is already gone should also leave the history.
    if !reply.ok() && !matches!(reply.status, 404 | 410) {
        return Err(format!("The paste was not deleted. {}", refusal(reply)).into());
    }
    forget(ctx, url).await?;
    Ok(After::Changed("Paste deleted".into()))
}

impl App for Pastes {
    fn home(&self, command: &str) -> Value {
        if command == "recent-pastes" { json!({"kind": "recent", "local": true}) } else { json!({"kind": "form"}) }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "recent" {
            screen["rows"] = json!(stored(ctx, STORE).await?);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "recent" => draw_recent(screen, view),
            "done" => {
                let url = text(screen, "url");
                let actions = vec![
                    view.action("Open in Browser", "open", url),
                    copy(view, "Copy URL", url, "URL copied"),
                    view.action("Create Another Paste", "again", Value::Null),
                ];
                let markdown = format!("# Paste created\n\n{url}\n\n{}", ui::escape_markdown(text(screen, "said")));
                ("Paste Created".into(), kit::page(&markdown, actions))
            }
            _ => {
                let actions = vec![view.submit("Create Paste", "create", Value::Null)];
                let options: Vec<Value> = LANGUAGES.iter().map(|(value, title)| json!([value, title])).collect();
                let fields = vec![
                    kit::field("TextArea", "content", "Content", json!({"placeholder": "Text, logs, Markdown or code", "required": true})),
                    kit::field("Dropdown", "language", "Language", json!({"defaultValue": self.language, "options": options})),
                ];
                ("Create Paste".into(), kit::form("Create Paste", fields, actions))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let url = data.as_str().unwrap_or_default().to_owned();
        match verb {
            "create" => {
                // The text goes out exactly as it was typed.
                let content = text(&payload["formValues"], "content");
                if content.trim().is_empty() {
                    return Err("Enter some text first".into());
                }
                Ok(match create(ctx, content, kit::typed(payload, "language")).await? {
                    Some((url, said)) => After::Swap(json!({"kind": "done", "url": url, "said": said}), said),
                    None => After::Redraw,
                })
            }
            "again" => Ok(After::Swap(json!({"kind": "form"}), String::new())),
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                Ok(After::Redraw)
            }
            "copy-content" | "paste-content" => {
                let rows = stored(ctx, STORE).await?;
                let row = rows.iter().find(|row| row["url"] == url).ok_or("That paste is no longer in the history")?;
                let content = text(row, "content");
                if verb == "copy-content" {
                    return Ok(After::Reply(ui::copy_text(ctx, content, "Content copied").await?));
                }
                let reply = ctx.host("host.clipboard.pasteText", json!({"text": content})).await?;
                ui::checked(reply, "Tezbar could not paste the text")?;
                Ok(After::Reply(ui::hud("Pasted")))
            }
            "delete" => delete(ctx, url).await,
            "remove" => {
                forget(ctx, url).await?;
                Ok(After::Changed("Removed from the history".into()))
            }
            "clear" => {
                let detail = "Only this list is cleared. The pastes stay on paste.rs.";
                if !confirm(ctx, "Clear the paste history?", detail, "Clear").await? {
                    return Ok(After::Redraw);
                }
                change_stored(ctx, STORE, Vec::clear).await?;
                Ok(After::Changed("History cleared".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn title(content: &str) -> String {
    let line = content.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("(empty)");
    let short: String = line.chars().take(60).collect();
    if short.len() < line.len() { format!("{short}…") } else { short }
}

fn draw_recent(screen: &Value, view: &mut View) -> (String, Value) {
    let all: Vec<&Value> = array(&screen["rows"]).iter().collect();
    let none = all.is_empty();
    let (rows, more) = kit::matching(screen, all, |row| format!("{} {}", title(text(row, "content")), text(row, "url")));
    let details = screen["details"] == true;
    let again = refresh(view);
    let toggle = view.action("Toggle Details", "details", Value::Null);
    let clear = danger(view, "Clear History", "clear", Value::Null);
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let (url, content) = (text(row, "url"), text(row, "content"));
            let actions = vec![
                copy(view, "Copy URL", url, "URL copied"),
                view.action("Copy Content", "copy-content", url),
                view.action("Paste Content to App", "paste-content", url),
                view.action("Open in Browser", "open", url),
                toggle.clone(),
                danger(view, "Delete Paste", "delete", url),
                view.action("Remove from History", "remove", url),
                clear.clone(),
                again.clone(),
            ];
            let created = kit::millis(row["createdAt"].as_i64().unwrap_or_default());
            let partial = if row["partial"] == true { "only the first part" } else { "" };
            if !details {
                return kit::row(url, &title(content), url, vec![tag(partial, "yellow"), note(created)], actions);
            }
            let mut item = kit::row(url, &title(content), "", vec![], actions);
            let labels = [("URL", url.to_owned()), ("Created", created), ("Uploaded", partial.to_owned())];
            kit::aside(&mut item, &kit::code(content, 8000), &labels);
            item
        })
        .collect();
    if children.is_empty() {
        let (title, body) = match none {
            true => ("No Pastes Yet", "Pastes you create appear here."),
            false => ("Nothing Found", "No paste matches your search."),
        };
        children.push(ui::empty("List.EmptyView", title, body, &[again]));
    }
    let mut props = kit::searched("Search pastes", more);
    props["isShowingDetail"] = json!(details && !none);
    ("Recent Pastes".into(), kit::list(children, props))
}

/// The two commands without a view: the text comes from the clipboard or the selection.
async fn quick(ctx: &ExtensionContext, selection: bool, language: &str) -> CoreResult {
    let content = kit::read_text(ctx, selection).await?;
    if content.trim().is_empty() {
        let hint = match selection {
            true => "No text is selected. Select some text in another program first.",
            false => "The clipboard has no text. Copy some text first.",
        };
        return Err(hint.into());
    }
    let made = create(ctx, &content, language).await?;
    Ok(sdk::no_view(&made.map_or_else(|| "Nothing was uploaded".to_owned(), |(_, said)| said)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let language = text(&payload["preferences"], "language").to_owned();
    match (op, command) {
        ("extension:run-command", "paste-clipboard") => quick(ctx, false, &language).await,
        ("extension:run-command", "paste-selected-text") => quick(ctx, true, &language).await,
        _ => kit::serve(&Pastes { language }, ctx, command, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_paste_addresses_have_an_id() {
        assert_eq!(paste_id("https://paste.rs/aB3\n"), Some("aB3"));
        assert_eq!(paste_id("https://paste.rs/aB3.md"), Some("aB3"));
        for bad in ["", "https://paste.rs/", "https://paste.rs/a/b", "https://paste.rs/a?x", "http://paste.rs/a", "https://paste.rs.evil.example/a", "https://paste.rs/.md"] {
            assert_eq!(paste_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn titles_and_previews_cut_on_characters() {
        assert_eq!(title("\n\n  Привет \nx"), "Привет");
        assert_eq!(title(&"🙂".repeat(61)), format!("{}…", "🙂".repeat(60)));
        assert_eq!(title(""), "(empty)");
        assert!(preview(&"ж".repeat(201)).ends_with("ж…") && preview("ж").ends_with("\n\nж"));
    }
}
