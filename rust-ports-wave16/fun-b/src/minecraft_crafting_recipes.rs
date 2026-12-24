//! Minecraft Crafting Recipes, from the public PrismarineJS/minecraft-data project. The site that
//! the original read, minecraftcrafting.info, no longer exists.
use crate::shared::{self, Step, PANEL};
use chrono::Utc;
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const DATA: &str = "https://raw.githubusercontent.com/PrismarineJS/minecraft-data/master/data";
const WIKI: &str = "https://minecraft.wiki/w/Special:Search";
const TITLE: &str = "Minecraft Crafting Recipes";
const STORE: &str = "recipes";
const WEEK: i64 = 7 * 86_400;
/// Many items can be made in dozens of ways that differ only in the kind of wood.
const VARIANTS: usize = 6;
const MATERIALS: usize = 40;

// ---- Data ----

/// "1.21.11" as [1, 21, 11]; nothing for "26.2-rc-1" or "24w14a".
fn release(version: &str) -> Option<Vec<u32>> {
    version.split('.').map(|part| part.parse().ok()).collect()
}

/// The newest finished version that has recipes, with the folders of its two files.
fn newest(paths: &Value) -> Option<(String, String, String)> {
    let versions = paths["pc"].as_object()?.iter().filter_map(|(version, files)| {
        let folder = |key: &str| {
            let path = files[key].as_str()?;
            let plain = path.split('/').all(|part| !part.is_empty() && !part.starts_with('.'))
                && path.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b));
            plain.then(|| path.to_owned())
        };
        Some((release(version)?, (version.clone(), folder("recipes")?, folder("items")?)))
    });
    versions.max_by(|a, b| a.0.cmp(&b.0)).map(|(_, found)| found)
}

/// One way to craft: rows of item names, with an empty name for an empty square.
fn way(recipe: &Value, names: &HashMap<i64, String>) -> Option<Value> {
    // Older versions write an ingredient as [id, metadata] or {"id": ...}.
    let name = |slot: &Value| match slot {
        Value::Null => Some(String::new()),
        _ => names.get(&shared::int(slot).or_else(|| shared::int(&slot["id"])).or_else(|| shared::int(&slot[0]))?).cloned(),
    };
    let shaped = recipe["inShape"].is_array();
    let grid: Vec<Vec<String>> = if shaped {
        shared::list(&recipe["inShape"])
            .iter()
            .take(3)
            .map(|line| shared::list(line).iter().take(3).map(name).collect::<Option<_>>())
            .collect::<Option<_>>()?
    } else {
        vec![shared::list(&recipe["ingredients"]).iter().take(9).map(name).collect::<Option<_>>()?]
    };
    let filled = grid.iter().flatten().any(|name| !name.is_empty());
    let makes = shared::int(&recipe["result"]["count"]).unwrap_or(1).clamp(1, 64);
    filled.then(|| json!({"shaped": shaped, "grid": grid, "makes": makes}))
}

/// Every item that can be crafted, by name.
fn compact(recipes: &Value, items: &Value) -> Vec<Value> {
    let names: HashMap<i64, String> = shared::list(items)
        .iter()
        .filter_map(|item| Some((shared::int(&item["id"])?, shared::show(&item["displayName"]))))
        .filter(|(_, name)| !name.is_empty())
        .collect();
    let mut out: Vec<Value> = recipes
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(id, ways)| {
            let name = names.get(&id.parse().ok()?)?;
            let ways: Vec<Value> = shared::list(ways).iter().filter_map(|recipe| way(recipe, &names)).collect();
            (!ways.is_empty()).then(|| json!({"name": name, "ways": ways}))
        })
        .collect();
    out.sort_by(|a, b| ui::text(a, "name").cmp(ui::text(b, "name")));
    out
}

async fn download() -> Result<Value, String> {
    let get = |path: String| async move {
        let request = web::Request::get(format!("{DATA}/{path}")).limit(16 * 1024 * 1024).timeout(30);
        shared::send("GitHub", request).await?.json()
    };
    let changed = "The recipe data has changed and cannot be read";
    let (version, recipes, items) = newest(&get("dataPaths.json".into()).await?).ok_or(changed)?;
    let (recipes, items) = tokio::try_join!(get(format!("{recipes}/recipes.json")), get(format!("{items}/items.json")))?;
    let found = compact(&recipes, &items);
    if found.is_empty() {
        return Err(changed.into());
    }
    Ok(json!({"version": version, "saved": Utc::now().timestamp(), "items": found}))
}

