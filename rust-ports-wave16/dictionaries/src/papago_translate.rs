//! Papago Translate: Korean, English and Japanese through the user's own Naver Cloud keys.
use crate::shared::{self, array, list, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::{Body, Request}};

const STORE: &str = "papago-translate";
const API: &str = "https://papago.apigw.ntruss.com";
const REMEMBERED: usize = 200;
const LONGEST: usize = 5000;

/// The settings of the original store Japanese as "pa", which is Punjabi.
fn language(code: &str) -> &str {
    if code == "pa" { "ja" } else { code }
}

fn missing(state: &Value) -> bool {
    shared::pref(state, "clientId").is_empty() || shared::pref(state, "clientSecret").is_empty()
}

async fn call(state: &Value, path: &str, fields: &[(&str, &str)]) -> Result<Value, String> {
    let fields = fields.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
    let mut request = Request::post(format!("{API}{path}"), Value::Null)
        .header("X-NCP-APIGW-API-KEY-ID", shared::pref(state, "clientId"))
        .header("X-NCP-APIGW-API-KEY", shared::pref(state, "clientSecret"));
    request.body = Body::Form(fields);
    let reply = request.send().await?;
    match reply.status {
        400 => Err("Papago cannot translate this text between these languages".into()),
        401 | 403 => Err("Papago does not accept the client ID or secret. Check them in the extension settings.".into()),
        413 => Err("The text is too long for Papago".into()),
        429 => Err("The Papago limit of your account is used up. Try again later.".into()),
        _ => reply.success()?.json(),
    }
}

async fn translate(state: &Value, text: &str) -> Result<String, String> {
    let mut source = language(shared::pref(state, "sourceLanguage")).to_owned();
    let mut target = language(shared::pref(state, "targetLanguage")).to_owned();
    if shared::on(state, "korEngMode") {
        let reply = call(state, "/langs/v1/dect", &[("query", text)]).await?;
        source = ui::clean_line(ui::text(&reply, "langCode"), 20);
        if source.is_empty() || source == "unk" {
            return Err("Papago could not tell which language this is".into());
        }
        target = if source == "ko" { "en" } else { "ko" }.into();
    }
    if source == target {
        return Ok(text.to_owned());
    }
    let reply = call(state, "/nmt/v1/translation", &[("source", &source), ("target", &target), ("text", text)]).await?;
    let translated = ui::bounded(ui::text(&reply["message"]["result"], "translatedText"), 50_000);
    if translated.is_empty() { Err("Papago sent no translation".into()) } else { Ok(translated) }
}

