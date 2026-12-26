//! A companion for the game ARC Raiders: items, enemies, quests, events, traders and maps from
//! metaforge.app, and the blueprints the user has found, which are kept here.
mod data;

use crate::kit::{self, array, cell, copy, detail, glyph, grouped, key, list, matches, note, number, picture, refresh, set, show, tag, text, After, App, Fact, Fault, Page, Row, View};
use data::{heading, kept, known_items, page, section, table, Phase, MAPS, RARITIES, TYPES};
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::{Mutex, PoisonError}};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "blueprints";
const ERMAL: &str = "Ermal";

/// The saved blueprints by id, for all screens that are open.
static FOUND: Mutex<Value> = Mutex::new(Value::Null);

fn found(id: &str) -> (bool, u64) {
    let found = FOUND.lock().unwrap_or_else(PoisonError::into_inner);
    let one = found.get(id).unwrap_or(&Value::Null);
    (one["obtained"] == true, one["duplicates"].as_u64().unwrap_or(0))
}

fn remember(blueprints: Value) {
    *FOUND.lock().unwrap_or_else(PoisonError::into_inner) = blueprints;
}

fn screen(kind: &str, extra: Value) -> Value {
    let mut screen = json!({"kind": kind});
    for (name, value) in extra.as_object().into_iter().flatten() {
        set(&mut screen, name, value.clone());
    }
    screen
}

fn icon(one: &Value, otherwise: &str) -> Value {
    picture(text(one, "icon"), otherwise)
}

fn rarity(one: &Value) -> Value {
    let name = text(one, "rarity");
    tag(name, data::color(name))
}

fn coins(value: &Value) -> Value {
    note(number(value).map(|value| format!("🪙 {}", grouped(value))).unwrap_or_default())
}

fn cost(value: &Value) -> String {
    match number(value) {
        Some(coins) if coins > 0.0 => format!("{} coins", grouped(coins)),
        _ => "No coin cost".into(),
    }
}

fn guides(one: &Value, view: &mut View) -> Vec<String> {
    let mut ids = vec![];
    for (index, guide) in array(&one["guides"]).iter().enumerate() {
        ids.push(view.action(guide[0].as_str().unwrap_or("Open Guide"), "open", guide[1].clone()));
        if index == 0 {
            key(view, "g");
        }
    }
    ids
}

/// An action that lists items, when there are some with a page.
fn items_action(title: &str, items: Vec<Value>, view: &mut View) -> Option<String> {
    (!items.is_empty()).then(|| {
        let id = view.action(title, "push", screen("refs", json!({"items": items, "heading": title})));
        key(view, "i");
        id
    })
}

fn open_page(kind: &str, one: &Value, view: &mut View) -> String {
    view.action("Open in Browser", "open", page(kind, text(one, "id")))
}

fn mark(one: &Value, view: &mut View) -> String {
    let title = if found(text(one, "id")).0 { "Mark as Needed" } else { "Mark as Obtained" };
    let id = view.action(title, "mark", json!({"id": one["id"], "name": one["name"]}));
    key(view, "o");
    id
}

fn duplicates(one: &Value, view: &mut View) -> Vec<String> {
    let mut ids = vec![view.action("Add Duplicate", "more", json!({"id": one["id"], "name": one["name"]}))];
    key(view, "d");
    if found(text(one, "id")).1 > 0 {
        ids.push(view.action("Remove Duplicate", "less", json!({"id": one["id"], "name": one["name"]})));
    }
    ids
}

fn ring(done: bool) -> Value {
    if done { tag("✓ Obtained", "green") } else { tag("Needed", "secondarytext") }
}

fn searched(screen: &Value, placeholder: &str, rows: Vec<Value>, what: &str, view: &mut View) -> Value {
    let rows = if rows.is_empty() { vec![nothing(what, view)] } else { rows };
    list(rows, kit::searched(screen, placeholder, false))
}

fn nothing(what: &str, view: &mut View) -> Value {
    let again = refresh(view);
    ui::empty("List.EmptyView", &format!("No {what} Found"), "Try another search or filter.", &[again])
}

// ---- screens

