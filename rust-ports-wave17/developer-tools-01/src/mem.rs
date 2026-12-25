//! Creates a note in Mem. The address the original used was switched off, so notes go to the
//! current one, which knows only the text of a note.
use crate::kit::{self, After, App, Fault, Page, Service, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

/// The service refuses longer notes.
const LONGEST: usize = 200_000;
const KEYS: (&str, &str) = ("Read How to Get a Key", "https://docs.mem.ai/api-reference/overview/authentication");

struct Mem;

impl App for Mem {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let hint = json!({"placeholder": "Start typing your mem here", "enableMarkdown": true});
        let actions = vec![view.submit("Create Mem", "create", Value::Null)];
        Page::new("Create Mem", kit::form(vec![
            kit::field("TextArea", "content", "Content", screen, json!(""), hint),
            kit::describe("", "Markdown is supported. The first line becomes the title."),
        ], actions))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "create" {
            return Err(Fault::unknown());
        }
        kit::typed(screen, payload);
        let content = kit::entry(payload, "content");
        if content.is_empty() {
            return Err(kit::invalid(screen, payload, &[("content", "Write something first".into())]));
        }
        if content.len() > LONGEST {
            return Err(kit::invalid(screen, payload, &[("content", "Mem takes at most 200,000 characters in one note".into())]));
        }
        let hint = "Add your Mem API key in the extension settings. Mem calls it an API key; the setting is named API Token.";
        let token = kit::secret(payload, "apiToken", "Add Your Mem API Key", hint, Some(KEYS))?;
        let mem = Service::new("Authorization", format!("Bearer {token}"), &token);
        let note = mem.send(Method::POST, "https://api.mem.ai/v2/notes", Some(json!({"content": content}))).await?;
        let title = kit::short(kit::text(&note, "title"));
        let message = if title.is_empty() { "Your note is in Mem.".to_owned() } else { format!("\"{title}\" is in Mem.") };
        Ok(After::Finished(json!({"title": "Mem Created", "message": message, "links": [["Open Mem", "https://mem.ai"]]})))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Mem, ctx, op, payload, state).await
}