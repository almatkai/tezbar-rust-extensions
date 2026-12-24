//! .NET docs: the API browser of Microsoft Learn, for one version or all of them.
use crate::docs::{self, Listing, Step};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SEARCH: &str = "https://learn.microsoft.com/api/apibrowser/dotnet/search";
const WEBSITE: &str = "https://learn.microsoft.com/en-us/dotnet/api/";
/// The most rows the service returns at once, and the most that are shown.
const BATCH: usize = 25;
const MOST: usize = 500;
/// Family name, prefix of the identifier, and versions from new to old.
const FAMILIES: [(&str, &str, &str); 4] = [
    (".NET", "net", "11.0 10.0 9.0 8.0 7.0 6.0 5.0"),
    (".NET Core", "netcore", "3.1 3.0 2.2 2.1 2.0 1.1 1.0"),
    (".NET Framework", "netframework", "4.8.1 4.8 4.7.2 4.7.1 4.7 4.6.2 4.6.1 4.6 4.5.2 4.5.1 4.5 4.0 3.5 3.0 2.0 1.1"),
    ("ASP.NET Core", "aspnetcore", "11.0 10.0 9.0 8.0 7.0 6.0 5.0 3.1 3.0 2.2 2.1 2.0 1.1 1.0"),
];

fn is_version(id: &str) -> bool {
    let known = |(_, prefix, versions): &(_, &str, &str)| {
        id.strip_prefix(prefix).and_then(|rest| rest.strip_prefix('-')).is_some_and(|v| versions.split(' ').any(|known| known == v))
    };
    FAMILIES.iter().any(known)
}

fn menu(view: &mut ui::View, chosen: &str) -> Value {
    let mut menu = view.dropdown("Version", chosen, "version", [("all", "All APIs")].into_iter());
    let groups = FAMILIES.iter().map(|(name, prefix, versions)| {
        let option = |v: &str| {
            let props = json!({"value": format!("{prefix}-{v}"), "title": format!("{name} {v}")});
            ui::node("List.Dropdown.Item", props, vec![])
        };
        ui::node("List.Dropdown.Section", json!({"title": name}), versions.split(' ').map(option).collect())
    });
    if let Some(children) = menu["children"].as_array_mut() {
        children.extend(groups);
    }
    menu
}

fn entry(result: &Value, version: &str) -> Option<Value> {
    let mut url = Url::parse(&format!("https://learn.microsoft.com/en-us{}", ui::text(result, "url"))).ok()?;
    if version != "all" {
        url.query_pairs_mut().append_pair("view", version);
    }
    let title = ui::clean_line(ui::text(result, "displayName"), 300);
    let ours = url.host_str() == Some("learn.microsoft.com") && url.path().starts_with("/en-us/dotnet/");
    (ours && !title.is_empty()).then(|| {
        json!({"title": title, "subtitle": ui::clean_line(ui::text(result, "description"), 500),
            "kind": ui::clean_line(ui::text(result, "itemType"), 100), "url": url.as_str()})
    })
}

/// One batch of results, and whether there are more.
async fn search(query: &str, version: &str, skip: usize) -> Result<(Vec<Value>, bool), String> {
    let mut url = format!("{SEARCH}?api-version=0.2&locale=en-us&search={}", docs::encode(query));
    if version != "all" {
        url.push_str(&format!("&$filter={}", docs::encode(&format!("monikers/any(t: t eq '{version}')"))));
    }
    if skip > 0 {
        url.push_str(&format!("&$top={BATCH}&$skip={skip}"));
    }
    let data: Value = web::Request::get(url).timeout(15).json().await?;
    let results = data["results"].as_array().ok_or("The search of Microsoft Learn sent an unexpected answer")?;
    let more = data["@nextLink"].is_string() && results.len() == BATCH;
    Ok((results.iter().filter_map(|r| entry(r, version)).collect(), more))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(_) => {}
        Step::Verb(verb, _) if verb == "version" => docs::choose(ctx, state, "version", payload).await?,
        Step::Verb(..) => return Ok(sdk::unchanged()),
    }
    docs::pause(op).await;
    let version = docs::choice(ctx, state, "version", "all").await;
    let version = if is_version(&version) { version } else { "all".to_owned() };
    let query = ui::text(state, "query").to_owned();
    let more = op == "extension:load-more";
    if more && state["more"] != true {
        return Ok(sdk::unchanged());
    }
    let skip = if more { state["skip"].as_u64().unwrap_or(0) as usize } else { 0 };
    let mut rows = if more { docs::list(&state["rows"]).to_vec() } else { vec![] };
    let found = match query.as_str() {
        "" => Ok((vec![], false)),
        words => search(words, &version, skip).await,
    };
    let found = match found {
        Ok((found, more)) => {
            rows.extend(found);
            let mut seen = std::collections::HashSet::new();
            rows.retain(|row| seen.insert(ui::text(row, "url").to_owned()));
            state["skip"] = (skip + BATCH).into();
            state["more"] = (more && skip + BATCH < MOST).into();
            state["rows"] = rows.clone().into();
            Ok(rows)
        }
        // The rows on screen stay, and the next scroll tries again.
        Err(reason) if more => return Err(reason),
        Err(reason) => {
            state["more"] = false.into();
            Err(reason)
        }
    };
    state["shown"] = MOST.into();
    let mut view = ui::View::default();
    let listing = Listing {
        title: ".NET Documentation",
        placeholder: "Search the .NET API documentation",
        nothing: "Type to search the .NET APIs",
        dropdown: Some(menu(&mut view, &version)),
        offline: query.is_empty(),
        ..Listing::default()
    };
    let mut reply = docs::show_hits(view, state, listing, found, WEBSITE, |view, entry| {
        docs::link_row(view, entry, Some(ui::text(entry, "kind")))
    });
    if state["more"] == true {
        reply["root"]["props"]["__hasMore"] = true.into();
        reply["root"]["props"]["pagination"] = json!({"hasMore": true});
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_open_the_chosen_version() {
        let result = json!({"displayName": "List<T>", "url": "/dotnet/api/system.list-1#x", "itemType": "Class", "description": null});
        let one = entry(&result, "net-8.0").unwrap();
        assert_eq!(one["url"], "https://learn.microsoft.com/en-us/dotnet/api/system.list-1?view=net-8.0#x");
        let all = entry(&result, "all").unwrap();
        assert_eq!(all["url"], "https://learn.microsoft.com/en-us/dotnet/api/system.list-1#x");
        assert_eq!((ui::text(&all, "subtitle"), ui::text(&all, "kind")), ("", "Class"));
        for (name, url) in [("", "/dotnet/api/x"), ("x", ""), ("x", "@evil.example/"), ("x", "/../../x"), ("x", "/azure/x")] {
            assert!(entry(&json!({"displayName": name, "url": url}), "all").is_none(), "{name} {url}");
        }
    }

    #[test]
    fn versions_are_known() {
        for id in ["net-7.0", "netcore-3.1", "netframework-4.7.2", "aspnetcore-1.0"] {
            assert!(is_version(id), "{id}");
        }
        for id in ["all", "", "net-", "net-3.1", "net-7.0' or 1 eq 1"] {
            assert!(!is_version(id), "{id}");
        }
    }
}
