//! The game database at metaforge.app: requests, the part of the answers that is used, and times.
use crate::kit::{address, array, cell, id, judge, markdown_picture, number, read, set, show, text, title_case, Fault};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError},
};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::{ui, web::{self, Request}};

const SITE: &str = "https://metaforge.app";
const MOST_PAGES: usize = 50;
pub const TYPES: [&str; 24] = [
    "Ammunition", "Augment", "Basic Material", "Blueprint", "Cosmetic", "Design", "Furniture", "Key", "Material", "Misc", "Modification", "Nature",
    "Outfits", "Quest Item", "Quick Use", "Recyclable", "Refined Material", "Research", "Research Item", "Shield", "Stencil", "Topside Material", "Trinket", "Weapon",
];
pub const RARITIES: [(&str, &str); 6] =
    [("Common", "#9d9d9d"), ("Uncommon", "#1eff00"), ("Rare", "#0070dd"), ("Epic", "#a335ee"), ("Legendary", "#ff8000"), ("Amplified", "#e78728")];

pub fn color(rarity: &str) -> &'static str {
    RARITIES.iter().find(|(name, _)| name.eq_ignore_ascii_case(rarity)).map_or("secondarytext", |(_, color)| color)
}

pub struct Map {
    pub slug: &'static str,
    pub name: &'static str,
    /// The name in the event schedule.
    event: &'static str,
    pub about: &'static str,
    pub icon: &'static str,
}

const fn map(slug: &'static str, name: &'static str, event: &'static str, about: &'static str, icon: &'static str) -> Map {
    Map { slug, name, event, about, icon }
}

pub const MAPS: [Map; 7] = [
    map("dam", "Dam Battlegrounds", "Dam", "Swamps and industry below a dam", "https://cdn.metaforge.app/arc-raiders/custom/dam.webp"),
    map("spaceport", "The Spaceport", "Spaceport", "A deserted launch site", "https://cdn.metaforge.app/arc-raiders/custom/spaceport.webp"),
    map("buried-city", "Buried City", "Buried City", "Streets and houses under the sand", "https://cdn.metaforge.app/arc-raiders/custom/buried-city.webp"),
    map("blue-gate", "Blue Gate", "Blue Gate", "Valleys around a mountain passage", "https://cdn.metaforge.app/arc-raiders/ui/blue-gate.webp"),
    map("stella-montis", "Stella Montis", "Stella Montis", "A research site in the mountains", "https://cdn.metaforge.app/arc-raiders/ui/stella-montis.webp"),
    map("riven-tides", "Riven Tides", "Riven Tides", "A map by the sea", "https://cdn.metaforge.app/arc-raiders/ui/riventides.webp"),
    map("pendola-pass", "Pendola Pass", "Pendola Pass", "A frozen village in the mountains", ""),
];

pub fn find_map(name: &str) -> Option<&'static Map> {
    MAPS.iter().find(|map| [map.slug, map.event, map.name].iter().any(|known| known.eq_ignore_ascii_case(name)))
}

pub fn map_name(name: &str) -> String {
    find_map(name).map_or_else(|| ui::clean_line(name, 100), |map| map.name.into())
}

pub fn map_page(slug: &str) -> String {
    format!("{SITE}/arc-raiders/map/{slug}")
}

/// The page of an item, a quest or an enemy.
pub fn page(kind: &str, id: &str) -> String {
    format!("{SITE}/arc-raiders/database/{kind}/{}", sdk::encode_component(id))
}

/// Links of the service may leave out the site.
fn absolute(raw: &str) -> Option<String> {
    let raw = raw.trim();
    match raw {
        "" => None,
        _ if raw.contains("://") => web::safe_link(raw),
        _ if raw.starts_with('/') => web::safe_link(&format!("{SITE}{raw}")),
        // "javascript:…" and the like must not become a link.
        _ if raw.contains(':') => None,
        _ => web::safe_link(&format!("{SITE}/{raw}")),
    }
}