/// The recipes on disk are used for a week, and longer when there is no connection.
async fn load(ctx: &ExtensionContext, fresh: bool) -> Result<Arc<Value>, String> {
    let age = if fresh { shared::FRESH } else { Duration::from_secs(3600) };
    shared::cached("minecraft", age, async {
        let stored = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        let usable = !shared::list(&stored["items"]).is_empty();
        let age = Utc::now().timestamp() - shared::int(&stored["saved"]).unwrap_or(0);
        if usable && !fresh && (0..WEEK).contains(&age) {
            return Ok(stored);
        }
        match download().await {
            Ok(data) => {
                let copy = data.clone();
                // Without the copy the recipes are simply loaded again next time.
                let _ = sdk::update_store(ctx, STORE, move |store| {
                    *store = copy;
                    Ok(())
                })
                .await;
                Ok(data)
            }
            Err(_) if usable && !fresh => Ok(stored),
            Err(reason) => Err(reason),
        }
    })
    .await
}

// ---- Screens ----

fn materials(item: &Value) -> Vec<String> {
    let slots = shared::list(&item["ways"]).iter().flat_map(|way| shared::list(&way["grid"])).flat_map(shared::list);
    let mut seen = BTreeSet::new();
    slots.filter_map(Value::as_str).filter(|name| !name.is_empty() && seen.insert(*name)).map(str::to_owned).collect()
}

/// "2 x Stick" for each material, in the order of the grid.
fn amounts(way: &Value) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = vec![];
    for name in shared::list(&way["grid"]).iter().flat_map(shared::list).filter_map(Value::as_str).filter(|n| !n.is_empty()) {
        match out.iter_mut().find(|(known, _)| known == name) {
            Some((_, count)) => *count += 1,
            None => out.push((name.to_owned(), 1)),
        }
    }
    out
}

/// The grid with a letter for each material and a dot for each empty square.
fn picture(way: &Value) -> String {
    let amounts = amounts(way);
    let sign = |name: &Value| {
        let at = amounts.iter().position(|(known, _)| Some(known.as_str()) == name.as_str());
        at.map_or('.', |at| char::from(b'A' + (at % 26) as u8)).to_string()
    };
    let mut out = String::new();
    if way["shaped"] == true {
        out.push_str("```\n");
        for line in shared::list(&way["grid"]) {
            out.push_str(&shared::list(line).iter().map(sign).collect::<Vec<_>>().join(" "));
            out.push('\n');
        }
        out.push_str("```\n");
    } else {
        out.push_str("In any order:\n");
    }
    for (index, (name, count)) in amounts.iter().enumerate() {
        let sign = if way["shaped"] == true { format!("**{}** = ", char::from(b'A' + (index % 26) as u8)) } else { String::new() };
        out.push_str(&format!("\n- {sign}{} \u{d7} {count}", ui::escape_markdown(name)));
    }
    out.push('\n');
    out
}

fn markdown(item: &Value) -> String {
    let ways = shared::list(&item["ways"]);
    let mut out = format!("# {}\n", ui::escape_markdown(ui::text(item, "name")));
    for (index, way) in ways.iter().take(VARIANTS).enumerate() {
        if ways.len() > 1 {
            out.push_str(&format!("\n### Recipe {}\n", index + 1));
        }
        out.push_str(&format!("\n{}\nMakes {}\n", picture(way), shared::int(&way["makes"]).unwrap_or(1)));
    }
    if ways.len() > VARIANTS {
        let rest = shared::count(ways.len() - VARIANTS, "more recipe");
        out.push_str(&format!("\n{rest} with other materials from the list below.\n"));
    }
    out
}

fn as_text(item: &Value) -> String {
    let way = &item["ways"][0];
    let parts: Vec<String> = amounts(way).iter().map(|(name, count)| format!("{count} x {name}")).collect();
    format!("{} x {}: {}", shared::int(&way["makes"]).unwrap_or(1), ui::text(item, "name"), parts.join(", "))
}

/// Items whose name fits come first, then items made from a material that fits.
fn search<'a>(items: &'a [Value], query: &str) -> Vec<&'a Value> {
    let named = |item: &&Value| shared::matches(ui::text(item, "name"), query);
    let mut found: Vec<&Value> = items.iter().filter(named).collect();
    // An exact name before "Acacia Chest Boat".
    found.sort_by_key(|item| !ui::text(item, "name").eq_ignore_ascii_case(query.trim()));
    found.extend(items.iter().filter(|item| !named(item) && materials(item).iter().any(|name| shared::matches(name, query))));
    found
}

/// The recipe of one material and everything made from it.
fn around<'a>(items: &'a [Value], material: &str) -> Vec<&'a Value> {
    let mut found: Vec<&Value> = items.iter().filter(|item| ui::text(item, "name") == material).collect();
    found.extend(items.iter().filter(|item| materials(item).iter().any(|name| name == material)));
    found
}

