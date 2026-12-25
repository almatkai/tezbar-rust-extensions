//! Statamic Documentation Search: the public search of statamic.dev, for the chosen version.
use crate::kit::{self, Listing, Next, Panel, Shelf, Source};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Mutex};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const STORE: &str = "statamic";
const VERSIONS: Source = Source { url: "https://statamic.dev/versions.json", file: "versions.json", hours: 24, limit: 256 * 1024 };
/// The search-only key that the site gives to every visitor.
const KEY: &str = "a8b8f82076221f9595dceca971be29c36cbccd772de5dbdb7f43dfac41557f95";

static KNOWN: Shelf<Vec<Version>> = Mutex::new(BTreeMap::new());

#[derive(Debug, PartialEq)]
struct Version {
    id: String,
    label: String,
    site: String,
}

fn versions(bytes: &[u8]) -> Result<Vec<Version>, String> {
    let odd = "The list of Statamic versions cannot be read";
    let all: Value = serde_json::from_slice(bytes).map_err(|_| odd)?;
    let read = |entry: &Value| {
        let id = ui::text(entry, "version").to_owned();
        // The version becomes a part of an address.
        let plain = !id.is_empty() && id.len() <= 20 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
        let site = web::safe_link(ui::text(entry, "url")).filter(|site| site.starts_with("https://"))?;
        let stage = if entry["alpha"] == true { "-alpha" } else if entry["beta"] == true { "-beta" } else { "" };
        let label = format!("{}{stage}", ui::clean_line(ui::text(entry, "branch"), 40));
        plain.then(|| Version { label: if label == stage { id.clone() } else { label }, id, site: site.trim_end_matches('/').to_owned() })
    };
    let found: Vec<Version> = kit::list(&all).iter().filter_map(read).collect();
    if found.is_empty() { Err(odd.into()) } else { Ok(found) }
}

/// Rows as (section, row).
fn rows(view: &mut View, answer: &Value, site: &str) -> Result<Vec<(String, Value)>, String> {
    let hits = answer["hits"].as_array().ok_or("The Statamic search sent an answer this extension does not know")?;
    let clean = |text: &str| ui::clean_line(&kit::decode_entities(text), 300);
    let mut rows = vec![];
    for (index, hit) in hits.iter().enumerate() {
        let path = ui::text(hit, "url");
        let Some(address) = path.starts_with('/').then(|| web::safe_link(&format!("{site}{path}"))).flatten() else { continue };
        let (top, inner) = (clean(ui::text(hit, "hierarchy_lvl0")), clean(ui::text(hit, "hierarchy_lvl1")));
        let title = if inner.is_empty() { &top } else { &inner };
        let title = if title.is_empty() { path } else { title };
        let actions = kit::link_actions(view, &address);
        let row = ui::list_item(&format!("{index}"), title, &clean(ui::text(hit, "search_content")), None, actions);
        rows.push((if top.is_empty() { "Other".into() } else { top }, kit::with_icon(row, "raycast-document")));
    }
    Ok(rows)
}

/// Without a search the index lists its first pages, in place of the list that came with the original.
async fn ask(version: &Version, search: &str) -> Result<Value, String> {
    let address = format!("https://search.statamic.dev/indexes/docs-{}/search", version.id);
    web::Request::post(address, json!({"q": search, "hitsPerPage": 20})).bearer(KEY).json().await
}

async fn show(ctx: &ExtensionContext, state: &mut Value, again: bool) -> CoreResult {
    let mut view = View::default();
    let (mut found, mut trouble, mut choice, mut note) = (vec![], None, None, None);
    match kit::load(ctx, &KNOWN, VERSIONS, again, versions).await {
        Err(reason) => trouble = Some(reason),
        Ok((all, remark)) => {
            note = remark;
            if let Some(chosen) = all.iter().find(|version| version.id == ui::text(state, "version")).or(all.first()) {
                let options = all.iter().map(|version| (version.id.as_str(), version.label.as_str()));
                choice = Some(kit::dropdown(&mut view, "Select version", &chosen.id, "version", options));
                match ask(chosen, kit::search(state)).await.and_then(|answer| rows(&mut view, &answer, &chosen.site)) {
                    Ok(rows) => found = rows,
                    Err(reason) => trouble = Some(reason),
                }
            }
        }
    }
    let ways = vec![view.act("Open Documentation", "open", "https://statamic.dev/")];
    let listing = Listing {
        title: "Statamic Documentation",
        hint: "Search the documentation",
        dropdown: choice,
        rows: kit::sections(found),
        empty: match &trouble {
            Some(reason) => ("The Search Failed", reason),
            None => ("Nothing Found", "Try other words or another version."),
        },
        ways,
        ..Default::default()
    };
    let reply = kit::finish(view, state, listing);
    Ok(note.into_iter().fold(reply, |reply, note| kit::with_notice(reply, &note, false)))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match kit::begin(ctx, op, payload, state).await {
        Next::Done(result) => result,
        Next::Draw(again) => {
            if op == "extension:run-command" {
                // Without the saved choice the newest version is shown.
                state["version"] = sdk::read_store(ctx, STORE).await.unwrap_or_default()["version"].clone();
            }
            show(ctx, state, again).await
        }
        Next::Act(..) => {
            let chosen = ui::text(&payload["formValues"], "value").to_owned();
            state["version"] = json!(chosen);
            let saved = sdk::update_store(ctx, STORE, move |store| {
                *store = json!({"version": chosen});
                Ok(())
            });
            let saved = saved.await;
            let reply = show(ctx, state, false).await?;
            Ok(if saved.is_ok() { reply } else { kit::with_notice(reply, "This choice could not be saved for the next time", false) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_checked() {
        let text = r#"[{"version":"7","branch":"7.x","url":"https://next.example/","beta":true},{"version":"6","branch":"","url":"https://a.example"},
            {"version":"../x","branch":"x","url":"https://a.example"},{"version":"5","url":"http://a.example"},{"version":4},null]"#;
        let found = versions(text.as_bytes()).unwrap();
        let brief: Vec<_> = found.iter().map(|v| (v.id.as_str(), v.label.as_str(), v.site.as_str())).collect();
        assert_eq!(brief, [("7", "7.x-beta", "https://next.example"), ("6", "6", "https://a.example")]);
        for bad in ["[]", "{}", "<html>", ""] {
            assert!(versions(bad.as_bytes()).is_err());
        }
    }

    #[test]
    fn hits_become_rows_in_sections() {
        let mut view = View::default();
        let answer = json!({"hits": [
            {"hierarchy_lvl0": "Поля &amp; типы", "hierarchy_lvl1": "", "search_content": "It&#039;s\nhere", "url": "/a#b"},
            {"hierarchy_lvl0": "", "hierarchy_lvl1": "Inner", "search_content": null, "url": "/c"},
            {"url": "https://evil.example/"}, {"url": "@evil.example/"}, {}, 5,
        ]});
        let found = rows(&mut view, &answer, "https://a.example").unwrap();
        let brief: Vec<_> = found.iter().map(|(name, row)| (name.as_str(), ui::text(&row["props"], "title"), ui::text(&row["props"], "subtitle"))).collect();
        assert_eq!(brief, [("Поля & типы", "Поля & типы", "It's here"), ("Other", "Inner", "")]);
        assert!(rows(&mut view, &json!({"message": "no"}), "https://a.example").is_err());
    }
}