/// Label and address of every guide.
fn guides(raw: &Value) -> Vec<Value> {
    let own = absolute(text(raw, "guide_url")).map(|url| ("Open Guide".to_owned(), url));
    let mut seen = HashSet::new();
    let listed = array(&raw["guide_links"]).iter().filter_map(|link| {
        let label = show(&link["label"]);
        Some((if label.is_empty() { "Open Guide".into() } else { label }, absolute(text(link, "url"))?))
    });
    let listed: Vec<_> = listed.take(10).collect();
    let own = own.filter(|(_, url)| listed.iter().all(|(_, known)| known != url));
    own.into_iter().chain(listed).filter(|(_, url)| seen.insert(url.clone())).map(|(label, url)| json!([label, url])).collect()
}

/// What is kept of an item wherever the service mentions one.
pub fn item(raw: &Value) -> Option<Value> {
    let (id, name) = (id(&raw["id"]), show(&raw["name"]));
    if id.is_empty() || name.is_empty() {
        return None;
    }
    Some(json!({
        "id": id, "name": name, "icon": text(raw, "icon"), "rarity": show(&raw["rarity"]), "type": show(&raw["item_type"]),
        "value": number(&raw["value"]), "guides": guides(raw), "area": show(&raw["loot_area"]),
    }))
}

/// An item with an amount. One that the database does not have yet is named by its id.
fn counted(raw: &Value, field: &str, amount: &str) -> Option<Value> {
    let mut found = item(&raw[field]).or_else(|| {
        let id = id(&raw["item_id"]);
        (!id.is_empty()).then(|| json!({"id": "", "name": title_case(&id)}))
    })?;
    set(&mut found, "amount", show(&raw[amount]));
    Some(found)
}

fn all_counted(raw: &Value, field: &str, amount: &str) -> Vec<Value> {
    array(raw).iter().take(200).filter_map(|one| counted(one, field, amount)).collect()
}

/// The items that have a page of their own, each once.
pub fn known_items<'a>(lists: impl IntoIterator<Item = &'a Value>) -> Vec<Value> {
    let mut seen = HashSet::new();
    let all = lists.into_iter().flat_map(|list| array(list).iter());
    all.filter(|one| !text(one, "id").is_empty() && seen.insert(text(one, "id").to_owned())).cloned().collect()
}

fn enemy(raw: &Value) -> Option<Value> {
    let (id, name) = (id(&raw["id"]), show(&raw["name"]));
    let art = [text(raw, "image"), text(raw, "icon")].into_iter().find(|url| !url.is_empty()).unwrap_or_default();
    (!id.is_empty() && !name.is_empty()).then(|| {
        json!({
            "id": id, "name": name, "icon": text(raw, "icon"), "image": art, "about": ui::bounded(text(raw, "description"), 5000), "guides": guides(raw),
            "flies": array(&raw["data"]["variants"]).iter().any(|variant| variant["can_fly"] == true),
            "loot": all_counted(&raw["loot"], "item", "none"),
        })
    })
}

