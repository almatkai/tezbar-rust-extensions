//! Turns issue numbers in the selected text into links, or opens them.
use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// Opening more tabs than this at once is hardly ever what was meant.
const MOST_TABS: usize = 30;

struct Tracker<'a> {
    pattern: &'static Regex,
    address: &'a str,
}

fn tracker(preferences: &Value) -> Result<Tracker<'_>, String> {
    static JIRA: OnceLock<Regex> = OnceLock::new();
    static GITHUB: OnceLock<Regex> = OnceLock::new();
    // Both patterns are constants, so they always compile.
    let pattern = if ui::text(preferences, "format") == "GITHUB_STYLE" {
        GITHUB.get_or_init(|| Regex::new("#([0-9]+)").expect("constant pattern"))
    } else {
        JIRA.get_or_init(|| Regex::new("([A-Z]+-[0-9]+)").expect("constant pattern"))
    };
    let address = ui::text(preferences, "url").trim();
    if web::safe_link(&address.replace("$1", "1")).is_none() {
        return Err("Set the address of your issue tracker in the extension settings, for example https://example.com/issue/$1".into());
    }
    Ok(Tracker { pattern, address })
}

impl Tracker<'_> {
    fn links(&self, text: &str) -> Vec<String> {
        self.pattern.captures_iter(text).map(|found| self.address.replace("$1", &found[1])).collect()
    }

    fn replace(&self, text: &str, link: impl Fn(&str, &str) -> String, plain: impl Fn(&str) -> String) -> String {
        let mut out = String::with_capacity(text.len() * 2);
        let mut end = 0;
        for found in self.pattern.captures_iter(text) {
            let Some(whole) = found.get(0) else { continue };
            out.push_str(&plain(&text[end..whole.start()]));
            out.push_str(&link(whole.as_str(), &self.address.replace("$1", &found[1])));
            end = whole.end();
        }
        out.push_str(&plain(&text[end..]));
        out
    }

    fn markdown(&self, text: &str) -> String {
        self.replace(text, |id, url| format!("[{id}]({url})"), str::to_owned)
    }

    fn html(&self, text: &str) -> String {
        let link = |id: &str, url: &str| format!("<a href=\"{}\">{id}</a>", escape_html(url));
        self.replace(text, link, |part| escape_html(part).replace("\r\n", "<br />").replace('\n', "<br />"))
    }
}

fn escape_html(raw: &str) -> String {
    raw.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

async fn selection(ctx: &ExtensionContext) -> Result<String, String> {
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await.unwrap_or_default();
    match reply.as_str().or(reply["text"].as_str()) {
        Some(text) if !text.trim().is_empty() => Ok(text.to_owned()),
        _ => Err("No text selected".into()),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let tracker = tracker(&payload["preferences"])?;
    let text = selection(ctx).await?;
    let links = tracker.links(&text);
    if links.is_empty() {
        return Err("No issue IDs in the selected text".into());
    }
    let count = links.len();
    let many = if count == 1 { "" } else { "s" };
    match command {
        "open_selected_issues" => {
            if count > MOST_TABS {
                return Err(format!("{count} issues are selected. Select at most {MOST_TABS} to open."));
            }
            for link in &links {
                ui::open_url(ctx, link).await?;
            }
            Ok(sdk::no_view(&format!("Opened {count} issue{many}")))
        }
        "issue_id_to_html_link" => {
            let written = ctx.host("host.clipboard.write", json!({"text": text, "html": tracker.html(&text)})).await?;
            ui::checked(written, "Tezbar could not write to the clipboard")?;
            ui::checked(ctx.host("host.clipboard.paste", json!({})).await?, "Tezbar could not paste the text")?;
            Ok(sdk::no_view(&format!("Linked {count} issue{many}")))
        }
        _ => {
            let pasted = ctx.host("host.clipboard.pasteText", json!({"text": tracker.markdown(&text)})).await?;
            ui::checked(pasted, "Tezbar could not paste the text")?;
            Ok(sdk::no_view(&format!("Linked {count} issue{many}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_numbers_become_links() {
        let jira = json!({"url": "https://t.example/i/$1?a=1&b=$1", "format": "JIRA_STYLE"});
        let jira = tracker(&jira).unwrap();
        assert_eq!(jira.markdown("Баг AB-12, x-1 😀"), "Баг [AB-12](https://t.example/i/AB-12?a=1&b=AB-12), x-1 😀");
        assert_eq!(
            jira.html("<b>\r\nAB-1\nC"),
            "&lt;b&gt;<br /><a href=\"https://t.example/i/AB-1?a=1&amp;b=AB-1\">AB-1</a><br />C"
        );
        let github = json!({"url": "https://t.example/$1", "format": "GITHUB_STYLE"});
        let github = tracker(&github).unwrap();
        assert_eq!(github.links("#1 и #22, #x"), ["https://t.example/1", "https://t.example/22"]);
        assert_eq!(github.markdown("#7"), "[#7](https://t.example/7)");
        assert_eq!(github.markdown(""), "");
    }

    #[test]
    fn the_address_has_to_be_a_web_address() {
        for bad in ["", "  ", "javascript:$1", "tracker/$1"] {
            assert!(tracker(&json!({"url": bad})).is_err(), "{bad}");
        }
    }
}
