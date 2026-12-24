//! BC Assessment: finds a property in British Columbia by its address.
use crate::kit::{self, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const SITE: &str = "https://www.bcassessment.ca/Property";
const TITLE: &str = "Search Address";
const SHORTEST: usize = 3;

/// The id in the property's address is Base64 text; anything else could lead to another page.
fn property(raw: &Value) -> Option<Value> {
    let (label, id) = (ui::clean_line(ui::text(raw, "label"), 300), ui::text(raw, "value"));
    let plain =
        (1..=200).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=-_".contains(&b));
    let place = ui::clean_line(ui::text(raw, "gid"), 100);
    (plain && !label.is_empty()).then(|| json!({"label": label, "id": id, "gid": place}))
}

async fn fetch(query: &str) -> Result<Vec<Value>, String> {
    let url = format!("{SITE}/Search/GetByAddress?addr={}", sdk::encode_component(query));
    let reply = web::Request::get(url).json().await?;
    let rows = reply.as_array().ok_or("BC Assessment has changed its answer format")?;
    Ok(rows.iter().filter_map(property).take(100).collect())
}

fn row(view: &mut View, index: usize, found: &Value) -> Value {
    let (label, id) = (ui::text(found, "label"), ui::text(found, "id"));
    let actions = vec![
        view.action("Open Property", "open", format!("{SITE}/Info/{id}")),
        view.action("Copy Address", "copy", label),
        view.action("Copy Property ID", "copy", id),
    ];
    let place = Some(ui::text(found, "gid")).filter(|text| !text.is_empty());
    ui::list_item(&format!("{index}-{id}"), label, "", place, actions)
}

async fn search(state: &mut Value, query: &str) -> Value {
    let mut view = View::default();
    let blank = |title: &str, text: &str, actions: &[String]| vec![ui::empty("List.EmptyView", title, text, actions)];
    let rows = if query.chars().count() < SHORTEST {
        blank("Search BC Assessment", "Type at least 3 characters of an address", &[])
    } else {
        match fetch(query).await {
            Ok(found) if !found.is_empty() => {
                found.iter().enumerate().map(|(index, found)| row(&mut view, index, found)).collect()
            }
            other => {
                let refresh = [view.action("Refresh", "refresh", Value::Null)];
                match other {
                    Err(reason) => blank("Search failed", &reason, &refresh),
                    Ok(_) => blank("No matching addresses", "Try only the number and street", &refresh),
                }
            }
        }
    };
    state["query"] = json!(query);
    let props = json!({
        "searchText": query,
        "searchBarPlaceholder": "Address in British Columbia",
        "filtering": false,
        "__hasServerSearch": true,
    });
    kit::finish(view, state, TITLE, ui::node("List", props, rows))
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        RUN => {
            let query = ui::clean_line(kit::argument(payload, "address"), 300);
            Ok(search(state, &query).await)
        }
        SEARCH => {
            let query = ui::clean_line(ui::text(payload, "searchText"), 300);
            tokio::time::sleep(kit::TYPING_PAUSE).await;
            Ok(search(state, &query).await)
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "open" => ui::open_url(ctx, text).await,
                "copy" => ui::copy_text(ctx, text, "Copied").await,
                _ => {
                    let query = ui::text(state, "query").to_owned();
                    Ok(search(state, &query).await)
                }
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unusable_matches_are_dropped() {
        let row = |label: &str, value: &str| property(&json!({"label": label, "value": value, "gid": null}));
        assert_eq!(row(" 1055 GEORGIA  ST W ", "RDAwMDFTOUU5Rw==").unwrap()["id"], "RDAwMDFTOUU5Rw==");
        for (label, value) in
            [("", "abc="), ("Somewhere", ""), ("Somewhere", "a..b"), ("Somewhere", "a?b"), ("Somewhere", "дом")]
        {
            assert!(row(label, value).is_none(), "{label} {value}");
        }
        assert!(property(&json!(null)).is_none());
    }
}