fn quest(raw: &Value) -> Option<Value> {
    let (id, name) = (id(&raw["id"]), show(&raw["name"]));
    if id.is_empty() || name.is_empty() {
        return None;
    }
    let manifest = &raw["manifest"];
    let graph = array(&manifest["objective_graph"]);
    let optional: HashSet<&str> = graph.iter().filter(|node| node["optional"] == true).filter_map(|node| node["description"].as_str()).collect();
    let goals: Vec<Value> = array(&raw["objectives"]).iter().filter_map(Value::as_str).take(100).map(|goal| json!([ui::clean_line(goal, 1000), optional.contains(goal)])).collect();
    let extra = array(&raw["additional_rewards"]);
    let of_kind = |kind: &'static str| extra.iter().filter(move |reward| reward["kind"] == kind);
    let xp = of_kind("currency").find(|reward| reward["name"] == "XP").and_then(|reward| number(&reward["quantity"])).or(number(&raw["xp"])).unwrap_or(0.0);
    let coins: Vec<String> = of_kind("currency").filter(|reward| reward["name"] != "XP").map(|reward| format!("{} {}", amount(&reward["quantity"]), show(&reward["name"]))).collect();
    let looks: Vec<String> = of_kind("cosmetic-option")
        .map(|reward| {
            let part = [show(&reward["group"]), show(&reward["setting"])].join(" ");
            [part.trim(), &show(&reward["name"])].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(": ")
        })
        .collect();
    let needs: Vec<Value> = array(&manifest["prerequisites"]).iter().map(|entry| json!({"id": show(&entry["quest_id"]), "name": show(&entry["name"])})).collect();
    let trader = show(&raw["trader_name"]);
    Some(json!({
        "id": id, "name": name, "image": text(raw, "image"), "about": ui::bounded(text(raw, "description"), 5000), "guides": guides(raw),
        "trader": if trader.is_empty() { "Other" } else { &trader }, "goals": goals, "xp": xp, "coins": coins, "looks": looks, "needs": needs,
        "round": graph.iter().any(|node| node["round_constraint"] == "IN_ONE_ROUND"), "maps": places(&raw["locations"]),
        "rewards": all_counted(&raw["rewards"], "item", "quantity"),
        "wanted": all_counted(&raw["required_items"], "item", "quantity"),
        "given": all_counted(&raw["granted_items"], "item", "quantity"),
    }))
}

/// The names of the maps in a list of places.
fn places(raw: &Value) -> Vec<String> {
    let mut seen = HashSet::new();
    array(raw).iter().map(|place| map_name(&show(&place["map"]))).filter(|name| !name.is_empty() && seen.insert(name.clone())).collect()
}

pub fn amount(value: &Value) -> String {
    number(value).map_or_else(|| show(value), crate::kit::grouped)
}

// ---- requests

/// What was loaded last, for every screen that shows it.
static KEPT: Mutex<Option<HashMap<String, Arc<Value>>>> = Mutex::new(None);

pub fn kept(kind: &str) -> Arc<Value> {
    let kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    kept.as_ref().and_then(|kept| kept.get(kind).cloned()).unwrap_or_default()
}

fn keep(kind: &str, value: Value) {
    KEPT.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default().insert(kind.into(), Arc::new(value));
}

async fn ask(path: &str, pairs: &[(&str, &str)]) -> Result<Value, Fault> {
    let base = format!("{SITE}/api/arc-raiders/{path}");
    let url = if pairs.is_empty() { base } else { address(&base, pairs) };
    judge(read(|| Request::get(&url)).await?, "MetaForge")
}

fn strange() -> Fault {
    Fault::titled("Unreadable Answer", "MetaForge sent something this extension does not know. Try again later.")
}

/// One page of the records and whether there is another one.
fn records(answer: &Value, keep: fn(&Value) -> Option<Value>) -> Result<(Vec<Value>, bool), Fault> {
    let records = answer["data"].as_array().ok_or_else(strange)?;
    Ok((records.iter().filter_map(keep).collect(), answer["pagination"]["hasNextPage"] == true && !records.is_empty()))
}

pub async fn search(query: &str, filter: &str, page: u64) -> Result<(Vec<Value>, bool), Fault> {
    let page = page.to_string();
    let mut pairs = vec![("page", page.as_str())];
    if !query.is_empty() {
        pairs.push(("search", query));
    }
    if let Some((kind, value)) = filter.split_once(':') {
        pairs.push((if kind == "type" { "item_type" } else { "rarity" }, value));
    }
    records(&ask("items", &pairs).await?, item)
}

async fn every(path: &str, own: &[(&str, &str)], keep: fn(&Value) -> Option<Value>) -> Result<Value, Fault> {
    let mut seen = HashSet::new();
    let mut all = vec![];
    for page in 1..=MOST_PAGES {
        let page = page.to_string();
        let pairs: Vec<_> = own.iter().copied().chain([("page", page.as_str())]).collect();
        let (new, more) = records(&ask(path, &pairs).await?, keep)?;
        all.extend(new.into_iter().filter(|one| seen.insert(text(one, "id").to_owned())));
        if !more {
            break;
        }
    }
    Ok(json!(all))
}

