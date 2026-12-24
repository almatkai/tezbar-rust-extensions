//! MUI docs: the search of mui.com for each library, grouped by section, with links to the source.
//! Joy UI and Base UI have left the current index, so they come from the last one that has them.
use crate::{
    algolia,
    docs::{self, Listing, Step},
};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: algolia::Site =
    algolia::Site { app: "TZGZ85B9TB", key: "8177dfb3e2be72b241ffb8c5abafa899", name: "mui.com" };
const WEBSITE: &str = "https://mui.com/";
const SOURCE: &str = "https://github.com/mui/material-ui/tree";

struct Library {
    /// The name of the setting and of the choice in the menu.
    id: &'static str,
    name: &'static str,
    index: &'static str,
    filter: &'static str,
    /// Branch and package folder of the components on GitHub.
    source: Option<&'static str>,
}

const LIBRARIES: [Library; 5] = [
    Library {
        id: "material-ui",
        name: "Material UI",
        index: "material-ui-v9",
        filter: "productId:material-ui",
        source: Some("master/packages/mui-material"),
    },
    Library {
        id: "joy-ui",
        name: "Joy UI",
        index: "material-ui-v8",
        filter: "productId:joy-ui",
        source: Some("v7.x/packages/mui-joy"),
    },
    Library {
        id: "base",
        name: "Base UI",
        index: "material-ui-v6",
        filter: "productId:base-ui",
        source: Some("v6.x/packages/mui-base"),
    },
    Library { id: "mui-x", name: "MUI X", index: "material-ui-v9", filter: "productCategoryId:x", source: None },
    Library {
        id: "system",
        name: "MUI System",
        index: "material-ui-v9",
        filter: "productId:system",
        source: Some("master/packages/mui-system"),
    },
];

fn chosen_libraries(choice: &str, preferences: &Value) -> Vec<&'static Library> {
    let wanted = |library: &&Library| match choice {
        "all" => true,
        "preferences" => preferences[library.id] != false,
        id => library.id == id,
    };
    LIBRARIES.iter().filter(wanted).collect()
}

/// The API pages of components. Each library names this section in its own way.
fn is_api(section: &str) -> bool {
    matches!(section, "Component API" | "APIs") || section.ends_with("> API reference")
}

/// The folder of a component: "Text Field" and "TextField API" both lead to "TextField".
fn source(library: &Library, section: &str, title: &str) -> Option<Value> {
    let package = library.source.filter(|_| section == "Components" || is_api(section))?;
    let folder: String = title.trim_end_matches(" API").split_whitespace().collect();
    let plain = !folder.is_empty() && folder.chars().all(|c| c.is_ascii_alphanumeric());
    plain.then(|| json!({"package": format!("{SOURCE}/{package}/src"), "folder": folder}))
}

fn entry(library: &Library, hit: &Value) -> Option<Value> {
    let level = |n: usize| algolia::clean(&hit["hierarchy"][format!("lvl{n}")]);
    let (section, title) = (level(0), level(1));
    let url = web::safe_link(ui::text(hit, "url"))?;
    // The parts of an API page would only repeat its name.
    if title.is_empty() || (is_api(&section) && !level(2).is_empty()) {
        return None;
    }
    let below: Vec<String> = (2..=6).map(level).filter(|text| !text.is_empty()).collect();
    let subtitle = if below.is_empty() { String::new() } else { format!("\u{203a} {}", below.join(" \u{203a} ")) };
    Some(json!({
        "title": title, "subtitle": subtitle, "url": url, "product": library.name,
        "source": source(library, &section, &title),
        "section": if section.is_empty() { library.name.to_owned() } else { section },
    }))
}

/// Takes the best result of each library in turn, then groups them with at most `limit` in a section.
fn arrange(found: Vec<Vec<Value>>, limit: usize) -> Vec<Value> {
    let longest = found.iter().map(Vec::len).max().unwrap_or(0);
    let mut sizes: HashMap<String, usize> = HashMap::new();
    let mut rows: Vec<Value> = (0..longest)
        .flat_map(|at| found.iter().filter_map(move |list| list.get(at)))
        .filter(|entry| {
            let size = sizes.entry(ui::text(entry, "section").to_owned()).or_default();
            *size += 1;
            *size <= limit
        })
        .cloned()
        .collect();
    docs::group(&mut rows);
    rows
}

async fn search(libraries: &[&Library], query: &str, limit: usize) -> Result<Vec<Value>, String> {
    let ask = |l: &&Library| json!({"indexName": l.index, "query": query, "filters": l.filter, "hitsPerPage": 60});
    let hits = algolia::search(&SITE, libraries.iter().map(ask).collect()).await?;
    let rows = |(library, hits): (&&Library, Vec<Value>)| hits.iter().filter_map(|hit| entry(library, hit)).collect();
    Ok(arrange(libraries.iter().zip(hits).map(rows).collect(), limit))
}