fn draw(state: &mut Value, data: &Value) -> Value {
    let items = shared::list(&data["items"]);
    let screen = shared::top(state);
    let (query, material) = (ui::text(&screen, "q"), ui::text(&screen, "material"));
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let found = if material.is_empty() { search(items, query) } else { around(items, material) };
    if found.is_empty() {
        let text = "No item with a crafting recipe has this name or material.";
        return shared::notice(state, view, "No recipes found", text, &[refresh]);
    }
    let (shown, pagination) = shared::page(state, found.len());
    let rows = found
        .iter()
        .take(shown)
        .enumerate()
        .map(|(index, item)| {
            let name = ui::text(item, "name");
            let materials: Vec<String> = materials(item);
            let mut actions = vec![
                view.action("Search the Minecraft Wiki", "open", shared::address(WIKI, &[("search", name)])),
                view.action("Copy Recipe", "copy", as_text(item)),
            ];
            for other in materials.iter().filter(|other| *other != material).take(6) {
                actions.push(view.action(&format!("Recipes with {other}"), "push", json!({"material": other})));
            }
            actions.push(refresh.clone());
            let subtitle = shared::shorten(&amounts(&item["ways"][0]).iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", "), 60);
            let mut facts = shared::labels(PANEL, &[("Item name", name.to_owned())]);
            facts.extend(shared::tags(PANEL, "Materials", &materials.iter().take(MATERIALS).cloned().collect::<Vec<_>>()));
            facts.extend(shared::labels(PANEL, &[("Minecraft version", shared::show(&data["version"]))]));
            shared::with_detail(shared::row(&format!("r{index}"), name, &subtitle, &[], &actions), &markdown(item), facts)
        })
        .collect();
    let heading = if material.is_empty() { shared::count(found.len(), "item") } else { format!("{material}: recipe and uses") };
    let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Search items and materials",
                       "actionIds": [refresh], "pagination": pagination});
    let root = ui::node("List", props, vec![ui::section(&heading, rows)]);
    shared::finish(state, view, TITLE, root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Show(fresh) => fresh,
        Step::Other => false,
        Step::Done(reply) => return Ok(reply),
    };
    Ok(match load(ctx, fresh).await {
        Ok(data) => draw(state, &data),
        Err(reason) => shared::failed(state, TITLE, &reason),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> (Value, Value) {
        let items = json!([{"id": 1, "displayName": "Oak Planks"}, {"id": 2, "displayName": "Stick"}, {"id": 3, "displayName": "Coal"},
                           {"id": 4, "displayName": "Torch"}, {"id": 5, "displayName": "Charcoal"}]);
        let recipes = json!({
            "2": [{"inShape": [[1], [1]], "result": {"id": 2, "count": 4}}],
            "4": [{"inShape": [[3, null], [2, null]], "result": {"count": 4}}, {"ingredients": [5, 2]}, {"ingredients": [77]}],
            "9": [{"ingredients": [1]}], "x": 5, "1": [{"inShape": [[null]]}],
        });
        (recipes, items)
    }

    #[test]
    fn the_newest_finished_version_wins() {
        let entry = |v: &str| json!({"recipes": format!("pc/{v}"), "items": "pc/1"});
        let paths = json!({"pc": {"1.9": entry("1.9"), "1.21.11": entry("1.21.11"), "1.21.9": entry("1.21.9"), "26.1-rc1": entry("x"), "27.1": {"items": "pc/27.1"}}});
        assert_eq!(newest(&paths), Some(("1.21.11".into(), "pc/1.21.11".into(), "pc/1".into())));
        for bad in ["../x", "pc//x", "/pc", "pc/x?y"] {
            assert_eq!(newest(&json!({"pc": {"1.0": {"recipes": bad, "items": "pc/1"}}})), None, "{bad}");
        }
        assert_eq!(newest(&json!([])), None);
    }

    #[test]
    fn recipes_become_names_and_unknown_items_are_dropped() {
        let (recipes, items) = data();
        let found = compact(&recipes, &items);
        assert_eq!(found.iter().map(|item| ui::text(item, "name")).collect::<Vec<_>>(), ["Stick", "Torch"]);
        assert_eq!(shared::list(&found[1]["ways"]).len(), 2);
        assert_eq!(as_text(&found[0]), "4 x Stick: 2 x Oak Planks");
        assert_eq!(materials(&found[1]), ["Coal", "Stick", "Charcoal"]);
        let shown = markdown(&found[1]);
        assert!(shown.contains("A .\nB .\n") && shown.contains("**A** = Coal") && shown.contains("In any order") && shown.contains("Recipe 2"), "{shown}");
    }

    #[test]
    fn searches_cover_names_and_materials() {
        let (recipes, items) = data();
        let all = compact(&recipes, &items);
        let names = |found: Vec<&Value>| found.iter().map(|item| ui::text(item, "name").to_owned()).collect::<Vec<_>>();
        assert_eq!(names(search(&all, "stick")), ["Stick", "Torch"]);
        assert_eq!(names(search(&all, "coal")), ["Torch"]);
        assert_eq!(names(search(&all, "палка")), [""; 0]);
        assert_eq!(names(around(&all, "Stick")), ["Stick", "Torch"]);
    }
}