fn event(raw: &Value) -> Option<Value> {
    let (start, end) = (raw["startTime"].as_i64()?, raw["endTime"].as_i64()?);
    let name = show(&raw["name"]);
    (!name.is_empty()).then(|| json!({"name": name, "map": show(&raw["map"]), "icon": text(raw, "icon"), "start": start, "end": end}))
}

fn accepted(raw: &Value) -> Vec<Value> {
    let entries = array(raw).iter().take(200).filter_map(|entry| {
        let mut one = item(entry)?;
        set(&mut one, "amount", if entry["amount"].is_null() { "1".into() } else { show(&entry["amount"]) });
        // "Any Firearm" is a group and has no page.
        if entry["is_category"] == true {
            set(&mut one, "id", "");
        }
        Some(one)
    });
    entries.collect()
}

fn moment(raw: &Value) -> Option<i64> {
    DateTime::parse_from_rfc3339(raw.as_str()?).ok().map(|time| time.timestamp_millis())
}

/// The stock of the traders by name, and what the trader with barter offers has.
fn stock(answer: &Value) -> Result<Value, Fault> {
    let goods = answer["data"].as_object().ok_or_else(strange)?;
    let traders: Vec<Value> = goods
        .iter()
        .take(50)
        .map(|(name, items)| {
            let items = array(items).iter().take(500).filter_map(|raw| {
                let mut one = item(raw)?;
                set(&mut one, "price", number(&raw["trader_price"]));
                set(&mut one, "about", ui::clean_line(text(raw, "description"), 1000));
                Some(one)
            });
            json!({"name": ui::clean_line(name, 100), "items": items.collect::<Vec<_>>()})
        })
        .collect();
    let ermal = &answer["ermal"];
    let offers = array(&ermal["offers"]).iter().take(200).filter_map(|raw| {
        Some(json!({
            "id": show(&raw["id"]), "name": show(&raw["offer_title"]), "cost": number(&raw["coin_cost"]).unwrap_or(0.0), "about": ui::clean_line(text(&raw["item"], "description"), 1000),
            "start": moment(&raw["offer_start"])?, "end": moment(&raw["offer_end"])?, "items": accepted(&raw["accepted_items"]), "item": item(&raw["item"]),
        }))
    });
    let services = array(&ermal["permanent_services"]).iter().take(100).map(|raw| {
        json!({
            "id": show(&raw["id"]), "name": show(&raw["name"]), "about": ui::bounded(text(raw, "description"), 5000),
            "cost": number(&raw["coin_cost"]).unwrap_or(0.0), "items": accepted(&raw["accepted_items"]),
        })
    });
    let (offers, services): (Vec<_>, Vec<_>) = (offers.collect(), services.collect());
    Ok(json!({"traders": traders, "ermal": ermal.is_object(), "offers": offers, "services": services}))
}

/// Fetches one of the lists that are searched here.
pub async fn load(kind: &str) -> Result<(), Fault> {
    let value = match kind {
        "arcs" => every("arcs", &[("includeLoot", "true"), ("limit", "100")], enemy).await?,
        "quests" => every("quests", &[], quest).await?,
        "blueprints" => every("items", &[("item_type", "Blueprint")], item).await?,
        "events" => {
            let answer = ask("events-schedule", &[]).await?;
            let mut events = records(&answer, event)?.0;
            events.sort_by_key(|event| event["start"].as_i64());
            json!({"events": events, "region": title_case(&show(&answer["region"]))})
        }
        _ => stock(&ask("traders", &[]).await?)?,
    };
    keep(kind, value);
    Ok(())
}

/// Everything about one item, or nothing when the database does not have it.
pub async fn whole(id: &str) -> Result<Value, Fault> {
    let answer = ask("items", &[("ids", id), ("includeComponents", "true")]).await?;
    let found = answer["data"].as_array().ok_or_else(strange)?.iter().find(|one| one["id"] == id);
    Ok(found.map(full).unwrap_or_default())
}