fn items(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for one in array(&screen["found"]) {
        let blueprint = one["type"] == "Blueprint";
        let mut actions = vec![view.action("View Details", "push", self::screen("item", json!({"item": one})))];
        if blueprint {
            actions.push(mark(one, view));
        }
        actions.push(open_page("item", one, view));
        actions.extend(guides(one, view));
        actions.push(copy(view, "Copy Item Name", text(one, "name"), "Name Copied"));
        let mut accessories = vec![rarity(one), coins(&one["value"])];
        if blueprint {
            accessories.insert(0, ring(found(text(one, "id")).0));
        }
        rows.push(Row { id: text(one, "id"), title: text(one, "name"), subtitle: text(one, "type"), icon: icon(one, "📦"), accessories, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        rows.push(nothing("Items", view));
    }
    Page::new("ARC Raiders Items", list(rows, kit::searched(screen, "Search items", screen["more"] == true)))
}

fn item(screen: &Value, view: &mut View) -> Page {
    let whole = &screen["whole"];
    // The page of the item says more than the list it was opened from.
    let one = if whole["item"].is_object() { &whole["item"] } else { &screen["item"] };
    let id = text(&screen["item"], "id");
    let mut body = heading(text(one, "name"), text(one, "icon"));
    let about = text(whole, "about");
    body.push_str(&format!("\n\n{}", if about.is_empty() { "No description available.".into() } else { ui::escape_markdown(about) }));
    if !text(whole, "flavor").is_empty() {
        body.push_str(&format!("\n\n> {}", cell(text(whole, "flavor"))));
    }
    let mut facts = vec![];
    let collected = screen["collection"] == true;
    let (obtained, spare) = found(id);
    if collected {
        let owned = if obtained { "Yes" } else { "No" };
        body.push_str(&section("Collection Status", &format!("| Status | Value |\n|---|---|\n| Obtained | {owned} |\n| Duplicates | {spare} |")));
        facts.push(Fact::Tags("Status", vec![if obtained { ("Obtained".into(), "green") } else { ("Needed".into(), "orange") }]));
        facts.push(Fact::Label("Duplicates", if spare > 0 { spare.to_string() } else { String::new() }));
        facts.push(Fact::Line);
    }
    if !text(screen, "trader").is_empty() {
        facts.push(Fact::Label("Trader", text(screen, "trader").into()));
        facts.push(Fact::Label("Trader Price", data::amount(&screen["item"]["price"])));
        facts.push(Fact::Line);
    }
    body.push_str(text(whole, "parts"));
    let rarity = text(one, "rarity");
    let label = |title: &'static str, field: &str| Fact::Label(title, text(whole, field).into());
    facts.extend([
        Fact::Label("Type", text(one, "type").into()),
        label("Subcategory", "sub"),
        Fact::Tags("Rarity", if rarity.is_empty() { vec![] } else { vec![(rarity.into(), data::color(rarity))] }),
        Fact::Label("Value", data::amount(&one["value"])),
        label("Workbench", "workbench"),
        Fact::Label("Loot Area", text(one, "area").into()),
        label("Ammo Type", "ammo"),
        label("Shield Type", "shield"),
        label("Loadout Slots", "slots"),
        Fact::Label("Unlocks Weapon", if whole["unlocks"] == true { "Yes".into() } else { String::new() }),
        label("Cosmetic", "cosmetic"),
        Fact::Line,
        Fact::Link("MetaForge", "View on MetaForge".into(), page("item", id)),
    ]);
    let mut actions = vec![open_page("item", &screen["item"], view)];
    actions.extend(guides(one, view));
    actions.extend(items_action("View Related Items", array(&whole["related"]).to_vec(), view));
    actions.push(copy(view, "Copy Item Name", text(one, "name"), "Name Copied"));
    if collected {
        actions.push(mark(&screen["item"], view));
        actions.extend(duplicates(&screen["item"], view));
    }
    Page::new(text(one, "name"), detail(&body, facts, actions))
}

/// Items that a quest, an enemy or an offer mentions.
fn refs(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for one in array(&screen["items"]) {
        let actions = vec![view.action("View Details", "push", self::screen("item", json!({"item": one}))), open_page("item", one, view)];
        rows.push(Row { id: text(one, "id"), title: text(one, "name"), subtitle: text(one, "type"), icon: icon(one, "📦"), accessories: vec![rarity(one)], actions, ..Row::default() }.build());
    }
    Page::new(text(screen, "heading").trim_start_matches("View "), list(rows, json!({"searchBarPlaceholder": "Search these items"})))
}

fn enemy_actions(one: &Value, view: &mut View) -> Vec<String> {
    let mut ids = vec![open_page("arc", one, view)];
    ids.extend(guides(one, view));
    ids.extend(items_action("View Loot Items", known_items([&one["loot"]]), view));
    ids.push(copy(view, "Copy ARC Name", text(one, "name"), "Name Copied"));
    ids
}

fn enemies(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for one in array(&kept("arcs")) {
        let loot = array(&one["loot"]);
        let names: Vec<&str> = [text(one, "name"), text(one, "about")].into_iter().chain(loot.iter().map(|item| text(item, "name"))).collect();
        if !matches(text(screen, "query"), &names) {
            continue;
        }
        let mut actions = vec![view.action("View Details", "push", self::screen("arc", json!({"id": one["id"]})))];
        actions.extend(enemy_actions(one, view));
        let mut accessories = vec![];
        if one["flies"] == true {
            accessories.push(tag("Flying", "blue"));
        }
        if !loot.is_empty() {
            accessories.push(note(format!("📦 {}", loot.len())));
        }
        let about: String = text(one, "about").chars().take(60).collect();
        rows.push(Row { id: text(one, "id"), title: text(one, "name"), subtitle: &about, icon: icon(one, "🤖"), accessories, actions, ..Row::default() }.build());
    }
    Page::new("ARC Enemies", searched(screen, "Search by name, description or loot", rows, "ARCs", view))
}

fn enemy(one: &Value, view: &mut View) -> Page {
    let about = text(one, "about");
    let about = if about.is_empty() { "No description available.".into() } else { ui::escape_markdown(about) };
    let loot = array(&one["loot"]);
    let body = format!("{}\n\n{about}{}", heading(text(one, "name"), text(one, "image")), section("Loot", &table(loot)));
    let facts = vec![
        Fact::Label("Name", text(one, "name").into()),
        Fact::Label("Movement", if one["flies"] == true { "Flying" } else { "Ground" }.into()),
        Fact::Label("Loot", loot.len().to_string()),
        Fact::Line,
        Fact::Link("MetaForge", "View on MetaForge".into(), page("arc", text(one, "id"))),
    ];
    let actions = enemy_actions(one, view);
    Page::new(text(one, "name"), detail(&body, facts, actions))
}

/// The quests before and after this one that are in the list.
fn neighbours<'a>(quest: &Value, all: &'a [Value]) -> (Vec<&'a Value>, Vec<&'a Value>) {
    let needs = |one: &Value, id: &Value| array(&one["needs"]).iter().any(|entry| entry["id"] == *id);
    (all.iter().filter(|other| needs(quest, &other["id"])).collect(), all.iter().filter(|other| needs(other, &quest["id"])).collect())
}

fn quest_actions(one: &Value, all: &[Value], view: &mut View) -> Vec<String> {
    let mut ids = vec![open_page("quest", one, view)];
    ids.extend(guides(one, view));
    ids.extend(items_action("View Items", known_items([&one["rewards"], &one["wanted"], &one["given"]]), view));
    let (before, after) = neighbours(one, all);
    if !before.is_empty() || !after.is_empty() {
        ids.push(view.action("View Related Quests", "push", screen("related", json!({"id": one["id"]}))));
        key(view, "u");
    }
    ids.push(copy(view, "Copy Quest Name", text(one, "name"), "Name Copied"));
    ids
}

fn quest_row(one: &Value, all: &[Value], relation: &str, view: &mut View) -> Value {
    let mut actions = vec![view.action("View Details", "push", screen("quest", json!({"id": one["id"]})))];
    actions.extend(quest_actions(one, all, view));
    actions.push(refresh(view));
    let count = |field: &str| array(&one[field]).len();
    let mut accessories = vec![tag(relation, "blue")];
    if count("wanted") > 0 {
        accessories.push(note(format!("📦 {}", count("wanted"))));
    }
    accessories.push(note(format!("🎁 {}", count("rewards"))));
    if one["round"] == true {
        accessories.push(tag("One round", "orange"));
    }
    if number(&one["xp"]).is_some_and(|xp| xp > 0.0) {
        accessories.push(note(format!("{} XP", data::amount(&one["xp"]))));
    }
    let goals = count("goals");
    let subtitle = format!("{goals} objective{}", if goals == 1 { "" } else { "s" });
    let icon = picture(text(one, "image"), "✓");
    Row { id: text(one, "id"), title: text(one, "name"), subtitle: &subtitle, icon, accessories, actions, ..Row::default() }.build()
}

fn traders_of(quests: &[Value]) -> BTreeSet<&str> {
    quests.iter().map(|quest| text(quest, "trader")).collect()
}

fn quest_matches(one: &Value, query: &str) -> bool {
    let strings = |field: &str| array(&one[field]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n");
    let names = |field: &str| array(&one[field]).iter().map(|item| text(item, "name")).collect::<Vec<_>>().join("\n");
    let goals: Vec<&str> = array(&one["goals"]).iter().filter_map(|goal| goal[0].as_str()).collect();
    matches(query, &[text(one, "name"), text(one, "about"), &goals.join("\n"), &strings("coins"), &strings("looks"), &names("rewards"), &names("wanted")])
}

fn quests(screen: &Value, view: &mut View) -> Page {
    let all = kept("quests");
    let all = array(&all);
    let (query, wanted) = (text(screen, "query"), text(screen, "filter"));
    let mut sections = vec![];
    for trader in traders_of(all).into_iter().filter(|trader| wanted == "all" || wanted == *trader) {
        let rows: Vec<Value> = all.iter().filter(|one| text(one, "trader") == trader && quest_matches(one, query)).map(|one| quest_row(one, all, "", view)).collect();
        if !rows.is_empty() {
            sections.push(ui::section(&format!("{trader} ({})", rows.len()), rows));
        }
    }
    Page::new("ARC Raiders Quests", searched(screen, "Search quests, objectives or rewards", sections, "Quests", view))
}

fn related(screen: &Value, view: &mut View) -> Page {
    let all = kept("quests");
    let all = array(&all);
    let quest = by_id(all, text(screen, "id"));
    let (before, after) = neighbours(quest, all);
    let mut rows = vec![];
    for (title, relation, found) in [("Must Be Done First", "Requires", before), ("Unlocked by This Quest", "Unlocks", after)] {
        if !found.is_empty() {
            rows.push(ui::section(title, found.into_iter().map(|one| quest_row(one, all, relation, view)).collect()));
        }
    }
    Page::new(format!("Related to {}", text(quest, "name")), list(rows, json!({"searchBarPlaceholder": "Search these quests"})))
}

fn bullets<'a>(lines: impl Iterator<Item = &'a str>) -> String {
    lines.map(|line| format!("- {}\n", cell(line))).collect()
}

fn quest(one: &Value, view: &mut View) -> Page {
    let all = kept("quests");
    let all = array(&all);
    let strings = |field: &str| array(&one[field]).iter().filter_map(Value::as_str).collect::<Vec<_>>();
    let xp = number(&one["xp"]).filter(|xp| *xp > 0.0).map(|xp| format!("{} XP", grouped(xp)));
    let mut goals = String::from(if one["round"] == true { "_Some of this must be done in a single round._\n\n" } else { "" });
    for goal in array(&one["goals"]) {
        let optional = if goal[1] == true { " _(optional)_" } else { "" };
        goals.push_str(&format!("- {}{optional}\n", cell(goal[0].as_str().unwrap_or_default())));
    }
    let mut rewards = table(array(&one["rewards"]));
    let looks: Vec<String> = strings("looks").iter().map(|look| format!("Cosmetic: {look}")).collect();
    let others = xp.as_deref().into_iter().chain(strings("coins")).chain(looks.iter().map(String::as_str));
    rewards.push_str(&format!("\n\n{}", bullets(others)));
    // A renamed quest is better known under its present name.
    let needs: Vec<&str> = array(&one["needs"]).iter().map(|entry| match text(by_id(all, text(entry, "id")), "name") {
        "" => text(entry, "name"),
        name => name,
    }).collect();
    let (_, after) = neighbours(one, all);
    let mut body = heading(text(one, "name"), text(one, "image"));
    let about = ui::escape_markdown(text(one, "about"));
    if !about.trim().is_empty() {
        body.push_str(&format!("\n\n> {}", about.trim().replace('\n', "\n> ")));
    }
    for (title, text) in [
        ("Objectives", goals),
        ("Required Items", table(array(&one["wanted"]))),
        ("Provided Items", table(array(&one["given"]))),
        ("Rewards", rewards),
        ("Requires", bullets(needs.iter().copied())),
        ("Unlocks", bullets(after.iter().map(|one| text(one, "name")))),
        ("Locations", bullets(strings("maps").into_iter())),
    ] {
        body.push_str(&section(title, &text));
    }
    let count = |field: &str| array(&one[field]).len().to_string();
    let tags = |values: Vec<&str>| values.into_iter().map(|value| (value.to_owned(), "secondarytext")).collect::<Vec<_>>();
    let mut facts = vec![Fact::Label("Trader", text(one, "trader").into()), Fact::Label("Objectives", count("goals")), Fact::Label("XP", xp.unwrap_or_default())];
    facts.extend(strings("coins").into_iter().map(|coins| Fact::Label("Reward", coins.into())));
    facts.push(Fact::Label("Reward Items", count("rewards")));
    if !array(&one["wanted"]).is_empty() {
        facts.push(Fact::Label("Required Items", count("wanted")));
    }
    facts.extend([
        Fact::Tags("Rules", if one["round"] == true { vec![("In one round".into(), "orange")] } else { vec![] }),
        Fact::Tags("Requires", tags(needs)),
        Fact::Tags("Maps", tags(strings("maps"))),
        Fact::Line,
        Fact::Link("MetaForge", "View on MetaForge".into(), page("quest", text(one, "id"))),
    ]);
    let actions = quest_actions(one, all, view);
    Page::new(text(one, "name"), detail(&body, facts, actions))
}

fn event_actions(event: &Value, view: &mut View) -> Vec<String> {
    let mut ids = vec![];
    if let Some(map) = data::find_map(text(event, "map")) {
        ids.push(view.action("Open Map", "open", data::map_page(map.slug)));
    }
    ids.push(copy(view, "Copy Event Name", text(event, "name"), "Name Copied"));
    ids.push(refresh(view));
    ids
}

fn events(screen: &Value, view: &mut View) -> Page {
    let (all, now, filter) = (kept("events"), data::now(), text(screen, "filter"));
    let mut sections = vec![];
    for (phase, title) in [(Phase::Active, "Active Now"), (Phase::Soon, "Starting Soon"), (Phase::Later, "Later")] {
        let mut rows = vec![];
        for event in array(&all["events"]) {
            let wanted = match filter.split_once(':') {
                Some(("map", map)) => text(event, "map") == map,
                Some((_, name)) => text(event, "name") == name,
                None => true,
            };
            if !wanted || data::phase(event, now) != phase {
                continue;
            }
            let mut actions = vec![view.action("View Details", "push", self::screen("event", json!({"event": event})))];
            actions.extend(event_actions(event, view));
            let start = event["start"].as_i64().unwrap_or(0);
            let (time, left) = (note(data::at(start, "%H:%M")), data::until(event, now));
            let accessories = match phase {
                Phase::Active => vec![tag("Active", "green")],
                Phase::Soon => vec![time, tag(left, "yellow")],
                _ => vec![time, note(left)],
            };
            let (name, map) = (text(event, "name"), text(event, "map"));
            let id = format!("{name}-{map}-{start}");
            rows.push(Row { id: &id, title: name, subtitle: map, icon: icon(event, "⏱"), accessories, keywords: vec![map.into()], actions }.build());
        }
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    if sections.is_empty() {
        sections.push(nothing("Events", view));
    }
    Page { polls: true, ..Page::new("ARC Raiders Events", list(sections, json!({"searchBarPlaceholder": "Search events"}))) }
}

/// What a new kind of event means for the players.
fn condition(name: &str) -> &'static str {
    match name {
        "Ceasefire" => "Players cannot hurt each other, while the ARC machines are more dangerous. It moves from map to map, and one map always has it.",
        "Snowblind" => "Only on Pendola Pass: less cold than a Cold Snap and shields last, but you see little, on the map too. Codes that lie in the snow open the locked storm huts.",
        _ => "",
    }
}

fn event(screen: &Value, view: &mut View) -> Page {
    let (event, now) = (&screen["event"], data::now());
    let (name, map) = (text(event, "name"), text(event, "map"));
    let [start, end] = ["start", "end"].map(|field| data::at(event[field].as_i64().unwrap_or(0), "%b %-d, %H:%M"));
    let (state, color) = match data::phase(event, now) {
        Phase::Active => ("Active", "green"),
        Phase::Soon => ("Soon", "yellow"),
        Phase::Later => ("Later", "secondarytext"),
        Phase::Over => ("Ended", "secondarytext"),
    };
    let about = condition(name);
    let about = if about.is_empty() { String::new() } else { format!("\n\n> {about}") };
    let body = format!("{}\n\n**Map:** {}{about}\n\n## Time\n\n| Start | End |\n|---|---|\n| {start} | {end} |", heading(name, text(event, "icon")), cell(map));
    let left = data::until(event, now);
    let facts = vec![
        Fact::Label("Map", map.into()),
        Fact::Tags("Status", vec![(state.into(), color)]),
        Fact::Label("Starts In", left),
        Fact::Line,
        Fact::Label("Start", start),
        Fact::Label("End", end),
        Fact::Label("Schedule Region", text(&kept("events"), "region").into()),
    ];
    let actions = event_actions(event, view);
    Page { polls: true, ..Page::new(name, detail(&body, facts, actions)) }
}

/// The names of all traders, sorted.
fn trader_names(stock: &Value) -> Vec<&str> {
    let mut names: Vec<&str> = array(&stock["traders"]).iter().map(|one| text(one, "name")).collect();
    if stock["ermal"] == true {
        names.push(ERMAL);
    }
    names.sort_unstable();
    names.dedup();
    names
}

/// The items of an offer: what one gets and what it costs.
fn offer_items(offer: &Value) -> Vec<Value> {
    let own = json!([offer["item"]]);
    known_items([&own, &offer["items"]])
}

fn barter(stock: &Value, query: &str, view: &mut View) -> Vec<Value> {
    let now = data::now();
    let mut offers: Vec<_> = array(&stock["offers"])
        .iter()
        .filter(|offer| {
            let names: Vec<&str> = array(&offer["items"]).iter().map(|item| text(item, "name")).chain([text(offer, "name")]).collect();
            matches(query, &names)
        })
        .map(|one| (data::offer(one, now), one))
        .collect();
    offers.sort_by_key(|((order, ..), one)| (*order, text(one, "name").to_lowercase()));
    let mut sections = vec![];
    let mut rows = vec![];
    for ((_, _, color, left), one) in offers {
        let mut actions = vec![view.action("View Offer", "push", screen("offer", json!({"offer": one})))];
        actions.extend(items_action("View Items", offer_items(one), view));
        actions.push(refresh(view));
        let accepted = format!("{} accepted", array(&one["items"]).len());
        let price = if number(&one["cost"]).is_some_and(|cost| cost > 0.0) { coins(&one["cost"]) } else { Value::Null };
        rows.push(Row { id: text(one, "id"), title: text(one, "name"), subtitle: &accepted, icon: icon(&one["item"], "⇄"), accessories: vec![price, tag(left, color)], actions, ..Row::default() }.build());
    }
    if !rows.is_empty() {
        sections.push(ui::section(&format!("{ERMAL}: Barter Offers ({})", rows.len()), rows));
    }
    let mut rows = vec![];
    for one in array(&stock["services"]).iter().filter(|one| matches(query, &[text(one, "name"), text(one, "about")])) {
        let actions = vec![view.action("View Service", "push", screen("service", json!({"service": one}))), refresh(view)];
        rows.push(Row { id: text(one, "id"), title: text(one, "name"), subtitle: text(one, "about"), icon: glyph("🔨", "primarytext"), accessories: vec![coins(&one["cost"])], actions, ..Row::default() }.build());
    }
    if !rows.is_empty() {
        sections.push(ui::section(&format!("{ERMAL}: Services"), rows));
    }
    sections
}

fn traders(screen: &Value, view: &mut View) -> Page {
    let stock = kept("traders");
    let (query, wanted) = (text(screen, "query"), text(screen, "filter"));
    let mut sections = vec![];
    for trader in trader_names(&stock).into_iter().filter(|name| wanted == "all" || wanted == *name) {
        if trader == ERMAL && stock["ermal"] == true {
            sections.extend(barter(&stock, query, view));
        }
        for shop in array(&stock["traders"]).iter().filter(|shop| text(shop, "name") == trader) {
            let mut rows = vec![];
            for one in array(&shop["items"]).iter().filter(|one| matches(query, &[text(one, "name"), text(one, "about"), text(one, "type")])) {
                let actions = vec![
                    view.action("View Details", "push", self::screen("item", json!({"item": one, "trader": trader}))),
                    open_page("item", one, view),
                    copy(view, "Copy Item Name", text(one, "name"), "Name Copied"),
                    refresh(view),
                ];
                let id = format!("{trader}-{}", text(one, "id"));
                rows.push(Row { id: &id, title: text(one, "name"), subtitle: text(one, "type"), icon: icon(one, "📦"), accessories: vec![rarity(one), coins(&one["price"])], actions, ..Row::default() }.build());
            }
            if !rows.is_empty() {
                sections.push(ui::section(&format!("{trader} ({})", rows.len()), rows));
            }
        }
    }
    Page { polls: true, ..Page::new("ARC Raiders Traders", searched(screen, "Search trader items and offers", sections, "Items", view)) }
}

fn offer(one: &Value, view: &mut View) -> Page {
    let (_, state, color, left) = data::offer(one, data::now());
    let name = text(one, "name");
    let mut body = heading(name, text(&one["item"], "icon"));
    if !text(one, "about").is_empty() {
        body.push_str(&format!("\n\n{}", cell(text(one, "about"))));
    }
    let price = cost(&one["cost"]);
    body.push_str(&format!("\n\n**Coin cost:** {price}{}", section("Accepted Items", &table(array(&one["items"])))));
    let [start, end] = ["start", "end"].map(|field| data::at(one[field].as_i64().unwrap_or(0), "%b %-d, %H:%M"));
    let facts = vec![
        Fact::Label("Trader", ERMAL.into()),
        Fact::Tags("Status", vec![(state.into(), color)]),
        Fact::Label("Timing", left),
        Fact::Label("Coin Cost", price),
        Fact::Line,
        Fact::Label("Available From", start),
        Fact::Label("Available Until", end),
    ];
    let mut actions = vec![];
    if one["item"].is_object() {
        actions.push(open_page("item", &one["item"], view));
    }
    actions.extend(items_action("View Items", offer_items(one), view));
    actions.push(copy(view, "Copy Offer Name", name, "Name Copied"));
    Page { polls: true, ..Page::new(name, detail(&body, facts, actions)) }
}

fn service(one: &Value, view: &mut View) -> Page {
    let name = text(one, "name");
    let about = ui::escape_markdown(text(one, "about"));
    let body = format!("{}\n\n{about}\n\n**Coin cost:** {}{}", heading(name, ""), cost(&one["cost"]), section("Accepted Items", &table(array(&one["items"]))));
    let mut actions: Vec<String> = items_action("View Items", known_items([&one["items"]]), view).into_iter().collect();
    actions.push(copy(view, "Copy Service Name", name, "Name Copied"));
    Page::new(name, detail(&body, vec![], actions))
}

fn maps(view: &mut View) -> Page {
    let rows = MAPS.iter().map(|map| {
        let url = data::map_page(map.slug);
        let actions = vec![view.action("Open Interactive Map", "open", url.clone()), copy(view, "Copy Map URL", &url, "Link Copied")];
        Row { id: map.slug, title: map.name, subtitle: map.about, icon: picture(map.icon, "🗺"), actions, ..Row::default() }.build()
    });
    Page::new("ARC Raiders Maps", list(rows.collect(), json!({"searchBarPlaceholder": "Select a map to open"})))
}

fn blueprints(screen: &Value, view: &mut View) -> Page {
    let all = kept("blueprints");
    let all = array(&all);
    let filter = text(screen, "filter");
    let done = all.iter().filter(|one| found(text(one, "id")).0).count();
    let mut rows = vec![];
    for one in all {
        let (obtained, spare) = found(text(one, "id"));
        if (filter == "obtained" && !obtained) || (filter == "needed" && obtained) {
            continue;
        }
        let mut actions = vec![mark(one, view), view.action("View Details", "push", self::screen("item", json!({"item": one, "collection": true})))];
        actions.extend(duplicates(one, view));
        actions.extend([open_page("item", one, view), copy(view, "Copy Blueprint Name", text(one, "name"), "Name Copied"), refresh(view)]);
        let subtitle = match spare {
            0 => String::new(),
            1 => "+1 duplicate".into(),
            _ => format!("+{spare} duplicates"),
        };
        let keywords: Vec<String> = text(one, "area").split(',').chain([text(one, "rarity")]).map(str::trim).filter(|word| !word.is_empty()).map(Into::into).collect();
        rows.push(Row { id: text(one, "id"), title: text(one, "name"), subtitle: &subtitle, icon: icon(one, "📄"), accessories: vec![ring(obtained), rarity(one)], keywords, actions }.build());
    }
    if rows.is_empty() {
        rows.push(nothing("Blueprints", view));
    }
    Page::new(format!("Blueprints ({done}/{})", all.len()), list(rows, json!({"searchBarPlaceholder": "Search blueprints"})))
}

fn by_id<'a>(all: &'a [Value], id: &str) -> &'a Value {
    all.iter().find(|one| text(one, "id") == id).unwrap_or(&Value::Null)
}

