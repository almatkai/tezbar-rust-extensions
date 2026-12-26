//! Shortens addresses with u301.com. Asking again for the same address gives the same short link.
use crate::kit::{self, icon, refresh, text, After, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web, web::Request};
use url::Url;

const API: &str = "https://api.u301.com/v3/shorten";
const SERVICE: &str = "U301";
/// Addresses taken from the clipboard at once.
const MOST: usize = 50;

struct Shortener;

/// One address on its own, with a public-looking host.
fn link(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.contains(char::is_whitespace) {
        return None;
    }
    let url = web::safe_link(raw)?;
    let host = Url::parse(&url).ok()?.host_str()?.to_owned();
    // The part behind the last dot is a word, so no numbers and no local names.
    let (name, ending) = host.rsplit_once('.')?;
    (!name.is_empty() && ending.len() >= 2 && !ending.bytes().all(|b| b.is_ascii_digit())).then(|| raw.to_owned())
}

/// Every address that has a line of its own, each once.
fn links(content: &str) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    for url in content.lines().filter_map(link) {
        if !found.contains(&url) {
            found.push(url);
        }
    }
    found
}

fn is_slug(raw: &str) -> bool {
    !raw.is_empty() && raw.len() <= 100 && raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// What the service says went wrong; it has two ways to say so.
fn complaint(body: &Value) -> String {
    let issue = text(&body["error"]["issues"][0], "message");
    let said = [text(body, "message"), text(&body["error"], "message"), issue];
    ui::clean_line(said.into_iter().find(|said| !said.trim().is_empty()).unwrap_or_default(), 300)
}

async fn invented_slug(ctx: &ExtensionContext, payload: &Value, url: &str) -> Option<String> {
    let wish = text(&payload["preferences"], "ShortKeyPrompt");
    let prompt = format!("{wish}\n\nThe address to shorten is: {url}\nAnswer with the key alone, without any other words or signs.");
    kit::ask_ai(ctx, &prompt).await.ok().filter(|slug| is_slug(slug))
}

async fn shorten(ctx: &ExtensionContext, payload: &Value, url: &str, slug: &str, comment: &str) -> Result<String, Fault> {
    let mut slug = slug.trim().to_owned();
    if slug.is_empty() && kit::on(payload, "generateShortKeyByAI") {
        // Without an answer that can be used the service picks the key, as without this setting.
        slug = invented_slug(ctx, payload, url).await.unwrap_or_default();
    }
    let mut address = Url::parse(API).map_err(|_| "Invalid address")?;
    {
        let mut query = address.query_pairs_mut();
        query.append_pair("returnExisting", "1").append_pair("url", url);
        let extras = [
            ("workspaceId", kit::setting(payload, "workspaceId").unwrap_or_default()),
            ("domain", kit::setting(payload, "domainName").unwrap_or_default()),
            ("slug", &slug),
            ("comment", comment.trim()),
        ];
        for (name, value) in extras.into_iter().filter(|(_, value)| !value.is_empty()) {
            query.append_pair(name, value);
        }
    }
    let mut request = Request::get(address);
    if !text(&payload["preferences"], "accessToken").trim().is_empty() {
        let key = kit::key(payload, "accessToken").ok_or_else(|| Fault::setup("API Key Not Usable", "The API key in the settings contains characters no key has."))?;
        request = request.bearer(key);
    }
    let reply = request.send().await?;
    let body = reply.json().unwrap_or_default();
    if let Some(short) = body["shortened"].as_str().filter(|_| reply.ok()).and_then(web::safe_link) {
        return Ok(short);
    }
    let said = complaint(&body);
    if !said.is_empty() {
        return Err(Fault { settings: reply.status == 401, ..Fault::titled("Not Shortened", said) });
    }
    Err(if reply.ok() { kit::unreadable(SERVICE) } else { kit::refused(reply.status, SERVICE) })
}

/// Shortens what the clipboard holds and puts the results back into it, one per line.
async fn shorten_clipboard(ctx: &ExtensionContext, payload: &Value) -> Result<Value, Fault> {
    let found = links(&kit::clipboard(ctx).await);
    let mut rows = vec![];
    let mut offline = None;
    for url in found.iter().take(MOST) {
        let result = match &offline {
            // Every further attempt would wait for the same connection.
            Some(fault) => Err(Fault::clone(fault)),
            None => shorten(ctx, payload, url, "", "").await,
        };
        rows.push(match result {
            Ok(short) => json!({"url": url, "short": short}),
            Err(fault) => {
                let row = json!({"url": url, "error": fault.message});
                if fault == Fault::from(fault.message.clone()) {
                    offline = Some(fault);
                }
                row
            }
        });
    }
    if rows.iter().any(|row| row["short"].is_string()) {
        let lines: Vec<&str> = rows.iter().map(|row| row["short"].as_str().unwrap_or(text(row, "url"))).collect();
        kit::copy_text(ctx, &lines.join("\n")).await?;
    }
    Ok(json!({"rows": rows, "left": found.len().saturating_sub(MOST)}))
}

impl App for Shortener {
    fn home(&self, command: &str, payload: &Value) -> Value {
        if command != "index" {
            return json!({"kind": "clipboard"});
        }
        let given = |name| ui::clean_line(text(&payload["argumentValues"], name), 4000);
        let kind = if link(&given("url")).is_some() { "one" } else { "form" };
        json!({"kind": kind, "url": given("url"), "key": given("key"), "comment": given("comment")})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "clipboard" {
            screen["found"] = shorten_clipboard(ctx, payload).await?;
        } else if screen["kind"] == "one" {
            let url = text(screen, "url").to_owned();
            let row = match shorten(ctx, payload, &url, text(screen, "key"), text(screen, "comment")).await {
                Ok(short) => {
                    kit::copy_text(ctx, &short).await?;
                    json!({"url": url, "short": short})
                }
                Err(fault) if fault.settings => return Err(fault),
                Err(fault) => json!({"url": url, "error": fault.message}),
            };
            screen["found"] = json!({"rows": [row], "left": 0});
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "form" {
            let ids = vec![view.submit("Shorten URL", "shorten", Value::Null)];
            let fields = vec![
                kit::describe("Address", "Enter one complete web address that starts with https:// or http://."),
                kit::field("TextField", "url", "URL", screen["url"].clone(), json!({"placeholder": "https://example.com/a/long/address", "required": true})),
                kit::field("TextField", "key", "Key", screen["key"].clone(), json!({"placeholder": "The last part of the short link (optional)"})),
                kit::field("TextField", "comment", "Comment", screen["comment"].clone(), json!({"placeholder": "Optional"})),
            ];
            return ("Shorten URL".into(), kit::form(fields, ids));
        }
        let rows: Vec<Value> = kit::array(&screen["found"]["rows"])
            .iter()
            .enumerate()
            .map(|(at, row)| {
                let (url, short) = (text(row, "url"), text(row, "short"));
                let done = !short.is_empty();
                let shown = if done { short } else { url };
                let mut actions = vec![kit::open(view, "Open URL", shown)];
                if done {
                    actions.push(kit::copy(view, "Copy Shortened URL", short, "Copied the short link"));
                }
                actions.push(kit::copy(view, "Copy Original URL", url, "Copied the original address"));
                if screen["kind"] == "one" {
                    actions.push(view.action("Change Input", "change", Value::Null));
                }
                actions.push(view.action(if done { "Shorten Again" } else { "Try Again" }, "refresh", Value::Null));
                let id = at.to_string();
                let subtitle = if done { url } else { text(row, "error") };
                Row { id: &id, title: shown, subtitle, icon: icon(if done { "link" } else { "warning" }, if done { "blue" } else { "red" }), extras: vec![], actions }.build()
            })
            .collect();
        let done = kit::array(&screen["found"]["rows"]).iter().filter(|row| row["short"].is_string()).count();
        let left = screen["found"]["left"].as_u64().unwrap_or(0);
        let mut children = if rows.is_empty() {
            let ids = [refresh(view)];
            vec![kit::nothing("No URL in the Clipboard", "Copy one or more web addresses, each on its own line, then refresh.", &ids)]
        } else {
            vec![ui::section(if done > 0 { "Copied to Clipboard" } else { "Not Shortened" }, rows)]
        };
        if left > 0 {
            let title = format!("{left} more addresses were left out; shorten at most {MOST} at once");
            children.push(Row { id: "left", title: &title, icon: icon("warning", "orange"), ..Row::default() }.build());
        }
        ("Shorten URL".into(), kit::list(children, json!({})))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "change" => {
                screen["kind"] = json!("form");
                Ok(After::Redraw)
            }
            "shorten" => {
                let values = &payload["formValues"];
                let url = link(text(values, "url")).ok_or_else(|| Fault::titled("Invalid URL", "Enter one complete web address, such as https://example.com/page."))?;
                *screen = json!({"kind": "one", "url": url, "key": ui::clean_line(text(values, "key"), 200), "comment": ui::clean_line(text(values, "comment"), 1000)});
                Ok(After::Reload)
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != "shorten-selected-text" {
        return kit::serve(&Shortener, ctx, command, op, payload, state).await;
    }
    if op != kit::RUN {
        return Ok(sdk::unchanged());
    }
    let url = link(&kit::selection(ctx).await).ok_or("Select one complete web address in another app first")?;
    let short = shorten(ctx, payload, &url, "", "").await?;
    kit::copy_text(ctx, &short).await?;
    Ok(sdk::no_view("Copied shortened URL to clipboard"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_found_once_each() {
        let text = " https://e.org/a \r\nтекст\nhttps://e.org/a\nhttp://пример.рф/ж?😀=1\nsee https://e.org/b\nftp://e.org\nhttp://localhost:3000\nhttp://127.0.0.1/x";
        assert_eq!(links(text), ["https://e.org/a", "http://пример.рф/ж?😀=1"]);
        assert!(links("").is_empty());
    }

    #[test]
    fn keys_are_plain() {
        assert!(is_slug("My-key_1"));
        for no in ["", "a b", "ключ", "key.", "\"key\""] {
            assert!(!is_slug(no), "{no}");
        }
    }

    #[test]
    fn complaints_are_found_in_both_forms() {
        assert_eq!(complaint(&json!({"message": "Slug taken"})), "Slug taken");
        assert_eq!(complaint(&json!({"success": false, "error": {"issues": [{"message": "Invalid url"}]}})), "Invalid url");
        assert_eq!(complaint(&json!([])), "");
    }
}