/// The texts of the item's page, ready to show.
fn full(raw: &Value) -> Value {
    let list = |field: &str, inner: &str| all_counted(&raw[field], inner, "quantity");
    let (made, into) = (list("components", "component"), list("recycle_components", "component"));
    let (from, used, mods) = (list("recycle_from", "item"), list("used_in", "item"), list("mods", "mod"));
    let bullets = |lines: Vec<String>| lines.join("\n");
    let droppers = array(&raw["dropped_by"]).iter().map(|entry| show(&entry["arc"]["name"])).filter(|name| !name.is_empty()).map(|name| format!("- {}", cell(&name)));
    let sellers = array(&raw["sold_by"]).iter().map(|entry| format!("- **{}**: {} coins", cell(&show(&entry["trader_name"])), amount(&entry["price"])));
    let maps = places(&raw["locations"]);
    let parts = [
        ("Overview", article(text(raw, "article"))),
        ("Stats", stats(&raw["stat_block"])),
        ("Crafting Recipe", table(&made)),
        ("Recycles Into", table(&into)),
        ("Obtained by Recycling", table(&from)),
        ("Used to Craft", table(&used)),
        ("Compatible Mods", table(&mods)),
        ("Dropped By", bullets(droppers.collect())),
        ("Sold By", bullets(sellers.collect())),
        ("Customization", cosmetic(&raw["cosmetic"])),
        ("Found On", bullets(maps.iter().map(|map| format!("- {}", cell(map))).collect())),
    ];
    let (kind, sub) = (show(&raw["item_type"]), show(&raw["subcategory"]));
    let slots: Vec<String> = array(&raw["loadout_slots"]).iter().map(show).collect();
    json!({
        "about": ui::bounded(text(raw, "description"), 5000), "flavor": ui::clean_line(text(raw, "flavor_text"), 2000),
        "parts": parts.iter().map(|(title, body)| section(title, body)).collect::<String>(),
        "sub": if sub == kind { "" } else { &sub }, "workbench": show(&raw["workbench"]), "ammo": show(&raw["ammo_type"]), "shield": show(&raw["shield_type"]),
        "slots": slots.join(", "), "unlocks": raw["unlocks_weapon"] == true, "cosmetic": show(&raw["cosmetic"]["kind"]),
        "related": known_items([&json!(made), &json!(into), &json!(used), &json!(from), &json!(mods)]),
        "item": item(raw),
    })
}

// ---- texts

pub fn section(title: &str, body: &str) -> String {
    if body.trim().is_empty() { String::new() } else { format!("\n\n## {title}\n\n{}", body.trim()) }
}

/// A markdown table of items.
pub fn table(items: &[Value]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let counted = items.iter().any(|one| !text(one, "amount").is_empty());
    let mut out = String::from(if counted { "| Item | Amount | Rarity |\n|---|---|---|" } else { "| Item | Rarity |\n|---|---|" });
    for one in items {
        let dash = |value: &str| if value.is_empty() { "—".into() } else { cell(value) };
        let amount = if counted { format!("{} | ", dash(text(one, "amount"))) } else { String::new() };
        out.push_str(&format!("\n| {} | {amount}{} |", cell(text(one, "name")), dash(text(one, "rarity"))));
    }
    out
}

/// "increasedADSSpeed" as "Increased ADS Speed".
fn spaced(name: &str) -> String {
    let letters: Vec<char> = name.chars().collect();
    let mut out = String::new();
    for (index, letter) in letters.iter().enumerate() {
        let after = index.checked_sub(1).is_some_and(|before| letters[before].is_lowercase());
        let before = index > 0 && letters.get(index + 1).is_some_and(|next| next.is_lowercase());
        if letter.is_uppercase() && (after || before) {
            out.push(' ');
        }
        if index == 0 { out.extend(letter.to_uppercase()) } else { out.push(*letter) }
    }
    out
}

fn stats(block: &Value) -> String {
    let rows = block.as_object().into_iter().flatten().take(100).filter_map(|(name, value)| {
        let shown = show(value);
        (!shown.is_empty() && number(value) != Some(0.0)).then(|| format!("\n| {} | {} |", cell(&spaced(name)), cell(&shown)))
    });
    let rows: String = rows.collect();
    if rows.is_empty() { rows } else { format!("| Stat | Value |\n|---|---|{rows}") }
}

