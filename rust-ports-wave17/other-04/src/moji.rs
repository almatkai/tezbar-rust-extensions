//! Moji Dict Search: what a Japanese word means, from mojidict.com.
//!
//! The search the original called no longer exists. The website now asks `union-api`, which finds
//! the same words, and the meanings still come from the same call as before.
use crate::kit::{self, After, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVICE: &str = "MOJi";
const API: &str = "https://api.mojidict.com/parse/functions";
/// The public number of the MOJi website itself, not a key of anybody.
const WEBSITE: &str = "E62VyFVLMiW7kvbtVq3p";
const VERSION: &str = "js2.12.0";

async fn call(function: &str, mut body: Value) -> Result<Value, Fault> {
    body["_ApplicationId"] = json!(WEBSITE);
    body["_ClientVersion"] = json!(VERSION);
    let body = web::Body::Bytes(body.to_string().into_bytes(), "text/plain;charset=UTF-8".into());
    let reply = web::Request::post(format!("{API}/{function}"), Value::Null).body(body).send().await?;
    let mut answer = kit::judge(&reply, SERVICE)?;
    let result = answer.get_mut("result").map(Value::take).ok_or_else(|| kit::unreadable(SERVICE))?;
    if result["code"].as_u64().is_some_and(|code| code != 200) {
        return Err(Fault::titled("Search Failed", "MOJi could not answer this search. Try again later."));
    }
    Ok(result)
}

/// The best match: its id, and the headline that goes with it.
fn best(result: &Value) -> Option<(&str, String)> {
    let hit = result["results"]["search-all"]["result"]["word"]["searchResult"].get(0)?;
    let id = hit["targetId"].as_str()?;
    let known = !id.is_empty() && id.len() <= 100 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    (known || web::safe_link(id).is_some()).then(|| (id, kit::show(&hit["title"])))
}

fn meanings(result: &Value, id: &str) -> Vec<Value> {
    let entry = &result["result"][0];
    let word = &entry["word"];
    let reading = [kit::show(&word["pron"]), kit::show(&word["accent"])].join(" ");
    let name: Vec<String> = [kit::show(&word["spell"]), reading.trim().to_owned()].into_iter().filter(|part| !part.is_empty()).collect();
    let url = format!("https://www.mojidict.com/details/{id}");
    let row = |detail: &Value| json!({"title": kit::show(&detail["title"]), "name": name.join(" | "), "url": url});
    kit::array(&entry["subdetails"]).iter().filter(|detail| !kit::show(&detail["title"]).is_empty()).take(kit::ROWS).map(row).collect()
}

struct Moji;

impl App for Moji {
    fn home(&self, _: &str, payload: &Value) -> Value {
        json!({"search": "remote", "query": ui::clean_line(kit::text(payload, "searchText"), 300)})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        screen["rows"] = json!([]);
        let query = kit::text(screen, "query").to_owned();
        if query.is_empty() {
            return Ok(());
        }
        let found = call("union-api", json!({"functions": [{"name": "search-all", "params": {"text": query, "types": [102]}}]})).await?;
        let Some((id, title)) = best(&found) else { return Ok(()) };
        // Some words are only a link to another page.
        screen["rows"] = if web::safe_link(id).is_some() {
            json!([{"title": title, "name": "", "url": id}])
        } else {
            let word = call("nlt-fetchManyLatestWords", json!({"itemsJson": [{"objectId": id}], "skipAccessories": false})).await?;
            json!(meanings(&word, id))
        };
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let rows: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let (title, url) = (kit::text(row, "title"), kit::text(row, "url"));
                let actions = vec![kit::open(view, "Open in Browser", url), kit::copy(view, "Copy Meaning", title, "Meaning copied")];
                Row { id: &index.to_string(), title, icon: kit::icon("📖", "red"), extras: vec![kit::show(&row["name"])], actions, ..Row::default() }.build()
            })
            .collect();
        let query = kit::text(screen, "query");
        let children = if !rows.is_empty() {
            vec![ui::section(&format!("Results ({})", rows.len()), rows)]
        } else if query.is_empty() {
            vec![kit::nothing("Search a Japanese Word", "Type a word in kana, kanji or rōmaji.", &[])]
        } else {
            let again = kit::refresh(view);
            vec![kit::nothing("No Results", &format!("MOJi knows no word for “{query}”."), &[again])]
        };
        ("Moji".into(), kit::list(children, kit::props(screen, "Search a Japanese word", false)))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Moji, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ids_and_links_are_followed() {
        let hit = |id: Value| json!({"results": {"search-all": {"result": {"word": {"searchResult": [{"targetId": id, "title": "ねこ | 猫 ①"}]}}}}});
        assert_eq!(best(&hit(json!("198919845"))), Some(("198919845", "ねこ | 猫 ①".to_owned())));
        assert!(best(&hit(json!("https://www.mojidict.com/x"))).is_some());
        for bad in [json!("../../evil"), json!(""), json!(5), json!("javascript:x"), Value::Null] {
            assert_eq!(best(&hit(bad.clone())), None, "{bad}");
        }
        assert_eq!(best(&json!([])), None);
    }

    #[test]
    fn a_word_has_one_row_for_each_meaning() {
        let word = json!({"result": [{"word": {"spell": "猫", "pron": "ねこ", "accent": "①"}, "subdetails": [{"title": "猫。"}, {"title": null}, {"title": "艺妓"}]}]});
        let rows = meanings(&word, "1");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], json!({"title": "猫。", "name": "猫 | ねこ ①", "url": "https://www.mojidict.com/details/1"}));
        assert!(meanings(&json!({"result": "x"}), "1").is_empty());
    }
}
