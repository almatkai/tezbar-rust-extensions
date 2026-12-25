//! A link that types a question into a search engine for somebody else.
use crate::kit::{self, Panel};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use url::Url;

const SITE: &str = "https://letmegooglethat.com/";
/// Browsers and chat programs cut longer addresses.
const LONGEST: usize = 1500;

fn link(question: &str) -> Result<String, String> {
    let question = question.split_whitespace().collect::<Vec<_>>().join(" ");
    if question.is_empty() {
        return Err("Type what should be searched for".into());
    }
    let link = Url::parse_with_params(SITE, [("q", question.as_str())]).map_err(|_| "This text cannot be put in a link")?;
    if link.as_str().len() > LONGEST {
        return Err("The text is too long for a link. Shorten it.".into());
    }
    Ok(link.into())
}

fn form(state: &mut Value, text: &str) -> Value {
    let mut view = View::default();
    let make = view.send("Create Link", "make", Value::Null);
    let field = json!({
        "id": "searchQuery", "title": "Search For", "defaultValue": text,
        "placeholder": "What should be searched for", "autoFocus": true,
    });
    let root = ui::node("Form", json!({"actionIds": [make]}), vec![ui::node("Form.TextField", field, vec![])]);
    view.finish(state, "Generate Link", root)
}

/// Copies the link and shows it.
async fn done(ctx: &ExtensionContext, state: &mut Value, question: &str) -> CoreResult {
    let link = link(question)?;
    ui::checked(sdk::copy(ctx, &link).await?, "Tezbar could not write to the clipboard")?;
    let mut view = View::default();
    let actions = vec![
        view.act("Copy Link", "copy", link.clone()),
        view.act("Open Link", "open", link.clone()),
        view.act("Create Another Link", "again", Value::Null),
    ];
    let back = view.hook("again", Value::Null);
    let markdown = format!("# Link copied\n\n**{}**\n\n{}", ui::escape_markdown(&ui::clean_line(question, 400)), kit::fenced(&link));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    let reply = view.finish(state, "Generate Link", root);
    Ok(kit::with_notice(reply, "Link copied", true))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            let asked = kit::argument(payload, "generate");
            if asked.is_empty() {
                return Ok(form(state, ""));
            }
            // A text that cannot become a link stays in the form, where it can be changed.
            match link(&asked) {
                Ok(_) => done(ctx, state, &asked).await,
                Err(reason) => Ok(kit::with_notice(form(state, &asked), &reason, false)),
            }
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, _)) if verb == "make" => done(ctx, state, kit::field(payload, "searchQuery")).await,
            Some((verb, data)) => match kit::common(ctx, &verb, &data).await {
                Some(result) => result,
                None => Ok(form(state, "")),
            },
            None => Ok(sdk::unchanged()),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_character_reaches_the_site() {
        assert_eq!(link("  how to   tie\na tie ").unwrap(), "https://letmegooglethat.com/?q=how+to+tie+a+tie");
        assert_eq!(link("a&b=c+d #1").unwrap(), "https://letmegooglethat.com/?q=a%26b%3Dc%2Bd+%231");
        let link = link("Привет 👔?").unwrap();
        let back = Url::parse(&link).unwrap();
        assert_eq!(back.query_pairs().next().unwrap().1, "Привет 👔?");
    }

    #[test]
    fn nothing_and_too_much_are_refused() {
        assert!(link(" \n ").is_err());
        assert!(link(&"я".repeat(1000)).is_err());
    }
}
