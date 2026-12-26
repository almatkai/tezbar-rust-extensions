//! Pastes a random excuse. The collection is read from the original extension's own file and kept.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const STORE: &str = "excuses";

/// The texts in double quotes of a small TypeScript list. JSON has the same rules for them.
fn entries(source: &str) -> Vec<String> {
    let (mut found, mut rest) = (vec![], source);
    while let Some(start) = rest.find('"') {
        let mut parts = serde_json::Deserializer::from_str(&rest[start..]).into_iter::<String>();
        let Some(Ok(entry)) = parts.next() else { break };
        rest = &rest[start + parts.byte_offset()..];
        let entry = kit::line(&entry);
        if !entry.is_empty() {
            found.push(entry);
        }
    }
    found
}

async fn collection(ctx: &ExtensionContext) -> Result<Vec<String>, String> {
    // A damaged store is simply filled again.
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let known: Vec<String> = kit::array(&saved["entries"]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
    if !known.is_empty() {
        return Ok(known);
    }
    let address = format!("{}/designer-excuses/src/excuses.ts", kit::UPSTREAM);
    let reply = Request::get(address).limit(256 * 1024).send().await?.success()?;
    let found = entries(&reply.text());
    if found.is_empty() {
        return Err("The list of excuses could not be read. Try again later.".into());
    }
    let keep = found.clone();
    kit::change(ctx, STORE, move |store| {
        *store = json!({"entries": keep});
        Ok(())
    })
    .await?;
    Ok(found)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let excuses = collection(ctx).await?;
    let excuse = &excuses[kit::random(excuses.len())];
    // Tezbar copies the text first and leaves it on the clipboard.
    let pasted = ctx.host("host.clipboard.pasteText", json!({"text": excuse})).await?;
    ui::checked(pasted, "Tezbar could not paste the excuse")?;
    Ok(sdk::no_view("Pasted your excuse"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_texts_are_read() {
        let source = "const a = [\n  \"It's one\",\n  \"two \\\"2\\\"\",\n  \"\",\n  \"три 🎨\",\n];\nexport default a;\n";
        assert_eq!(entries(source), ["It's one", "two \"2\"", "три 🎨"]);
        assert_eq!(entries("<html>").len(), 0);
        assert_eq!(entries("\"open"), Vec::<String>::new());
        assert_eq!(entries("\"a\", \"open"), ["a"]);
    }
}