fn cosmetic(raw: &Value) -> String {
    let mut lines = vec![];
    let parent = show(&raw["parentName"]);
    if !parent.is_empty() {
        lines.push(format!("Variant of **{}**\n", cell(&parent)));
    }
    for setting in array(&raw["settings"]).iter().take(50) {
        let options: Vec<String> = array(&setting["options"]).iter().take(100).map(|option| cell(&show(&option["name"]))).collect();
        lines.push(format!("- **{}:** {}", cell(&show(&setting["name"])), options.join(", ")));
    }
    lines.join("\n")
}

fn entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        _ => {
            let code = name.strip_prefix('#')?;
            let code = match code.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => code.parse(),
            };
            char::from_u32(code.ok()?)?
        }
    })
}

/// Text between two tags.
fn plain(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find('&') {
        let (before, tail) = rest.split_at(start);
        out.push_str(before);
        let known = tail.get(1..).and_then(|tail| tail.split_once(';')).filter(|(name, _)| name.len() < 10).and_then(|(name, after)| Some((entity(name)?, after)));
        rest = match known {
            Some((letter, after)) => {
                out.push(letter);
                after
            }
            None => {
                out.push('&');
                &tail[1..]
            }
        };
    }
    out.push_str(rest);
    ui::escape_markdown(&out.replace(['\r', '\n', '\t'], " "))
}

/// The address in `<a href="…">`.
fn target(tag: &str) -> Option<String> {
    let (_, rest) = tag.split_once("href=")?;
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    absolute(&rest[1..].split(quote).next()?.replace("&amp;", "&"))
}

/// The few HTML tags of the articles as markdown. Unknown tags are left out, their text stays.
fn article(html: &str) -> String {
    let mut out = String::new();
    let mut links = vec![];
    let mut rest = html.get(..100_000).unwrap_or(html);
    while let Some(start) = rest.find('<') {
        let (before, tail) = rest.split_at(start);
        out.push_str(&plain(before));
        let Some((tag, after)) = tail[1..].split_once('>') else {
            rest = "";
            break;
        };
        rest = after;
        let name = tag.trim_end_matches('/').split_whitespace().next().unwrap_or_default().to_lowercase();
        match name.as_str() {
            "br" => out.push('\n'),
            "/p" => out.push_str("\n\n"),
            "strong" | "b" | "/strong" | "/b" => out.push_str("**"),
            "em" | "i" | "/em" | "/i" => out.push('_'),
            "li" => out.push_str("\n- "),
            "ul" | "ol" | "/ul" | "/ol" => out.push('\n'),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => out.push_str("\n\n### "),
            "/h1" | "/h2" | "/h3" | "/h4" | "/h5" | "/h6" => out.push_str("\n\n"),
            "a" => {
                let link = target(tag);
                if link.is_some() {
                    out.push('[');
                }
                links.push(link);
            }
            "/a" => {
                if let Some(Some(link)) = links.pop() {
                    out.push_str(&format!("](<{}>)", link.replace(['<', '>'], "")));
                }
            }
            _ => {}
        }
    }
    out.push_str(&plain(rest));
    for _ in links.into_iter().flatten() {
        out.push(']');
    }
    // At most one empty line between two blocks.
    let mut text = String::new();
    let mut empty = 0;
    for line in out.lines().map(str::trim_end) {
        empty = if line.is_empty() { empty + 1 } else { 0 };
        if empty < 2 {
            text.push_str(line);
            text.push('\n');
        }
    }
    text.trim().to_owned()
}

pub fn heading(name: &str, art: &str) -> String {
    let art = markdown_picture(name, art);
    format!("# {}{}{art}", cell(name), if art.is_empty() { "" } else { "\n\n" })
}

// ---- times

pub fn now() -> i64 {
    Utc::now().timestamp_millis()
}

