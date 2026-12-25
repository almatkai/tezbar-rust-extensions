//! Opens a code snippet in the image editor of CodeSnap.dev.
use crate::kit::{self, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

struct CodeSnap;

/// Windows hands no longer link to the browser.
const LONGEST: usize = if cfg!(windows) { 2081 } else { 4096 };

/// The editor's address with the snippet in it, or `None` when the code is too long for one.
fn address(code: &str, name: &str) -> Option<String> {
    let encode = sdk::encode_component;
    web::safe_link(&format!("https://codesnap.dev/editor?code={}&name={}&tag=Raycast", encode(code), encode(name))).filter(|link| link.len() <= LONGEST)
}

impl App for CodeSnap {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let code = kit::clipboard(ctx).await;
        screen["code"] = json!(ui::bounded(&code.replace("\r\n", "\n"), 100_000));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let actions = vec![view.submit("Create Snippet", "create", Value::Null)];
        Page::new("Create Image From Code", kit::form(vec![
            kit::describe("", "Prepare your code snippet. CodeSnap.dev opens in the browser, where you can edit the image."),
            kit::field("TextField", "name", "Name of Your Code Snippet", screen, json!("CodeSnap Raycast Snippet"), json!({"placeholder": "Enter name"})),
            kit::field("TextArea", "code", "Your Code", screen, screen["code"].clone(), json!({"placeholder": "Paste your code here"})),
        ], actions))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "create" {
            return Err(Fault::unknown());
        }
        kit::typed(screen, payload);
        let (name, code) = (kit::entry(payload, "name"), kit::text(&payload["formValues"], "code"));
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Enter a name".to_owned()));
        }
        if code.trim().is_empty() {
            errors.push(("code", "Enter some code".to_owned()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let Some(link) = address(code, name) else {
            ui::checked(sdk::copy(ctx, code).await?, "Tezbar could not write to the clipboard")?;
            ui::open_url(ctx, "https://codesnap.dev/editor").await?;
            return Ok(After::Said("Paste Your Code in the Browser".into(), "It is too long for a link, so it is on your clipboard now.".into()));
        };
        ui::open_url(ctx, &link).await?;
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&CodeSnap, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_snippet_is_part_of_the_address() {
        assert_eq!(address("a=1 & \"ы\"\n", "My #1").unwrap(), "https://codesnap.dev/editor?code=a%3D1%20%26%20%22%D1%8B%22%0A&name=My%20%231&tag=Raycast");
        assert_eq!(address(&"x".repeat(5000), "n"), None);
    }
}