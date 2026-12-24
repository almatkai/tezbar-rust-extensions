//! cl1p.net: publishes text under a name. The page is destroyed when somebody opens it.
use crate::kit::{self, confirm, copy, text, After, App, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const NO_KEY: &str = "Add your cl1p.net API token in the extension settings. The Preferences page of cl1p.net shows it.";

struct Cl1p {
    key: Result<String, Fault>,
}

/// The name of a page, as it goes into its address.
fn page_name(typed: &str) -> Result<String, Fault> {
    let name = typed.trim().trim_start_matches('/').trim();
    if name.is_empty() {
        return Err("Enter a name for the note".into());
    }
    if name.chars().count() > 200 || name.chars().any(char::is_control) {
        return Err("Choose a shorter name for the note, on one line".into());
    }
    if name.chars().all(|c| c == '.') {
        return Err("A name cannot consist of dots only".into());
    }
    Ok(sdk::encode_component(name))
}

/// Why the service refused. It answers with plain text or with a web page.
fn refusal(reply: web::Reply, key: &str) -> Fault {
    let body = reply.text();
    let said = ui::bounded(&ui::clean_line(&body, 10_000).replace(key, "***"), 300);
    let status = reply.status;
    if matches!(status, 401 | 403) {
        return Fault::setup("cl1p.net rejected your API token. Check it in the extension settings.");
    }
    if status == 429 || status >= 500 {
        return reply.success().err().unwrap_or_default().into();
    }
    if said.is_empty() || body.contains('<') {
        return format!("cl1p.net did not save the text (HTTP {status}). The name may already be in use.").into();
    }
    format!("cl1p.net says: {said}").into()
}

impl Cl1p {
    /// Asks, publishes and copies. `None` means that the user said no.
    async fn publish(&self, ctx: &ExtensionContext, typed: &str, content: &str) -> Result<Option<(String, String)>, Fault> {
        let key = self.key.clone()?;
        let name = page_name(typed)?;
        let link = format!("https://cl1p.net/{name}");
        let size = kit::plural(content.chars().count(), "character");
        let question = format!("{size} will be readable at\n{link}\n\nWhoever opens the address first sees the text, and then it is destroyed.");
        if !confirm(ctx, "Publish this text?", &question, "Publish").await? {
            return Ok(None);
        }
        let body = web::Body::Bytes(content.as_bytes().to_vec(), "text/html; charset=UTF-8".into());
        let request = web::Request::new(Method::POST, format!("https://api.cl1p.net/{name}")).header("cl1papitoken", key.as_str());
        let sent = request.body(body).timeout(60).send().await;
        let reply = sent.map_err(|error| format!("{error} The text may still have been published at {link}"))?;
        if !reply.ok() {
            return Err(refusal(reply, &key));
        }
        let said = match ui::copy_text(ctx, &link, "").await {
            Ok(_) => "Published. The address is on your clipboard and works once.",
            Err(_) => "Published, but the address could not be copied",
        };
        Ok(Some((link, said.into())))
    }
}

impl App for Cl1p {
    fn home(&self, _command: &str) -> Value {
        json!({"kind": "form"})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "form" {
            self.key.clone()?;
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "done" {
            let link = text(screen, "link");
            let actions = vec![copy(view, "Copy Address", link, "Address copied"), view.action("Publish More Text", "again", Value::Null)];
            let markdown = format!("# Published\n\n{}\n\nThe page opens once. If you open it yourself, nobody else can read it.", ui::escape_markdown(link));
            return ("Save to cl1p.net".into(), kit::page(&markdown, actions));
        }
        let actions = vec![view.submit("Save to cl1p.net", "save", Value::Null)];
        let fields = vec![
            kit::describe("", "The text gets the address cl1p.net/name. It is destroyed after somebody opens it once."),
            kit::field("TextField", "title", "Note Name", json!({"placeholder": "my-note", "required": true})),
            kit::field("TextArea", "content", "Content", json!({"placeholder": "Text to publish", "required": true})),
        ];
        ("Save to cl1p.net".into(), kit::form("Save to cl1p.net", fields, actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, _: &mut Value) -> Result<After, Fault> {
        match verb {
            "save" => {
                let form = &payload["formValues"];
                let content = text(form, "content");
                if content.trim().is_empty() {
                    return Err("Enter the text to publish".into());
                }
                Ok(match self.publish(ctx, text(form, "title"), content).await? {
                    Some((link, said)) => After::Swap(json!({"kind": "done", "link": link}), said),
                    None => After::Reply(sdk::unchanged()),
                })
            }
            "again" => Ok(After::Swap(json!({"kind": "form"}), String::new())),
            _ => Ok(After::Redraw),
        }
    }
}

async fn save_selected(ctx: &ExtensionContext, cl1p: &Cl1p, payload: &Value) -> CoreResult {
    let title = text(&payload["argumentValues"], "title");
    // Find out about a missing token or a bad name before the selection is touched.
    cl1p.key.clone()?;
    page_name(title)?;
    let content = kit::selected(ctx).await.ok_or("No text is selected. Select some in another program first.")?;
    Ok(sdk::no_view(&match cl1p.publish(ctx, title, &content).await? {
        Some((link, said)) => format!("{said} {link}"),
        None => "Nothing was published".into(),
    }))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let cl1p = Cl1p { key: kit::key(payload, "apiToken", NO_KEY) };
    match (command, op) {
        ("save-selected", "extension:run-command") => save_selected(ctx, &cl1p, payload).await,
        _ => kit::serve(&cl1p, ctx, command, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_fit_into_an_address() {
        assert_eq!(page_name(" //my note/2 ").as_deref(), Ok("my%20note%2F2"));
        assert_eq!(page_name("я🙂").as_deref(), Ok("%D1%8F%F0%9F%99%82"));
        for bad in ["", "  / ", ".", "..", "a\nb"] {
            assert!(page_name(bad).is_err(), "{bad}");
        }
        assert!(page_name(&"я".repeat(201)).is_err());
    }

    #[test]
    fn refusals_are_readable() {
        let with = |status: u16, body: &str| refusal(web::Reply { status, headers: Default::default(), body: body.as_bytes().to_vec() }, "tok-1");
        assert_eq!(with(400, "Title is taken by tok-1").message, "cl1p.net says: Title is taken by ***");
        assert!(with(400, "<html><b>x").message.contains("HTTP 400") && with(409, "").message.contains("already be in use"));
        assert!(with(401, "x").settings && with(503, "x").message.contains("HTTP 503"));
    }
}