pub fn at(moment: i64, format: &str) -> String {
    DateTime::from_timestamp_millis(moment).map(|time| time.with_timezone(&Local).format(format).to_string()).unwrap_or_default()
}

/// Minutes from now to a later moment, rounded up.
fn minutes(from: i64, to: i64) -> i64 {
    let left = to.saturating_sub(from).max(0);
    left / 60_000 + i64::from(left % 60_000 > 0)
}

pub fn span(minutes: i64) -> String {
    let (hours, rest) = (minutes / 60, minutes % 60);
    match hours {
        0 => format!("{rest}m"),
        1..=47 if rest == 0 => format!("{hours}h"),
        1..=47 => format!("{hours}h {rest}m"),
        _ => format!("{}d {}h", hours / 24, hours % 24),
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase {
    Active,
    Soon,
    Later,
    Over,
}

pub fn phase(event: &Value, now: i64) -> Phase {
    let (start, end) = (event["start"].as_i64().unwrap_or(0), event["end"].as_i64().unwrap_or(0));
    match () {
        _ if now >= end => Phase::Over,
        _ if now >= start => Phase::Active,
        _ if minutes(now, start) <= 60 => Phase::Soon,
        _ => Phase::Later,
    }
}

/// How long until an event starts.
pub fn until(event: &Value, now: i64) -> String {
    match phase(event, now) {
        Phase::Over => "Ended".into(),
        Phase::Active => "Active now".into(),
        _ => span(minutes(now, event["start"].as_i64().unwrap_or(now))),
    }
}

/// State, color and countdown of a barter offer, and its place in the list.
pub fn offer(offer: &Value, now: i64) -> (u8, &'static str, &'static str, String) {
    let (start, end) = (offer["start"].as_i64().unwrap_or(0), offer["end"].as_i64().unwrap_or(0));
    if now < start {
        (1, "Upcoming", "yellow", format!("Starts in {}", span(minutes(now, start))))
    } else if now < end {
        (0, "Active", "green", format!("Ends in {}", span(minutes(now, end))))
    } else {
        (2, "Expired", "secondarytext", "Expired".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn articles_become_markdown() {
        let html = "<p>The <strong>Bow</strong> &amp; <a class=\"x\" href=\"/arc-raiders/a?b=1&amp;c=2\">an <em>arrow</em></a>.</p>\n<ul><li>one</li><li>two &#39;x&#x2F;</li></ul><h2>End</h2>3 &lt; 4";
        assert_eq!(article(html), "The **Bow** \\& [an _arrow_](<https://metaforge.app/arc-raiders/a?b=1&c=2>)\\.\n\n- one\n- two 'x/\n\n### End\n\n3 \\< 4");
        assert_eq!(article("<a href=\"javascript:x\">a</a><script>b"), "ab");
        assert_eq!(article("x &unknown; & <b"), "x \\&unknown; \\&");
        assert_eq!(article(""), "");
        assert!(article(&"<a href='https://a.example'>".repeat(50)).ends_with(']'));
    }

    #[test]
    fn names_of_stats_are_split() {
        assert_eq!(["fireRate", "increasedADSSpeed", "range", "", "Ü"].map(spaced), ["Fire Rate", "Increased ADS Speed", "Range", "", "Ü"]);
        let block = json!({"range": 50.2, "health": 0, "firingMode": "Single-Action", "ammo": "", "x": null});
        let shown = stats(&block);
        assert!(shown.contains("| Range | 50\\.2 |") && shown.contains("Single\\-Action") && !shown.contains("Health") && !shown.contains("Ammo"), "{shown}");
        assert_eq!(stats(&json!([1])), "");
    }

    #[test]
    fn guide_links_get_the_site_and_stay_safe() {
        let raw = json!({"guide_url": "/arc-raiders/g", "guide_links": [{"label": "One", "url": "https://a.example/1"}, {"label": "", "url": "javascript:x"}, {"label": "Same", "url": "https://metaforge.app/arc-raiders/g"}, 5]});
        assert_eq!(guides(&raw), [json!(["One", "https://a.example/1"]), json!(["Same", "https://metaforge.app/arc-raiders/g"])]);
        assert_eq!(guides(&json!({"guide_url": "guides/x"})), [json!(["Open Guide", "https://metaforge.app/guides/x"])]);
        assert!(guides(&json!(null)).is_empty());
    }

    #[test]
    fn quests_are_reduced_to_what_is_shown() {
        let raw = json!({
            "id": "q-1", "name": "Q", "xp": 5, "objectives": ["Find a door", "Dance"], "trader_name": null,
            "rewards": [{"item_id": "metal-parts", "quantity": 10, "item": null}, {"item_id": "b", "quantity": "2", "item": {"id": "b", "name": "B"}}],
            "additional_rewards": [{"kind": "currency", "name": "XP", "quantity": 5000}, {"kind": "currency", "name": "Coins", "quantity": 1500}, {"kind": "cosmetic-option", "name": "Red", "group": "Hat", "setting": "Color"}, "x"],
            "manifest": {"prerequisites": [{"quest_id": "q-0", "name": "First"}], "objective_graph": [{"description": "Dance", "optional": true, "round_constraint": "IN_ONE_ROUND"}]},
            "locations": [{"map": "dam"}, {"map": "dam"}, {"map": "New Place"}],
        });
        let one = quest(&raw).unwrap();
        assert_eq!((&one["trader"], &one["xp"], &one["round"]), (&json!("Other"), &json!(5000.0), &json!(true)));
        assert_eq!((&one["coins"], &one["looks"]), (&json!(["1,500 Coins"]), &json!(["Hat Color: Red"])));
        assert_eq!(one["goals"], json!([["Find a door", false], ["Dance", true]]));
        assert_eq!(one["maps"], json!(["Dam Battlegrounds", "New Place"]));
        assert_eq!((&one["rewards"][0]["name"], &one["rewards"][0]["id"], &one["rewards"][1]["amount"]), (&json!("Metal Parts"), &json!(""), &json!("2")));
        assert_eq!(known_items([&one["rewards"], &one["rewards"]]).len(), 1);
        for bad in [json!(null), json!({"id": "../x", "name": "n"}), json!({"id": "x"}), json!([1])] {
            assert!(quest(&bad).is_none() && item(&bad).is_none() && enemy(&bad).is_none() && event(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn answers_of_another_shape_are_an_error() {
        for bad in [json!([]), json!({"data": {}}), json!("x"), json!(null)] {
            assert!(records(&bad, item).is_err(), "{bad}");
        }
        assert!(stock(&json!({"data": []})).is_err());
        let empty = stock(&json!({"data": {}})).unwrap();
        assert_eq!(empty["ermal"], false);
    }

    #[test]
    fn times_count_down() {
        assert_eq!([0, 59, 60, 90, 2879, 2880, 3000].map(span), ["0m", "59m", "1h", "1h 30m", "47h 59m", "2d 0h", "2d 2h"]);
        let event = json!({"start": 3_600_000 + 60_000, "end": 9_000_000});
        assert_eq!([0, 60_000, 3_660_000, 9_000_000].map(|now| phase(&event, now)), [Phase::Later, Phase::Soon, Phase::Active, Phase::Over]);
        assert_eq!([0, 60_001, 3_660_000, 9_000_000].map(|now| until(&event, now)), ["1h 1m", "1h", "Active now", "Ended"]);
        assert_eq!(offer(&event, 0).3, "Starts in 1h 1m");
        assert_eq!(offer(&event, 3_660_000).3, "Ends in 1h 29m");
        assert_eq!(offer(&event, i64::MAX).1, "Expired");
        assert_eq!(at(i64::MAX, "%H"), "");
    }

    #[test]
    fn maps_are_found_by_every_name() {
        assert_eq!(["dam", "Spaceport", "the spaceport", "Else"].map(map_name), ["Dam Battlegrounds", "The Spaceport", "The Spaceport", "Else"]);
        assert_eq!(page("item", "a b/c"), "https://metaforge.app/arc-raiders/database/item/a%20b%2Fc");
    }
}