/// Saves a translation. While a sentence is being typed, each version replaces the last one.
async fn remember(ctx: &ExtensionContext, state: &mut Value, text: &str, translated: &str) -> Result<(), String> {
    let last = state["last"].clone();
    let typing = [ui::text(&last, "text"), text].map(str::to_lowercase);
    let grows = !typing[0].is_empty() && (typing[1].starts_with(&typing[0]) || typing[0].starts_with(&typing[1]));
    let entry = json!({"id": shared::new_id(), "text": text, "translated": translated});
    state["last"] = entry.clone();
    let (same, replaced) = (json!(text), if grows { last["id"].clone() } else { Value::Null });
    shared::change(ctx, STORE, move |data| {
        let history = array(data, "history");
        history.retain(|old| old["text"] != same && (replaced.is_null() || old["id"] != replaced));
        history.insert(0, entry);
        history.truncate(REMEMBERED);
        Ok(())
    })
    .await
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let mut view = View::default();
    let query = ui::text(state, "query").to_owned();
    if missing(state) {
        let settings = view.action("Open Extension Settings", "settings", Value::Null);
        let text = "Papago needs a client ID and a client secret of your own Naver Cloud account.";
        let root = shared::search_list(&query, "Type a word or sentence", vec![shared::empty("Set up Papago first", text, &[settings])]);
        return Ok(shared::finish(view, state, "Papago Translate", root));
    }
    let data = sdk::read_store(ctx, STORE).await?;
    let mut rows = vec![];
    for (index, item) in list(&data["history"]).iter().enumerate() {
        let (text, translated) = (ui::text(item, "text"), ui::text(item, "translated"));
        let copy = view.action("Copy Translation", "copy", translated);
        let url = format!("https://papago.naver.com/?st={}", sdk::encode_component(&ui::bounded(text, 400)));
        let open = view.action("Open in Browser", "open", url);
        shared::shortcut(&mut view, &open, false, "o");
        let remove = view.action("Remove from History", "remove", item["id"].clone());
        shared::shortcut(&mut view, &remove, false, "x");
        let clear = view.action("Clear History", "clear", Value::Null);
        shared::shortcut(&mut view, &clear, true, "x");
        let settings = view.action("Open Extension Settings", "settings", Value::Null);
        let mut row = ui::list_item(&format!("t-{index}"), &ui::clean_line(text, 300), "", None, vec![copy, open, remove, clear, settings]);
        shared::with_detail(&mut row, &shared::paragraphs(translated));
        rows.push(row);
    }
    let found = !rows.is_empty();
    let mut body = vec![];
    if let Some(error) = state["error"].as_str() {
        let title = "Not translated";
        body.push(if found { shared::trouble_row(&mut view, title, error) } else { shared::trouble(&mut view, title, error) });
    } else if !found {
        body.push(shared::empty("Papago Translate", "Type a word or sentence to translate it.", &[]));
    }
    // The newest translation comes first, so it is the selected row while typing.
    if found {
        body.push(ui::section("Translations", rows));
    }
    let mut root = shared::search_list(&query, "Type a word or sentence", body);
    root["props"]["isShowingDetail"] = json!(found);
    Ok(shared::finish(view, state, "Papago Translate", root))
}

async fn find(ctx: &ExtensionContext, state: &mut Value) -> Result<(), String> {
    state["error"] = Value::Null;
    let query = ui::text(state, "query").to_owned();
    if query.is_empty() {
        // The next text is a new entry, also when it starts like the last one.
        state["last"] = Value::Null;
    }
    if query.is_empty() || missing(state) || state["last"]["text"] == query {
        return Ok(());
    }
    match translate(state, &query).await {
        Ok(translated) => remember(ctx, state, &query, &translated).await?,
        Err(error) => state["error"] = json!(error),
    }
    Ok(())
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(done) = shared::basic(ctx, &verb, &data).await {
        return done;
    }
    match verb.as_str() {
        "retry" => find(ctx, state).await?,
        "remove" | "clear" => {
            let all = verb == "clear";
            let (title, message) = if all {
                ("Clear History", "All saved translations are removed.")
            } else {
                ("Remove from History", "This translation is removed from the history.")
            };
            if !shared::confirm(ctx, title, message, "Remove").await? {
                return Ok(sdk::unchanged());
            }
            shared::change(ctx, STORE, move |store| {
                array(store, "history").retain(|item| !all && item["id"] != data);
                Ok(())
            })
            .await?;
            return Ok(shared::with_toast(show(ctx, state).await?, "Removed", true));
        }
        _ => {}
    }
    show(ctx, state).await
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            let argument = ui::text(&payload["argumentValues"], "initializeText");
            let text = if argument.trim().is_empty() { ui::text(payload, "searchText") } else { argument };
            *state = json!({"prefs": payload["preferences"], "query": ui::clean_line(text, LONGEST)});
        }
        SEARCH => {
            tokio::time::sleep(shared::TYPING_PAUSE).await;
            shared::typed(payload, state, LONGEST);
        }
        ACT => return act(ctx, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    find(ctx, state).await?;
    show(ctx, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wrong_code_for_japanese_is_corrected() {
        assert_eq!(["pa", "ko", "en", ""].map(language), ["ja", "ko", "en", ""]);
    }

    #[test]
    fn both_keys_are_needed() {
        let keys = |id: &str, secret: &str| missing(&json!({"prefs": {"clientId": id, "clientSecret": secret}}));
        assert!(!keys("a", "b") && keys("a", " ") && keys("", "b") && missing(&Value::Null));
    }
}
