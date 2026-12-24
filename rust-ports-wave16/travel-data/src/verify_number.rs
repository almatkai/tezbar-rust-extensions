//! Verify Number: phone numbers and the countries they belong to, from APILayer.
use crate::shared::{self, pairs, Panel, Problem, ACT, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.apilayer.com/number_verification/";
const SITE: &str = "apilayer.com/marketplace/number_verification-api";
const STORE: &str = "countries";
const UNREADABLE: &str = "APILayer sent an answer this extension cannot read";

async fn ask(payload: &Value, path: &str) -> Result<Value, Problem> {
    let key = shared::secret(payload, "api_key", "APILayer", SITE)?;
    let reply = web::Request::get(format!("{API}{path}")).header("apikey", key).timeout(20).send().await?;
    shared::answer(reply, key)
}

/// The countries, asked for once and then kept until the user reloads them.
async fn countries(ctx: &ExtensionContext, payload: &Value, fresh: bool) -> Result<Value, Problem> {
    let mut store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    if !fresh && pairs(&store["countries"]).next().is_some() {
        return Ok(store["countries"].take());
    }
    let mut data = ask(payload, "countries").await?;
    let known = data.as_object_mut().ok_or(UNREADABLE)?;
    known.retain(|_, country| country["country_name"].is_string());
    if known.is_empty() {
        return Err(UNREADABLE.into());
    }
    let kept = data.clone();
    let _ = sdk::update_store(ctx, STORE, move |store| {
        store["countries"] = kept;
        Ok(())
    })
    .await;
    Ok(data)
}

fn country_list(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let mut rows = vec![];
    for (code, country) in pairs(&state["result"]["data"]) {
        let (name, dial) = (ui::text(country, "country_name"), ui::text(country, "dialling_code"));
        let actions = vec![
            view.action("Copy Country Name", "copy", name),
            view.action("Copy Country Code", "copy", code.as_str()),
            view.action("Copy Dialling Code", "copy", dial),
            view.action("Copy All Countries as JSON", "copy-all", Value::Null),
            view.action("Reload Countries", "reload", Value::Null),
        ];
        let mut row = ui::list_item(code, &format!("{name} | {code}"), dial, None, actions);
        row["props"]["keywords"] = json!([dial, dial.trim_start_matches('+')]);
        row["props"]["icon"] = json!(shared::flag(code));
        rows.push(row);
    }
    let title = format!("{} countries", rows.len());
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search country"}), vec![ui::section(&title, rows)]);
    shared::finish(view, state, "Countries", root)
}

/// The number as the service expects it: digits, with a plus sign when there was one.
fn number(raw: &str) -> Option<String> {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    let known = raw.chars().all(|c| c.is_ascii_digit() || c.is_whitespace() || "+-()./\u{2011}\u{2013}".contains(c));
    let plus = if raw.trim_start().starts_with('+') { "+" } else { "" };
    (known && !digits.is_empty() && digits.len() <= 20).then(|| format!("{plus}{digits}"))
}

async fn validate(payload: &Value) -> Result<Value, Problem> {
    let raw = shared::argument(payload, "number");
    let number = number(&raw).ok_or("This is not a phone number. Type digits, best with the country code, such as +14155552671.")?;
    let answer = ask(payload, &shared::address("validate", &[("number", &number)])).await?;
    match answer["valid"].is_boolean() {
        true => Ok(answer),
        false => Err(UNREADABLE.into()),
    }
}

fn number_page(state: &mut Value, asked: &str) -> Value {
    let data = state["result"]["data"].clone();
    let mut view = ui::View::default();
    let json = serde_json::to_string_pretty(&data).unwrap_or_default();
    let actions = [view.action("Copy All as JSON", "copy", json), view.action("Refresh", "refresh", Value::Null)];
    let valid = data["valid"] == true;
    let verdict = if valid { "✅ This number is valid." } else { "❌ This number is not valid." };
    let mut panel = Panel::detail();
    panel.known("Number", ui::text(&data, "number"));
    panel.known("Valid", if valid { "Yes" } else { "No" });
    for (title, key) in [
        ("Local Format", "local_format"),
        ("International Format", "international_format"),
        ("Country Prefix", "country_prefix"),
        ("Country Code", "country_code"),
        ("Country Name", "country_name"),
        ("Location", "location"),
        ("Carrier", "carrier"),
        ("Line Type", "line_type"),
    ] {
        panel.known(title, shared::plain(&data[key]));
    }
    let root = panel.page(&format!("# {}\n\n{verdict}", shared::safe(asked)), &actions);
    shared::finish(view, state, "Validate Number", root)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        RUN => ("refresh".to_owned(), Value::Null),
        ACT => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    if let Some(reply) = shared::common(ctx, &verb, &data).await {
        return reply;
    }
    let list = command == "countries";
    match verb.as_str() {
        "copy-all" => return ui::copy_text(ctx, &state["result"]["data"].to_string(), "Copied all countries").await,
        // The countries on screen stay when they cannot be loaded again.
        "reload" => {
            let data = countries(ctx, payload, true).await.map_err(|problem| problem.text)?;
            *state = json!({"result": {"data": data}});
            return Ok(shared::notify(country_list(state), "Countries reloaded", true));
        }
        "refresh" if list => *state = json!({"result": shared::outcome(countries(ctx, payload, false).await)}),
        "refresh" => *state = json!({"result": shared::outcome(validate(payload).await)}),
        _ => {}
    }
    Ok(match (state["result"]["data"].is_object(), list) {
        (false, true) => shared::failure(state, "Countries", "Could not load the countries"),
        (false, false) => shared::failure(state, "Validate Number", "Could not check this number"),
        (true, true) => country_list(state),
        (true, false) => number_page(state, &shared::argument(payload, "number")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_lose_their_decoration() {
        for (raw, expected) in [("+1 (415) 555-2671", "+14155552671"), ("8 701 000.00.00", "87010000000"), ("0", "0")] {
            assert_eq!(number(raw).as_deref(), Some(expected));
        }
        for bad in ["", "+", "call me", "123;DROP", "12&number=5", "📞", "111111111111111111111", "٣٤٥"] {
            assert_eq!(number(bad), None, "{bad}");
        }
    }
}
