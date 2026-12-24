//! Sends a memo to the personal webhook address that flomo gives every account.
use crate::shared::{self, ACTION, REFRESH, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use tezbar_port_kit::web::Request;

const TITLE: &str = "Send MEMO to flomo";
const STORE: &str = "tags";
const KEPT_TAGS: usize = 100;

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => form(ctx, payload, state).await,
        // Nothing to update while a sent memo is shown.
        REFRESH if state["sent"] == true => Ok(sdk::unchanged()),
        REFRESH => form(ctx, payload, state).await,
        ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else {
                return Ok(sdk::unchanged());
            };
            if let Some(reply) = shared::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "send" => send(ctx, payload, state).await,
                "forget" => {
                    let question = "The tags in your memos stay as they are.";
                    if !shared::confirm(ctx, "Clear the tag history?", question, "Clear").await? {
                        return Ok(sdk::unchanged());
                    }
                    sdk::update_store(ctx, STORE, |saved| {
                        saved["tags"] = json!([]);
                        Ok(())
                    })
                    .await
                    .map_err(|_| "Could not clear the tag history")?;
                    let reply = form(ctx, payload, state).await?;
                    Ok(shared::with_toast(reply, true, "Tag history cleared"))
                }
                _ => form(ctx, payload, state).await,
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

fn address(payload: &Value) -> Result<String, &'static str> {
    let raw = shared::pref(payload, "api");
    if raw.is_empty() {
        return Err("Add your flomo MEMO API address in the extension settings. flomo shows it in its own settings, on the API page.");
    }
    match url::Url::parse(&raw) {
        Ok(url) if url.scheme() == "https" && url.host_str().is_some() => Ok(raw),
        _ => Err("The MEMO API address in the extension settings has to start with https://. Copy it again from the flomo settings."),
    }
}

async fn history(ctx: &ExtensionContext) -> Vec<String> {
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    shared::list(&saved["tags"]).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

async fn form(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    *state = json!({});
    if let Err(problem) = address(payload) {
        return Ok(shared::setup(state, "Connect flomo", problem, Some("https://flomoapp.com")));
    }
    let known = history(ctx).await;
    let mut view = View::default();
    view.submit("Send Memo", "send", Value::Null);
    let mut memo = shared::required(shared::input("Form.TextArea", "content", "MEMO", "", "Write a memo…"));
    memo["props"]["enableMarkdown"] = json!(true);
    let tag = shared::input("Form.TextField", "tag", "Tag", "", "work reading/books");
    let mut fields = vec![
        shared::info(memo, "Markdown works: bold text, bullet lists and numbered lists."),
        shared::info(tag, "Put a space between tags. The # is optional."),
    ];
    if !known.is_empty() {
        let quick = shared::tags("tagHistory", "Quick Tags", &[], &known);
        fields.push(shared::info(quick, "Tags you used before. They are added to the ones typed above."));
        let id = view.action("Clear Tag History", "forget", Value::Null);
        shared::destructive(&mut view, &id);
    }
    view.action("Open Settings", "settings", Value::Null);
    Ok(view.finish(state, TITLE, node("Form", json!({}), fields)))
}

async fn send(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let api = address(payload)?;
    let content = shared::typed(payload, "content");
    if content.is_empty() {
        return Err("Write a memo before sending".into());
    }
    let picks = shared::picked(payload, "tagHistory").join(" ");
    let tags = parse_tags(&format!("{} {picks}", shared::typed(payload, "tag")));
    let body = json!({"content": compose(&content, &tags), "content_type": "markdown"});
    let answer = shared::fetch(Request::post(&api, body), "flomo", &[&api]).await.map_err(|failure| failure.notice())?;
    if answer["code"] != 0 {
        let reason = shared::reason(&answer, &[&api]).unwrap_or_else(|| "It gave no reason.".into());
        return Err(format!("flomo did not save the memo. {reason}"));
    }
    if !tags.is_empty() {
        let used = tags.clone();
        // The memo is saved at this point, so a full disk here is not worth an error.
        let _ = sdk::update_store(ctx, STORE, move |saved| {
            let before = shared::list(&saved["tags"]).iter().filter_map(Value::as_str).map(str::to_owned);
            let mut all = shared::unique(used.into_iter().chain(before));
            all.truncate(KEPT_TAGS);
            saved["tags"] = json!(all);
            Ok(())
        })
        .await;
    }
    *state = json!({"sent": true});
    let actions = [("Write Another Memo", "again", Value::Null), ("Open flomo", "open", json!("https://v.flomoapp.com"))];
    Ok(shared::done(state, "Memo sent to flomo", "# Memo sent\n\nIt is in your flomo account now.", &actions))
}

fn parse_tags(text: &str) -> Vec<String> {
    let clean = |tag: &str| ui::clean_line(tag.trim_start_matches('#'), 200);
    shared::unique(text.split_whitespace().map(clean))
}

fn compose(content: &str, tags: &[String]) -> String {
    if tags.is_empty() {
        return content.to_owned();
    }
    let line: Vec<String> = tags.iter().map(|tag| format!("#{tag}")).collect();
    format!("{content}\n{}", line.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_cleaned_and_unique() {
        assert_eq!(parse_tags("##work  идеи/книги work 🎉 #"), ["work", "идеи/книги", "🎉"]);
        assert!(parse_tags("  ").is_empty());
    }

    #[test]
    fn tags_go_on_their_own_line() {
        assert_eq!(compose("- a\n- b", &parse_tags("x y")), "- a\n- b\n#x #y");
        assert_eq!(compose("Заметка", &[]), "Заметка");
    }

    #[test]
    fn only_secure_addresses_are_used() {
        let given = |api: &str| address(&json!({"preferences": {"api": api}}));
        assert!(given("https://flomoapp.com/iwh/a/b/").is_ok());
        for bad in ["", "flomoapp.com/iwh", "http://flomoapp.com/iwh", "file:///x"] {
            assert!(given(bad).is_err(), "{bad}");
        }
    }
}
