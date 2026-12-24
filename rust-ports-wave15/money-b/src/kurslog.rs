//! Kurslog: exchange rates of many exchangers. Every command starts with its own first screen;
//! the rates of a direction and the amount form lie on top of it in `state.stack`.
mod check;
mod direction;
mod format;

use crate::kit::{self, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const SITE: &str = "https://kurslog.com";
const MOST_SAVED: usize = 500;

/// Currencies, exchangers and cities have names that fit into an address as they are.
fn slug(text: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
    (1..=100).contains(&text.len()) && text.bytes().all(plain)
}

async fn api(path: &str) -> Result<Value, String> {
    web::Request::get(format!("{SITE}/api{path}")).header("Accept-Language", "en").json().await
}

fn pair_link(from: &str, to: &str) -> String {
    format!("{SITE}/en/{from}-to-{to}")
}

/// `list` is `exchangers`, `hidden` or `directions`; a direction is kept as `from-to-to`.
fn saved_has(saved: &Value, list: &str, value: &str) -> bool {
    kit::list(&saved[list]).iter().any(|known| known == value)
}

async fn saved(ctx: &ExtensionContext) -> Result<Value, String> {
    let store = sdk::read_store(ctx, "saved").await?;
    let clean = |list: &str| -> Vec<Value> {
        let known = kit::list(&store[list]).iter();
        known.filter(|value| value.as_str().is_some_and(slug)).take(MOST_SAVED).cloned().collect()
    };
    Ok(json!({"directions": clean("directions"), "exchangers": clean("exchangers"), "hidden": clean("hidden")}))
}

/// Adds the value to a list or takes it out, and says whether it is in now.
async fn toggle(ctx: &ExtensionContext, state: &mut Value, list: &str, value: &str) -> Result<bool, String> {
    if !matches!(list, "directions" | "exchangers" | "hidden") || !slug(value) {
        return Err("This cannot be saved".into());
    }
    let add = !saved_has(&state["saved"], list, value);
    let (name, entry) = (list.to_owned(), value.to_owned());
    sdk::update_store(ctx, "saved", move |store: &mut Value| -> Result<(), String> {
        let mut known = kit::list(&store[&name]).to_vec();
        known.retain(|value| *value != entry);
        if add && known.len() >= MOST_SAVED {
            return Err(format!("You can keep up to {MOST_SAVED} of them"));
        }
        if add {
            known.push(json!(entry));
        }
        if !store.is_object() {
            *store = json!({});
        }
        store[&name] = json!(known);
        Ok(())
    })
    .await?;
    state["saved"] = saved(ctx).await?;
    Ok(add)
}

fn pick(raw: &Value, texts: &[&str], numbers: &[&str]) -> Value {
    let mut row = json!({});
    for key in texts {
        row[key] = json!(ui::clean_line(ui::text(raw, key), 300));
    }
    for key in numbers {
        row[key] = json!(kit::number(&raw[key]));
    }
    row
}

fn popular(raw: &Value) -> Option<Value> {
    let texts = [
        "from_currency", "to_currency", "from_name_en", "to_name_en", "from_currency_name", "to_currency_name",
        "from_icon_img",
    ];
    let mut row = pick(raw, &texts, &["rate_in", "rate_out", "exchanger_count"]);
    let tags: Vec<Value> = kit::list(&raw["from_tags"])
        .iter()
        .chain(kit::list(&raw["to_tags"]))
        .filter_map(|tag| Some(json!([tag["id"].as_i64()?.to_string(), ui::clean_line(ui::text(tag, "name_en"), 60)])))
        .collect();
    row["tags"] = json!(tags);
    (slug(ui::text(&row, "from_currency")) && slug(ui::text(&row, "to_currency"))).then_some(row)
}

fn exchanger(raw: &Value) -> Option<Value> {
    let numbers = [
        "average_rating", "trust_score_total", "pairs_count", "review_count", "problem_count",
        "monitoring_reviews_count",
    ];
    let mut row = pick(raw, &["name", "internal_url", "status"], &numbers);
    row["trust"] = json!(format::trust_name(raw));
    row["about"] = json!(format::plain(ui::text(raw, "trust_status_explanation")));
    slug(ui::text(&row, "internal_url")).then_some(row)
}

async fn rows(path: &str, read: fn(&Value) -> Option<Value>) -> Result<Value, String> {
    let reply = api(path).await?;
    let rows = reply.as_array().ok_or("Kurslog has changed its answer format")?;
    Ok(rows.iter().filter_map(read).take(1000).collect())
}

/// Loads what the first screen of a command shows.
async fn load(state: &mut Value, command: &str) -> Result<(), String> {
    let directions = |limit: u32| format!("/raycast/directions/popular?limit={limit}");
    match command {
        "exchange-rates" => state["directions"] = rows(&directions(30), popular).await?,
        "quick-search" => state["directions"] = rows(&directions(100), popular).await?,
        "exchangers" => state["exchangers"] = rows("/raycast/exchangers/list", exchanger).await?,
        "favorites" => {
            let path = directions(100);
            let (popular, exchangers) =
                tokio::join!(rows(&path, popular), rows("/raycast/exchangers/list", exchanger));
            (state["directions"], state["exchangers"]) = (popular?, exchangers?);
        }
        _ => {}
    }
    Ok(())
}

fn direction_key(row: &Value) -> String {
    format!("{}-to-{}", ui::text(row, "from_currency"), ui::text(row, "to_currency"))
}

fn direction_row(view: &mut View, row: &Value, favorite: bool) -> Value {
    let text = |key: &str, other: &str| {
        let text = ui::text(row, key);
        if text.is_empty() { ui::text(row, other).to_uppercase() } else { text.to_owned() }
    };
    let (from, to) = (ui::text(row, "from_currency"), ui::text(row, "to_currency"));
    let title = format!("{} → {}", text("from_name_en", "from_currency"), text("to_name_en", "to_currency"));
    let rate = match format::ratio(row) {
        Some(_) => format::rate(
            row,
            &text("from_currency_name", "from_currency"),
            &text("to_currency_name", "to_currency"),
        ),
        None => String::new(),
    };
    let key = direction_key(row);
    let mut actions = vec![
        view.action("Rates", "rates", json!({"from": from, "to": to})),
        view.action("Open in Browser", "open", pair_link(from, to)),
    ];
    if !rate.is_empty() {
        actions.push(view.action("Copy Rate", "copy", rate.as_str()));
    }
    let mark = if favorite { "Remove from Favorites" } else { "Add to Favorites" };
    actions.push(view.action(mark, "toggle", json!({"list": "directions", "value": key})));
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let count = kit::number(&row["exchanger_count"]).map(|n| format!("{n} exchangers"));
    let note = [favorite.then(|| "♥".to_owned()), count].into_iter().flatten().collect::<Vec<_>>().join(" ");
    let mut item = ui::list_item(&key, &title, &rate, Some(&note), actions);
    let words = [from, to, ui::text(row, "from_currency_name"), ui::text(row, "to_currency_name")];
    item["props"]["keywords"] = json!(words);
    let icon = ui::text(row, "from_icon_img");
    if icon.starts_with('/') && !icon.starts_with("//") {
        item["props"]["icon"] = json!({"source": format!("{SITE}{icon}")});
    }
    item
}

fn exchanger_row(view: &mut View, saved: &Value, row: &Value, detail: bool) -> Value {
    let (name, url) = (ui::text(row, "name"), ui::text(row, "internal_url"));
    let favorite = saved_has(saved, "exchangers", url);
    let hidden = saved_has(saved, "hidden", url);
    let mut actions = vec![
        view.action("Open in Browser", "open", format!("{SITE}/en/exchangers/{url}")),
        view.action("Copy Name", "copy", name),
    ];
    let mark = if favorite { "Remove from Favorites" } else { "Add to Favorites" };
    actions.push(view.action(mark, "toggle", json!({"list": "exchangers", "value": url})));
    if detail {
        let mark = if hidden { "Show Exchanger" } else { "Hide Exchanger" };
        actions.push(view.action(mark, "toggle", json!({"list": "hidden", "value": url})));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let rating = kit::number(&row["average_rating"]).map_or_else(|| "Not rated".into(), |n| format!("★ {n:.1}"));
    let number = |key: &str| kit::number(&row[key]).map_or_else(|| "—".into(), format::number);
    let trust = ui::text(row, "trust");
    let note = if favorite { format!("♥ {trust}") } else { trust.to_owned() };
    // Next to the details there is no room for the numbers, which the details repeat anyway.
    let subtitle = if detail { String::new() } else { format!("{rating} · {} pairs", number("pairs_count")) };
    let mut item = ui::list_item(url, name, &subtitle, Some(note.trim()), actions);
    item["props"]["keywords"] = json!([url]);
    if !detail {
        return item;
    }
    let label = |title: &str, text: String| kit::label("List.Item.Detail", title, &text);
    let mut facts = vec![label("Rating", rating), label("Trust Score", number("trust_score_total"))];
    if !trust.is_empty() {
        facts.push(label("Trust Status", trust.into()));
    }
    facts.extend([
        label("Currency Pairs", number("pairs_count")),
        label("Reviews", number("review_count")),
        label("Problems", number("problem_count")),
    ]);
    if kit::number(&row["monitoring_reviews_count"]).is_some_and(|n| n > 0.0) {
        facts.push(label("Reviews Being Checked", number("monitoring_reviews_count")));
    }
    facts.push(label("Status", if row["status"] == "active" { "Active" } else { "Inactive" }.into()));
    let mut card = ui::node("List.Item.Detail", json!({"markdown": ui::escape_markdown(ui::text(row, "about"))}), vec![]);
    card["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), facts);
    item["children"] = json!([card]);
    item
}

fn is_favorite(saved: &Value, row: &Value) -> bool {
    saved_has(saved, "directions", &direction_key(row))
}

fn exchange_rates(state: &mut Value) -> Value {
    let mut view = View::default();
    let (saved, tag) = (state["saved"].clone(), ui::text(state, "tag").to_owned());
    let rows = kit::list(&state["directions"]).to_vec();
    let tags = |row: &Value| kit::list(&row["tags"]).to_vec();
    // A tag is worth a choice when it is there at least twice.
    let mut counted: Vec<(Value, usize)> = vec![];
    for found in rows.iter().flat_map(tags) {
        match counted.iter_mut().find(|(known, _)| known[0] == found[0]) {
            Some((_, count)) => *count += 1,
            None => counted.push((found, 1)),
        }
    }
    let shown = rows.iter().filter(|row| tag == "all" || tags(row).iter().any(|known| known[0] == tag));
    let (liked, others): (Vec<&Value>, Vec<&Value>) = shown.partition(|row| is_favorite(&saved, row));
    let mut sections = vec![];
    for (title, favorite, rows) in [("Favorites", true, liked), ("Popular", false, others)] {
        if !rows.is_empty() {
            let rows = rows.into_iter().map(|row| direction_row(&mut view, row, favorite)).collect();
            sections.push(ui::section(title, rows));
        }
    }
    if sections.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        sections.push(ui::empty("List.EmptyView", "No directions", "Choose another filter or refresh", &[refresh]));
    }
    let choices = counted.iter().filter(|(_, count)| *count >= 2);
    let choices = choices.filter_map(|(tag, _)| Some((tag[0].as_str()?, tag[1].as_str()?)));
    let options = std::iter::once(("all", "All")).chain(choices);
    let dropdown = view.dropdown("Filter by tag", &tag, "tag", options);
    let props = json!({"searchBarPlaceholder": "Search directions", "searchBarAccessory": dropdown});
    kit::finish(view, state, "Exchange Rates", ui::node("List", props, sections))
}

/// Every word has to be somewhere in the names of the two currencies.
fn matches(row: &Value, query: &str) -> bool {
    let names = [
        "from_currency", "to_currency", "from_name_en", "to_name_en", "from_currency_name", "to_currency_name",
    ];
    let text = names.map(|key| ui::text(row, key).to_lowercase()).join(" ");
    query.to_lowercase().split_whitespace().all(|word| text.contains(word))
}

fn quick_search(state: &mut Value) -> Value {
    let mut view = View::default();
    let (saved, query) = (state["saved"].clone(), ui::text(state, "query").to_owned());
    let found: Vec<Value> =
        kit::list(&state["directions"]).iter().filter(|row| matches(row, &query)).cloned().collect();
    let mut rows: Vec<Value> =
        found.iter().map(|row| direction_row(&mut view, row, is_favorite(&saved, row))).collect();
    if rows.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let text = "Only the 100 most popular directions are searched. Check Rate knows all of them.";
        rows.push(ui::empty("List.EmptyView", "No matching direction", text, &[refresh]));
    }
    let props = json!({
        "searchText": query,
        "searchBarPlaceholder": "For example: usdt trc20 monobank",
        "filtering": false,
        "__hasServerSearch": true,
    });
    kit::finish(view, state, "Quick Search", ui::node("List", props, rows))
}

fn exchangers(state: &mut Value) -> Value {
    let mut view = View::default();
    let saved = state["saved"].clone();
    let mut rows = kit::list(&state["exchangers"]).to_vec();
    let score = |row: &Value| kit::number(&row["trust_score_total"]).unwrap_or(0.0);
    rows.sort_by(|a, b| score(b).total_cmp(&score(a)));
    let place = |row: &Value| match (saved_has(&saved, "hidden", ui::text(row, "internal_url")), row["status"] == "active") {
        (true, _) => "Hidden",
        (_, true) => "Active",
        _ => "Inactive",
    };
    let mut sections = vec![];
    for title in ["Active", "Inactive", "Hidden"] {
        let items: Vec<Value> = rows
            .iter()
            .filter(|row| place(row) == title)
            .map(|row| exchanger_row(&mut view, &saved, row, true))
            .collect();
        if !items.is_empty() {
            sections.push(ui::section(&format!("{title} ({})", items.len()), items));
        }
    }
    let some = !sections.is_empty();
    if !some {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        sections.push(ui::empty("List.EmptyView", "No exchangers", "Kurslog sent an empty list", &[refresh]));
    }
    let props = json!({"searchBarPlaceholder": "Search exchangers", "isShowingDetail": some});
    kit::finish(view, state, "Exchangers", ui::node("List", props, sections))
}

fn favorites(state: &mut Value) -> Value {
    let mut view = View::default();
    let saved = state["saved"].clone();
    let mut directions = vec![];
    for key in kit::list(&saved["directions"]).iter().filter_map(Value::as_str) {
        let known = kit::list(&state["directions"]).iter().find(|row| direction_key(row) == key).cloned();
        // A direction that is not popular any more has no rate in the list, but still opens.
        let row = known.or_else(|| {
            let (from, to) = key.split_once("-to-")?;
            Some(json!({"from_currency": from, "to_currency": to}))
        });
        directions.extend(row.map(|row| direction_row(&mut view, &row, true)));
    }
    let mut liked = vec![];
    for url in kit::list(&saved["exchangers"]).iter().filter_map(Value::as_str) {
        let known = kit::list(&state["exchangers"]).iter().find(|row| row["internal_url"] == url).cloned();
        let row = known.unwrap_or_else(|| json!({"name": url, "internal_url": url}));
        liked.push(exchanger_row(&mut view, &saved, &row, false));
    }
    let mut sections = vec![];
    for (title, rows) in [("Directions", directions), ("Exchangers", liked)] {
        if !rows.is_empty() {
            sections.push(ui::section(title, rows));
        }
    }
    if sections.is_empty() {
        let text = "Use Add to Favorites in Exchange Rates or Exchangers";
        sections.push(ui::empty("List.EmptyView", "No favorites yet", text, &[]));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search favorites"}), sections);
    kit::finish(view, state, "My Favorites", root)
}

/// Draws whatever is on top.
async fn render(state: &mut Value, command: &str) -> Value {
    if let Some(top) = kit::list(&state["stack"]).last().cloned() {
        return match ui::text(&top, "kind") {
            "amount" => direction::amount_view(state, &top, None),
            _ => direction::view(state, &top),
        };
    }
    match command {
        "check-rate" => check::view(state).await,
        "exchangers" => exchangers(state),
        "favorites" => favorites(state),
        "quick-search" => quick_search(state),
        _ => exchange_rates(state),
    }
}

/// Loads the first screen, or says why that did not work.
async fn start(state: &mut Value, command: &str) -> Value {
    match load(state, command).await {
        Ok(()) => render(state, command).await,
        Err(reason) => kit::trouble(state, "Kurslog", "Could not load this from Kurslog", &reason, kit::Also::Nothing),
    }
}

fn push(state: &mut Value, frame: Value) {
    if let Some(stack) = state["stack"].as_array_mut() {
        stack.push(frame);
    }
}

fn pop(state: &mut Value) {
    if let Some(stack) = state["stack"].as_array_mut() {
        stack.pop();
    }
}

fn top(state: &mut Value) -> Option<&mut Value> {
    state["stack"].as_array_mut()?.last_mut()
}

/// Loads the direction on top. The frame stays when that fails, so it can be tried again.
async fn load_top(state: &mut Value, command: &str) -> Value {
    let loaded = match top(state) {
        Some(frame) => direction::load(frame).await,
        None => Ok(()),
    };
    match loaded {
        Ok(()) => render(state, command).await,
        Err(reason) => kit::trouble(state, "Kurslog", "Could not load the rates", &reason, kit::Also::Back),
    }
}

fn set_amount(state: &mut Value, payload: &Value) -> Result<(), Value> {
    let text = ui::clean_line(kit::field(payload, "amount"), 60);
    let amount = format::amount(&text);
    if amount.is_none() && !text.is_empty() {
        let mut frame = top(state).cloned().unwrap_or_default();
        frame["text"] = json!(text);
        return Err(direction::amount_view(state, &frame, Some("Enter a number such as 1000 or 0.5")));
    }
    pop(state);
    // An empty field takes the amount away again.
    if let Some(frame) = top(state) {
        frame["amount"] = json!(amount);
    }
    Ok(())
}

async fn act(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let text = data.as_str().unwrap_or_default();
    let on_top = !kit::list(&state["stack"]).is_empty();
    match verb.as_str() {
        "open" => return ui::open_url(ctx, text).await,
        "copy" => return ui::copy_text(ctx, text, "Copied").await,
        "toggle" => {
            let (list, value) = (ui::text(&data, "list"), ui::text(&data, "value"));
            let added = toggle(ctx, state, list, value).await?;
            let message = match (list, added) {
                ("hidden", true) => "Exchanger hidden. Exchangers can show it again.",
                ("hidden", false) => "Exchanger is visible again",
                (_, true) => "Added to favorites",
                (_, false) => "Removed from favorites",
            };
            return Ok(kit::noticed(render(state, command).await, message, true));
        }
        "refresh" if on_top => return Ok(load_top(state, command).await),
        "refresh" => return Ok(start(state, command).await),
        "rates" => {
            push(state, direction::frame(ui::text(&data, "from"), ui::text(&data, "to"), None, ""));
            return Ok(load_top(state, command).await);
        }
        "swap" => {
            let old = top(state).cloned().unwrap_or_default();
            let amount = kit::number(&old["amount"]);
            push(state, direction::frame(ui::text(&old, "to"), ui::text(&old, "from"), amount, ui::text(&old, "city")));
            return Ok(load_top(state, command).await);
        }
        "check" => match check::submit(state, payload).await? {
            Ok(frame) => {
                push(state, frame);
                return Ok(load_top(state, command).await);
            }
            Err(form) => return Ok(form),
        },
        "field" => return check::change(state, text, kit::field(payload, "value")).await,
        "swap-form" => return check::swap(state).await,
        "set-amount" => {
            if let Err(form) = set_amount(state, payload) {
                return Ok(form);
            }
        }
        "amount" => {
            let from = top(state).map(|frame| frame["from"].clone());
            let amount = top(state).and_then(|frame| kit::number(&frame["amount"]));
            let known = amount.map(|amount| amount.to_string()).unwrap_or_default();
            push(state, json!({"kind": "amount", "from": from, "text": known}));
        }
        "sort" => {
            if let Some(frame) = top(state) {
                frame["sort"] = json!(ui::bounded(kit::field(payload, "value"), 40));
            }
        }
        "tag" => state["tag"] = json!(ui::bounded(kit::field(payload, "value"), 40)),
        "back" => pop(state),
        _ => {}
    }
    Ok(render(state, command).await)
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        RUN => {
            *state = json!({"saved": saved(ctx).await?, "stack": [], "tag": "all", "query": "", "form": check::blank()});
            Ok(start(state, command).await)
        }
        ACT => act(ctx, command, payload, state).await,
        SEARCH if command == "quick-search" && kit::list(&state["stack"]).is_empty() => {
            state["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 200));
            Ok(quick_search(state))
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_names_get_into_addresses() {
        assert!(slug("usdt-trc20") && slug("A_1"));
        for bad in ["", "a/b", "..", "a?b", "a b", "грн", &"a".repeat(101)] {
            assert!(!slug(bad), "{bad}");
        }
    }

    #[test]
    fn a_search_finds_all_words_in_any_order() {
        let row = json!({"from_currency": "usdt-trc20", "to_currency": "monobank-uah", "to_name_en": "Monobank UAH"});
        for good in ["", "usdt trc20 monobank", "MONO usdt", "  uah "] {
            assert!(matches(&row, good), "{good}");
        }
        assert!(!matches(&row, "usdt privat"));
    }

    #[test]
    fn unusable_rows_are_dropped() {
        assert!(popular(&json!({"from_currency": "a", "to_currency": "../b"})).is_none());
        assert!(popular(&json!({"from_currency": "a", "to_currency": "b", "from_tags": [{"id": "x"}]})).is_some());
        assert!(exchanger(&json!({"name": "x"})).is_none() && exchanger(&json!(null)).is_none());
    }
}
