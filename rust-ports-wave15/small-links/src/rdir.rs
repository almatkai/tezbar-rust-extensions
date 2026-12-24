//! Rdir: short links from rdir.pl.
use crate::kit::{self, copy, text, After, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://rdir.pl/api/v1/links";
const NO_KEY: &str = "Add the API key of your rdir.pl account in the extension settings.";

struct Rdir {
    key: Result<String, Fault>,
    fill: bool,
    copies: bool,
}

/// The new short link. The service has used several names for it.
fn short_link(answer: &Value) -> Option<String> {
    let known = [answer, &answer["data"], &answer["link"]];
    let names = ["shortUrl", "short_url", "url"];
    known.iter().flat_map(|part| names.map(|name| text(part, name))).find_map(web::safe_link)
}

async fn shorten(key: &str, address: &str) -> Result<String, Fault> {
    let request = web::Request::post(API, json!({"url": address})).bearer(key).timeout(20);
    let answer = kit::write(request, key).await?;
    // `url` alone could be the long address again, which is not a short link.
    short_link(&answer).filter(|link| link != address).ok_or_else(|| "rdir.pl did not return a short link".into())
}

impl App for Rdir {
    fn home(&self, _command: &str) -> Value {
        json!({"kind": "form"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "form" {
            self.key.clone()?;
            if self.fill {
                // An unreadable clipboard only means an empty field.
                screen["url"] = json!(kit::read_text(ctx, false).await.ok().and_then(|copied| kit::web_url(&copied)));
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "done" {
            let link = text(screen, "link");
            let actions = vec![
                copy(view, "Copy Short Link", link, "Short link copied"),
                view.action("Shorten Another Address", "again", Value::Null),
            ];
            let markdown = format!("# Short link ready\n\n{}\n\nIt leads to {}", ui::escape_markdown(link), ui::escape_markdown(text(screen, "url")));
            return ("Short Link".into(), kit::page(&markdown, actions));
        }
        let actions = vec![view.submit("Create Short Link", "create", Value::Null)];
        let field = json!({"placeholder": "https://example.com/a/long/address", "required": true, "value": text(screen, "url")});
        let fields = vec![kit::field("TextField", "url", "Address to Shorten", field)];
        ("Create Short Link".into(), kit::form("Create Short Link", fields, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, _: &mut Value) -> Result<After, Fault> {
        match verb {
            "create" => {
                let address = kit::typed_url(kit::typed(payload, "url")).ok_or("Enter a full web address, such as https://example.com/page")?;
                let link = shorten(&self.key.clone()?, &address).await?;
                let said = match self.copies {
                    false => "Short link created",
                    true if ui::copy_text(ctx, &link, "").await.is_ok() => "Short link created and copied",
                    true => "The short link was created, but it could not be copied",
                };
                Ok(After::Swap(json!({"kind": "done", "link": link, "url": address}), said.into()))
            }
            "again" => Ok(After::Swap(json!({"kind": "form"}), String::new())),
            _ => Ok(After::Redraw),
        }
    }
}

async fn from_clipboard(ctx: &ExtensionContext, rdir: &Rdir) -> CoreResult {
    let key = rdir.key.clone()?;
    let copied = kit::read_text(ctx, false).await?;
    if copied.trim().is_empty() {
        return Err("The clipboard is empty. Copy a web address first.".into());
    }
    let address = kit::web_url(&copied).ok_or("The clipboard has no web address. Copy one that starts with https://.")?;
    let link = shorten(&key, &address).await?;
    let copied = ui::copy_text(ctx, &link, "").await;
    copied.map_err(|_| format!("The short link {link} was created, but it could not be copied"))?;
    Ok(sdk::no_view(&format!("Copied {link}")))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let rdir = Rdir {
        key: kit::key(payload, "apiKey", NO_KEY),
        fill: preferences["autoFillFromClipboard"] != false,
        copies: preferences["copyToClipboard"] != false,
    };
    match (command, op) {
        ("shorten-from-clipboard", "extension:run-command") => from_clipboard(ctx, &rdir).await,
        _ => kit::serve(&rdir, ctx, command, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_short_link_is_found_under_each_name() {
        for answer in [
            json!({"shortUrl": "https://rdir.pl/a", "url": "https://example.com/"}),
            json!({"short_url": "https://rdir.pl/a"}),
            json!({"url": "https://rdir.pl/a"}),
            json!({"data": {"shortUrl": "https://rdir.pl/a"}}),
        ] {
            assert_eq!(short_link(&answer).as_deref(), Some("https://rdir.pl/a"), "{answer}");
        }
        for answer in [json!({}), json!([]), json!({"shortUrl": "javascript:1"}), json!({"shortUrl": 5})] {
            assert_eq!(short_link(&answer), None, "{answer}");
        }
    }
}