// ---- the app

struct Raiders<'a>(&'a str);

impl App for Raiders<'_> {
    fn home(&self, payload: &Value) -> Value {
        let query = ui::clean_line(text(payload, "searchText"), 300);
        let own = |kind: &str| screen(kind, json!({"server": true, "filter": "all", "query": query}));
        match self.0 {
            "search-items" => own("items"),
            "search-arcs" => own("arcs"),
            "search-quests" => own("quests"),
            "traders" => own("traders"),
            "event-timers" => screen("events", json!({"filter": "all"})),
            "blueprints" => screen("blueprints", json!({"filter": "all"})),
            _ => screen("maps", json!({})),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if matches!(kind.as_str(), "items" | "blueprints") && screen["searching"] != true {
            remember(sdk::read_store(ctx, STORE).await?);
        }
        match kind.as_str() {
            "items" => {
                kit::settle(screen).await;
                let (found, more) = data::search(text(screen, "query"), text(screen, "filter"), 1).await?;
                set(screen, "found", found);
                set(screen, "more", more);
                set(screen, "page", 1);
            }
            "item" => {
                let whole = data::whole(text(&screen["item"], "id")).await?;
                set(screen, "whole", whole);
            }
            "arcs" | "quests" | "events" | "traders" | "blueprints" => {
                let again = screen["searching"] == true || screen["polled"] == true;
                if !again || kept(&kind).is_null() {
                    data::load(&kind).await?;
                }
            }
            // The screen of one event has a refresh action too.
            "event" if screen["polled"] != true && screen["opened"] == true => data::load("events").await?,
            _ => {}
        }
        set(screen, "opened", true);
        Ok(())
    }

    async fn more(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["more"] != true {
            return Ok(());
        }
        let page = screen["page"].as_u64().unwrap_or(1) + 1;
        let (new, more) = data::search(text(screen, "query"), text(screen, "filter"), page).await?;
        let mut found = array(&screen["found"]).to_vec();
        for one in new {
            if by_id(&found, text(&one, "id")).is_null() {
                found.push(one);
            }
        }
        set(screen, "found", found);
        set(screen, "more", more);
        set(screen, "page", page);
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let mut options = vec![];
        let mut add = |value: String, title: &str| options.push((value, title.to_owned()));
        let title = match text(screen, "kind") {
            "items" => {
                add("all".into(), "All Items");
                TYPES.iter().for_each(|kind| add(format!("type:{kind}"), kind));
                RARITIES.iter().for_each(|(rarity, _)| add(format!("rarity:{rarity}"), &format!("Rarity: {rarity}")));
                "Filter Items"
            }
            "quests" => {
                add("all".into(), "All Traders");
                traders_of(array(&kept("quests"))).into_iter().for_each(|name| add(name.into(), name));
                "Filter by Trader"
            }
            "traders" => {
                add("all".into(), "All Traders");
                trader_names(&kept("traders")).into_iter().for_each(|name| add(name.into(), name));
                "Filter by Trader"
            }
            "events" => {
                add("all".into(), "All Events");
                let all = kept("events");
                for kind in ["map", "name"] {
                    let names: BTreeSet<&str> = array(&all["events"]).iter().map(|event| text(event, kind)).filter(|name| !name.is_empty()).collect();
                    names.into_iter().for_each(|name| add(format!("{kind}:{name}"), name));
                }
                "Filter by Map or Event"
            }
            "blueprints" => {
                add("all".into(), "All Blueprints");
                add("needed".into(), "Needed");
                add("obtained".into(), "Obtained");
                "Filter Blueprints"
            }
            _ => return None,
        };
        Some(view.dropdown(title, text(screen, "filter"), "filter", options.iter().map(|(value, title)| (value.as_str(), title.as_str()))))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let id = text(screen, "id");
        match text(screen, "kind") {
            "items" => items(screen, view),
            "item" => item(screen, view),
            "refs" => refs(screen, view),
            "arcs" => enemies(screen, view),
            "arc" => enemy(by_id(array(&kept("arcs")), id), view),
            "quests" => quests(screen, view),
            "quest" => quest(by_id(array(&kept("quests")), id), view),
            "related" => related(screen, view),
            "events" => events(screen, view),
            "event" => event(screen, view),
            "traders" => traders(screen, view),
            "offer" => offer(&screen["offer"], view),
            "service" => service(&screen["service"], view),
            "blueprints" => blueprints(screen, view),
            _ => maps(view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "filter" {
            let chosen = ui::clean_line(text(&payload["formValues"], "value"), 300);
            set(screen, "filter", if chosen.is_empty() { "all".into() } else { chosen });
            return Ok(if screen["kind"] == "items" { After::Reload } else { After::Redraw });
        }
        let (id, name, verb) = (text(&data, "id").to_owned(), show(&data["name"]), verb.to_owned());
        if id.is_empty() {
            return Ok(After::Redraw);
        }
        let (said, spare, all) = kit::change(ctx, STORE, move |store| {
            let (obtained, spare) = (store[&id]["obtained"] == true, store[&id]["duplicates"].as_u64().unwrap_or(0));
            let (said, obtained, spare) = match verb.as_str() {
                "mark" if obtained => ("Marked as Needed", false, spare),
                "mark" => ("Marked as Obtained", true, spare),
                // Who owns a second one has the first one too.
                "more" => ("Added Duplicate", true, spare.saturating_add(1)),
                _ => ("Removed Duplicate", true, spare.saturating_sub(1)),
            };
            set(store, &id, json!({"obtained": obtained, "duplicates": spare}));
            Ok((said, spare, store.clone()))
        })
        .await?;
        remember(all);
        Ok(After::Said(said.into(), if said.starts_with("Marked") { name } else { format!("{name} ({spare} in total)") }))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Raiders(command), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quests_know_what_comes_before_and_after() {
        let quest = |id: &str, needs: &[&str]| json!({"id": id, "needs": needs.iter().map(|id| json!({"id": id})).collect::<Vec<_>>()});
        let all = [quest("a", &[]), quest("b", &["a", "gone"]), quest("c", &["b"])];
        let (before, after) = neighbours(&all[1], &all);
        assert_eq!((text(before[0], "id"), text(after[0], "id"), before.len(), after.len()), ("a", "c", 1, 1));
    }

    #[test]
    fn traders_are_sorted_with_the_barterer_among_them() {
        let stock = json!({"ermal": true, "traders": [{"name": "Zed"}, {"name": "Ann"}]});
        assert_eq!(trader_names(&stock), ["Ann", ERMAL, "Zed"]);
        assert!(trader_names(&Value::Null).is_empty());
    }

    #[test]
    fn prices_are_words() {
        assert_eq!((cost(&json!(12500)), cost(&json!(0)), cost(&json!("x"))), ("12,500 coins".into(), "No coin cost".into(), "No coin cost".into()));
        assert_eq!((coins(&json!(1200)), coins(&json!(null))), (note("🪙 1,200"), note("")));
    }
}
