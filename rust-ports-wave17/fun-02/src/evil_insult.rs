//! Evil Insult: one random insult from the Evil Insult Generator.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::Request};

const TITLE: &str = "Evil Insult";
const API: &str = "https://evilinsult.com/generate_insult.php?lang=en&type=json";

async fn draw(state: &mut Value) -> Value {
    let loaded = match shared::send(TITLE, Request::get(API)).await.and_then(|reply| reply.json()) {
        // Some entries of the service carry HTML entities.
        Ok(found) => Ok((plain(ui::text(&found, "insult")), found)),
        Err(error) => Err(error),
    };
    let (insult, found) = match loaded {
        Ok((insult, found)) if !insult.is_empty() => (insult, found),
        Ok(_) => return shared::failed(state, TITLE, "the service sent no insult"),
        Err(error) => return shared::failed(state, TITLE, &error),
    };
    let mut view = View::default();
    let actions = [
        view.action("Generate New Insult", "refresh", Value::Null),
        shared::shortcut(&mut view, "Copy Insult", "copy", json!(insult), &["cmd"], "c"),
        shared::shortcut(&mut view, "Paste Insult in Active App", "paste", json!(insult), &["cmd"], "v"),
    ];
    let facts = [
        ("Number", shared::show(&found["number"])),
        ("Date", shared::show(&found["created"])),
        ("Created By", shared::show(&found["createdby"])),
        ("Comment", shared::show(&found["comment"])),
    ];
    let root = shared::detail(&format!("## \"{}\"", ui::escape_markdown(&insult)), &actions, shared::labels("Detail", &facts));
    shared::finish(state, view, TITLE, root)
}

/// The text without the five named HTML entities and the usual apostrophe.
fn plain(text: &str) -> String {
    let mut text = ui::clean_line(text, 4000);
    for (entity, sign) in [("&quot;", "\""), ("&#039;", "'"), ("&#39;", "'"), ("&apos;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")] {
        text = text.replace(entity, sign);
    }
    text
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match shared::step(ctx, op, payload, state, json!({"at": "insult"})).await? {
        shared::Step::Show(_) if op == "extension:run-command" || op == "extension:invoke-action" => Ok(draw(state).await),
        shared::Step::Done(reply) => Ok(reply),
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entities_are_resolved_once() {
        assert_eq!(plain("You &quot;are&quot; &amp;lt; it&#039;s\n🎉"), "You \"are\" &lt; it's 🎉");
        assert_eq!(plain(""), "");
    }
}