/// Opens the folder of a component, or the folder with all of them when it has another name.
async fn open_source(ctx: &ExtensionContext, source: &Value) -> CoreResult {
    let package = ui::text(source, "package");
    let folder = format!("{package}/{}", ui::text(source, "folder"));
    let reply = web::Request::new(Method::HEAD, &folder).follow().send().await;
    let missing = reply.is_ok_and(|reply| reply.status == 404);
    ui::open_url(ctx, if missing { package } else { &folder }).await
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(_) => {}
        Step::Verb(verb, data) => match verb.as_str() {
            "source" => return open_source(ctx, &data).await,
            "library" => docs::choose(ctx, state, "library", payload).await?,
            "settings" => return docs::open_settings(ctx).await,
            _ => return Ok(sdk::unchanged()),
        },
    }
    docs::pause(op).await;
    let choice = docs::choice(ctx, state, "library", "preferences").await;
    let query = ui::text(state, "query").to_owned();
    let preferences = &payload["preferences"];
    let limit = match ui::text(preferences, "limit") {
        "all" => usize::MAX,
        number => number.parse().unwrap_or(5),
    };
    let libraries = chosen_libraries(&choice, preferences);
    let off = libraries.is_empty();
    let found = if off || query.is_empty() { Ok(vec![]) } else { search(&libraries, &query, limit).await };
    let mut view = ui::View::default();
    let names = LIBRARIES.iter().map(|library| (library.id, library.name));
    let options = [("preferences", "Libraries from Settings"), ("all", "All Libraries")].into_iter().chain(names);
    let mut listing = Listing {
        title: "MUI Documentation",
        placeholder: "Search the MUI documentation",
        nothing: "Type to search",
        dropdown: Some(view.dropdown("Library", &choice, "library", options)),
        offline: off || query.is_empty(),
        ..Listing::default()
    };
    listing.shared = vec![view.action("Open Settings", "settings", Value::Null)];
    if off {
        // "No matches" would hide the real reason.
        state["query"] = "".into();
        listing.nothing = "Every library is switched off. Pick one in the menu or in the settings.";
    }
    let mut reply = docs::show_hits(view, state, listing, found, WEBSITE, |view, entry| {
        let mut item = docs::link_row(view, entry, Some(ui::text(entry, "product")));
        if entry["source"].is_object() {
            let id = view.action("View Source Code", "source", entry["source"].clone());
            if let Some(ids) = item["props"]["actionIds"].as_array_mut() {
                ids.insert(1, id.into());
            }
        }
        item
    });
    if off {
        state["query"] = query.as_str().into();
        reply["root"]["props"]["searchText"] = query.into();
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(choice: &str, preferences: Value) -> Vec<&'static str> {
        chosen_libraries(choice, &preferences).iter().map(|l| l.id).collect()
    }

    #[test]
    fn libraries_follow_the_menu_and_the_settings() {
        let some = json!({"joy-ui": false, "base": false, "mui-x": true});
        assert_eq!(ids("preferences", some), ["material-ui", "mui-x", "system"]);
        assert_eq!(ids("base", json!({"base": false})), ["base"]);
        assert_eq!(ids("all", json!({"base": false})).len(), 5);
        assert!(ids("gone", json!({})).is_empty());
    }

    #[test]
    fn hits_become_rows() {
        let hit = |lvl0: &str, lvl1: &str, lvl2: Value| {
            json!({"url": "https://mui.com/x/", "hierarchy": {"lvl0": lvl0, "lvl1": lvl1, "lvl2": lvl2, "lvl3": null}})
        };
        let row = entry(&LIBRARIES[0], &hit("Components", "Text Field", json!("Sizes &amp; more"))).unwrap();
        assert_eq!((ui::text(&row, "title"), ui::text(&row, "subtitle")), ("Text Field", "\u{203a} Sizes & more"));
        let package = "https://github.com/mui/material-ui/tree/master/packages/mui-material/src";
        assert_eq!(row["source"], json!({"package": package, "folder": "TextField"}));
        let api = entry(&LIBRARIES[2], &hit("Component API", "Button API", Value::Null)).unwrap();
        assert_eq!(api["source"]["folder"], "Button");
        assert!(entry(&LIBRARIES[0], &hit("Component API", "Button API", json!("Import"))).is_none());
        let api = entry(&LIBRARIES[1], &hit("APIs", "Button API", Value::Null)).unwrap();
        assert!(ui::text(&api["source"], "package").contains("mui-joy"));
        assert!(entry(&LIBRARIES[3], &hit("Charts > API reference", "Pie API", json!("Props"))).is_none());
        let chart = entry(&LIBRARIES[3], &hit("", "Charts", Value::Null)).unwrap();
        assert_eq!((&chart["section"], &chart["source"]), (&json!("MUI X"), &Value::Null));
        assert!(source(&LIBRARIES[0], "Components", "../x").is_none());
    }

    #[test]
    fn every_library_gets_a_place() {
        let list = |name: &str, section: &str| -> Vec<Value> {
            (0..4).map(|n| json!({"title": format!("{name}{n}"), "section": section})).collect()
        };
        let rows = arrange(vec![list("a", "C"), list("b", "D"), list("c", "C")], 3);
        assert_eq!(rows.iter().map(|r| ui::text(r, "title")).collect::<Vec<_>>(), ["a0", "c0", "a1", "b0", "b1", "b2"]);
        assert!(arrange(vec![], 5).is_empty());
    }
}
