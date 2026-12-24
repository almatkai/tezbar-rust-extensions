//! LinkAce: saves a link with a form, or at once from the argument or the clipboard.
use crate::kit::{self, text, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const NAME: &str = "LinkAce";

struct Server {
    base: String,
    token: String,
}

struct LinkAce {
    server: Result<Server, Fault>,
    tags: String,
    private: bool,
}

/// Tags split at commas, without repeats.
fn tags(raw: &str) -> Vec<String> {
    let mut tags: Vec<String> = vec![];
    for part in raw.split([',', '\u{ff0c}', '\n']) {
        let tag = ui::clean_line(part, 200);
        if !tag.is_empty() && !tags.iter().any(|known| known.to_lowercase() == tag.to_lowercase()) {
            tags.push(tag);
        }
    }
    tags
}

/// One web address and nothing else.
fn address(raw: &str) -> Option<String> {
    let raw = raw.trim();
    (!raw.contains(char::is_whitespace)).then(|| web::safe_link(raw))?
}

fn link(url: &str, title: &str, description: &str, tags: Vec<String>, private: bool) -> Value {
    let mut body = json!({"url": url, "is_private": u8::from(private)});
    for (key, value) in [("title", title), ("description", description)] {
        if !value.is_empty() {
            body[key] = json!(value);
        }
    }
    if !tags.is_empty() {
        body["tags"] = json!(tags);
    }
    body
}

impl Server {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let base = kit::base_address(text(&payload["preferences"], "apiUrl"), NAME)?;
        Ok(Self { base, token: kit::credential(payload, "apiToken", "API token", NAME)? })
    }

    /// Saves the link and answers with its title.
    async fn save(&self, body: Value) -> Result<String, Fault> {
        let request = web::Request::post(format!("{}/api/v2/links", self.base), body.clone())
            .allow_http()
            .bearer(&self.token)
            .header("Accept", "application/json")
            // The server first looks at the page to find its title.
            .timeout(45);
        let reply = kit::json(request, NAME, &[&self.token]).await?;
        if reply["id"].is_null() {
            return Err(kit::unreadable(NAME));
        }
        Ok([text(&reply, "title"), text(&body, "url")].iter().find(|s| !s.is_empty()).map(|s| ui::clean_line(s, 200)).unwrap_or_default())
    }
}

async fn clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.map_err(|_| "The clipboard could not be read.")?;
    Ok(reply.as_str().or(reply["text"].as_str()).unwrap_or_default().to_owned())
}

impl App for LinkAce {
    fn home(&self, _: &Value) -> Value {
        json!({"view": "form"})
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        self.server.as_ref().map(|_| ()).map_err(Clone::clone)
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let actions = vec![view.submit("Add Link", "add", Value::Null), view.action("Paste URL from Clipboard", "paste", Value::Null)];
        let fields = vec![
            kit::field("TextField", "url", "URL", screen, json!(""), json!({"placeholder": "https://example.com"})),
            kit::field("TextField", "title", "Title", screen, json!(""), json!({"placeholder": "Empty: LinkAce reads it from the page"})),
            kit::field("TextArea", "description", "Description", screen, json!(""), json!({"placeholder": "Optional"})),
            kit::field("TextField", "tags", "Tags", screen, json!(self.tags), json!({"placeholder": "Separated by commas"})),
            kit::field("Checkbox", "isPrivate", "Visibility", screen, json!(self.private), json!({"label": "Private link"})),
        ];
        Page::new("Add Link to LinkAce", kit::form(fields, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let server = self.server.as_ref().map_err(Clone::clone)?;
        kit::typed(screen, payload);
        if verb == "paste" {
            let found = address(&clipboard(ctx).await?).ok_or_else(|| Fault::titled("No URL", "The clipboard holds no web address."))?;
            if !screen["values"].is_object() {
                screen["values"] = json!({});
            }
            screen["values"]["url"] = json!(found);
            return Ok(After::Redraw);
        }
        let given = |key: &str| kit::given(payload, key);
        let Some(url) = address(&given("url")) else {
            return Err(kit::invalid(screen, payload, &[("url", "Enter a full address, for example https://example.com".into())]));
        };
        let body = link(&url, &given("title"), &given("description"), tags(&given("tags")), payload["formValues"]["isPrivate"] == true);
        let title = server.save(body).await?;
        // An empty form, ready for the next link.
        screen["values"] = Value::Null;
        Ok(After::Said("Link Saved".into(), title))
    }
}

async fn quick(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let server = Server::new(payload).map_err(|fault| fault.message)?;
    let typed = text(&payload["argumentValues"], "url").trim().to_owned();
    let url = if typed.is_empty() {
        address(&clipboard(ctx).await?).ok_or("There is no web address in the clipboard.")?
    } else {
        address(&typed).ok_or("That is not a full web address. Example: https://example.com")?
    };
    let prefs = &payload["preferences"];
    let body = link(&url, "", "", tags(text(prefs, "defaultTags")), prefs["isPrivateByDefault"] == true);
    let title = server.save(body).await.map_err(|fault| format!("{}. {}", fault.title, fault.message))?;
    Ok(sdk::no_view(&format!("Saved to LinkAce: {title}")))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "quick-add-link" {
        return if op == "extension:run-command" { quick(ctx, payload).await } else { Ok(sdk::unchanged()) };
    }
    let prefs = &payload["preferences"];
    let app = LinkAce { server: Server::new(payload), tags: text(prefs, "defaultTags").into(), private: prefs["isPrivateByDefault"] == true };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_split_and_not_repeated() {
        assert_eq!(tags(" a, Б ,б,, \u{1F600},a"), ["a", "Б", "\u{1F600}"]);
        assert!(tags("").is_empty());
    }

    #[test]
    fn only_one_web_address_is_accepted() {
        assert_eq!(address(" https://example.com/a ").as_deref(), Some("https://example.com/a"));
        for bad in ["", "example", "see https://example.com now", "javascript:alert(1)", "file:///etc/passwd", "https://a\nhttps://b"] {
            assert!(address(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn empty_fields_are_not_sent() {
        assert_eq!(link("https://e.example/", "", "", vec![], true), json!({"url": "https://e.example/", "is_private": 1}));
        assert_eq!(link("u", "T", "D", vec!["x".into()], false), json!({"url": "u", "title": "T", "description": "D", "tags": ["x"], "is_private": 0}));
    }
}
