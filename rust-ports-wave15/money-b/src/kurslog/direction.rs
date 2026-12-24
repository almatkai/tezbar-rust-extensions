//! The rates of all exchangers for one direction, and the form for an amount.
use super::{api, format, pair_link, saved_has, slug, SITE};
use crate::kit;
use serde_json::{json, Value};
use std::cmp::Ordering;
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::ui::{self, View};

const MOST_ROWS: usize = 100;
/// Value, title, and the name that Kurslog knows it by.
const SORTS: [(&str, &str, &str); 3] =
    [("bestRate", "Best Rate", "best_rate"), ("rating", "Rating", "trust_score"), ("favorites", "Favorites", "favorites")];

pub fn frame(from: &str, to: &str, amount: Option<f64>, city: &str) -> Value {
    json!({"kind": "direction", "from": from, "to": to, "amount": amount, "city": city, "sort": "bestRate", "rates": []})
}

/// Fills the frame with fresh rates.
pub async fn load(frame: &mut Value) -> Result<(), String> {
    let (from, to, city) = (ui::text(frame, "from"), ui::text(frame, "to"), ui::text(frame, "city"));
    let city = if city.is_empty() { String::new() } else { format!("?city_url={}", sdk::encode_component(city)) };
    let reply = api(&format!("/rates/direction/{from}-to-{to}{city}")).await?;
    let exchangers = reply["exchangers"].as_array().ok_or("Kurslog has changed its answer format")?;
    let mut rates = vec![];
    for exchanger in exchangers.iter().filter(|e| slug(ui::text(e, "exchanger_internal_url"))) {
        for rate in kit::list(&exchanger["rates"]).iter().filter(|rate| format::ratio(rate).is_some()) {
            let mut row = json!({});
            for key in ["rate_in", "rate_out", "reserves", "min_amount", "max_amount"] {
                row[key] = json!(kit::number(&rate[key]));
            }
            for key in ["from_currency_name", "to_currency_name", "params"] {
                row[key] = json!(ui::clean_line(ui::text(rate, key), 200));
            }
            row["exchanger_id"] = exchanger["exchanger_id"].clone();
            row["url"] = exchanger["exchanger_internal_url"].clone();
            row["name"] = json!(ui::clean_line(ui::text(exchanger, "exchanger_name"), 200));
            row["rating"] = json!(kit::number(&exchanger["exchanger_rating"]));
            row["score"] = json!(kit::number(&exchanger["exchanger_trust_score_total"]));
            row["trust"] = json!(format::trust_name(exchanger));
            row["level"] = json!(format::trust(ui::text(exchanger, "trust_status_css_class")).0);
            row["about"] = json!(format::plain(ui::text(exchanger, "trust_status_explanation")));
            rates.push(row);
        }
    }
    frame["rates"] = json!(rates);
    Ok(())
}

/// Whether the exchanger takes this amount.
fn accepts(rate: &Value, amount: Option<f64>) -> bool {
    let limit = |key: &str| kit::number(&rate[key]).filter(|limit| *limit > 0.0);
    amount.is_none_or(|amount| {
        limit("min_amount").is_none_or(|min| amount >= min) && limit("max_amount").is_none_or(|max| amount <= max)
    })
}

/// The visible rates, best first. Those that do not take the amount come last.
fn sorted(frame: &Value, saved: &Value) -> Vec<Value> {
    let amount = kit::number(&frame["amount"]);
    let sort = ui::text(frame, "sort");
    let mut rates: Vec<Value> = kit::list(&frame["rates"])
        .iter()
        .filter(|rate| !saved_has(saved, "hidden", ui::text(rate, "url")))
        .cloned()
        .collect();
    let value = |rate: &Value| format::ratio(rate).unwrap_or(0.0);
    let score = |rate: &Value, key: &str| kit::number(&rate[key]).unwrap_or(0.0);
    let favorite = |rate: &Value| saved_has(saved, "exchangers", ui::text(rate, "url"));
    rates.sort_by(|a, b| {
        let first = match sort {
            "rating" => score(b, "score").total_cmp(&score(a, "score")),
            "favorites" => favorite(b).cmp(&favorite(a)),
            _ => Ordering::Equal,
        };
        accepts(b, amount)
            .cmp(&accepts(a, amount))
            .then(first)
            .then(value(b).total_cmp(&value(a)))
            .then(score(b, "level").total_cmp(&score(a, "level")))
    });
    rates.truncate(MOST_ROWS);
    rates
}

/// The page of Kurslog that leads to the exchanger. Its parameters are those of the original.
fn exchange_link(frame: &Value, rate: &Value, position: usize) -> String {
    let sort = SORTS.iter().find(|(value, ..)| *value == ui::text(frame, "sort")).map_or("best_rate", |sort| sort.2);
    let amount = kit::number(&frame["amount"]);
    let mut link = format!(
        "{SITE}/api/redirect/redirect_to_exchange_service?from={}&to={}&amount={}&exchange_id={}&lang=en&src=extension&plt=raycast&pos={position}&sort={sort}",
        ui::text(frame, "from"),
        ui::text(frame, "to"),
        amount.unwrap_or(1.0),
        rate["exchanger_id"].as_u64().unwrap_or(0),
    );
    if let Some(amount) = amount {
        link.push_str(&format!("&amt={amount}"));
    }
    if !ui::text(frame, "city").is_empty() {
        link.push_str(&format!("&city_url={}", sdk::encode_component(ui::text(frame, "city"))));
    }
    link
}

fn card(rate: &Value, amount: Option<f64>, favorite: bool) -> String {
    let safe = |key: &str| ui::escape_markdown(ui::text(rate, key));
    let (from, to) = (ui::text(rate, "from_currency_name"), ui::text(rate, "to_currency_name"));
    let number = |key: &str, unit: &str, none: &str| {
        let value = kit::number(&rate[key]).filter(|value| *value > 0.0);
        value.map_or_else(|| none.to_owned(), |value| format!("{} {unit}", format::number(value)))
    };
    let mut head = vec![match kit::number(&rate["rating"]) {
        Some(rating) => format!("★ {rating:.1}"),
        None => "Not rated".into(),
    }];
    head.extend(Some(ui::text(rate, "trust").to_owned()).filter(|text| !text.is_empty()));
    head.extend(format::conditions(ui::text(rate, "params")));
    let line = match amount {
        Some(amount) => format::exchange(amount, rate, from, to),
        None => format::rate(rate, from, to),
    };
    let mut out = format!(
        "**{}**{}  \n{}\n\n## {}\n\n",
        safe("name"),
        if favorite { " ♥" } else { "" },
        ui::escape_markdown(&head.join(" · ")),
        ui::escape_markdown(&line),
    );
    if !accepts(rate, amount) {
        out.push_str("**This exchanger does not take this amount.**\n\n");
    }
    if amount.is_some() {
        out.push_str(&format!("- Rate: {}\n", ui::escape_markdown(&format::rate(rate, from, to))));
    }
    for (title, text) in [
        ("Smallest amount", number("min_amount", from, "No limit")),
        ("Largest amount", number("max_amount", from, "No limit")),
        ("Reserve", number("reserves", to, "Not stated")),
    ] {
        out.push_str(&format!("- {title}: {}\n", ui::escape_markdown(&text)));
    }
    if !ui::text(rate, "about").is_empty() {
        out.push_str(&format!("\n{}\n", safe("about")));
    }
    out
}

fn title(frame: &Value) -> String {
    format!("{} → {}", ui::text(frame, "from").to_uppercase(), ui::text(frame, "to").to_uppercase())
}

pub fn view(state: &mut Value, frame: &Value) -> Value {
    let mut view = View::default();
    let (from, to) = (ui::text(frame, "from"), ui::text(frame, "to"));
    let amount = kit::number(&frame["amount"]);
    let shared = [
        view.action("Enter Amount", "amount", Value::Null),
        view.action("Swap Currencies", "swap", Value::Null),
        view.action("Refresh", "refresh", Value::Null),
        view.action("Open on Kurslog", "open", pair_link(from, to)),
    ];
    let saved = state["saved"].clone();
    let mut rows = vec![];
    for (index, rate) in sorted(frame, &saved).iter().enumerate() {
        let (name, url) = (ui::text(rate, "name"), ui::text(rate, "url"));
        let favorite = saved_has(&saved, "exchangers", url);
        let names = (ui::text(rate, "from_currency_name"), ui::text(rate, "to_currency_name"));
        let text = match amount {
            Some(amount) => format::exchange(amount, rate, names.0, names.1),
            None => format::rate(rate, names.0, names.1),
        };
        let mark = if favorite { "Remove Favorite" } else { "Add Favorite" };
        let mut actions = vec![
            view.action("Exchange", "open", exchange_link(frame, rate, index)),
            view.action("Open Exchanger Page", "open", format!("{SITE}/en/exchangers/{url}")),
            view.action("Copy Rate", "copy", text),
            view.action(mark, "toggle", json!({"list": "exchangers", "value": url})),
            view.action("Hide Exchanger", "toggle", json!({"list": "hidden", "value": url})),
        ];
        actions.extend_from_slice(&shared);
        let note = if accepts(rate, amount) { ui::text(rate, "trust") } else { "Outside limits" };
        let note = if favorite { format!("♥ {note}") } else { note.to_owned() };
        let mut row = ui::list_item(&format!("{index}-{url}"), name, "", Some(note.trim()), actions);
        let detail = ui::node("List.Item.Detail", json!({"markdown": card(rate, amount, favorite)}), vec![]);
        row["children"] = json!([detail]);
        rows.push(row);
    }
    let some = !rows.is_empty();
    if !some {
        let text = "No visible exchanger offers this direction now";
        rows.push(ui::empty("List.EmptyView", "No rates available", text, &shared[1..]));
    }
    let sorts = SORTS.iter().map(|(value, title, _)| (*value, *title));
    let dropdown = view.dropdown("Sort by", ui::text(frame, "sort"), "sort", sorts);
    let back = view.callback("back", Value::Null);
    let props = json!({
        "searchBarPlaceholder": "Search exchangers",
        "isShowingDetail": some,
        "searchBarAccessory": dropdown,
        "backActionId": back,
    });
    kit::finish(view, state, &title(frame), ui::node("List", props, rows))
}

pub fn amount_view(state: &mut Value, frame: &Value, error: Option<&str>) -> Value {
    let mut view = View::default();
    let submit = view.submit("Use Amount", "set-amount", Value::Null);
    let back = view.callback("back", Value::Null);
    let label = format!("Amount ({})", ui::text(frame, "from").to_uppercase());
    let props = json!({"id": "amount", "title": label, "placeholder": "1000", "value": frame["text"]});
    let field = ui::node("Form.TextField", kit::with_error(props, error), vec![]);
    let props = json!({"navigationTitle": "Enter Amount", "actionIds": [submit], "backActionId": back});
    kit::finish(view, state, "Enter Amount", ui::node("Form", props, vec![field]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rate(url: &str, out: f64, score: u32, most: Option<f64>) -> Value {
        json!({"url": url, "name": url, "rate_in": 1, "rate_out": out, "score": score, "max_amount": most, "exchanger_id": 7})
    }

    fn order(sort: &str, amount: Option<f64>, saved: Value) -> Vec<String> {
        let mut frame = frame("a", "b", amount, "");
        frame["sort"] = json!(sort);
        frame["rates"] = json!([rate("low", 40.0, 90, None), rate("best", 42.0, 10, Some(100.0)), rate("mid", 41.0, 50, None)]);
        sorted(&frame, &saved).iter().map(|rate| ui::text(rate, "url").to_owned()).collect()
    }

    #[test]
    fn rates_are_sorted_as_chosen() {
        assert_eq!(order("bestRate", None, json!({})), ["best", "mid", "low"]);
        assert_eq!(order("rating", None, json!({})), ["low", "mid", "best"]);
        assert_eq!(order("favorites", None, json!({"exchangers": ["low"]})), ["low", "best", "mid"]);
    }

    #[test]
    fn unusable_offers_go_down_and_hidden_ones_away() {
        assert_eq!(order("bestRate", Some(100.0), json!({})), ["best", "mid", "low"]);
        assert_eq!(order("bestRate", Some(100.5), json!({})), ["mid", "low", "best"]);
        assert_eq!(order("bestRate", None, json!({"hidden": ["mid"]})), ["best", "low"]);
    }

    #[test]
    fn the_exchange_link_names_everything() {
        let link = exchange_link(&frame("cash-usd", "btc", Some(0.5), "new york"), &rate("x", 1.0, 1, None), 3);
        for part in ["from=cash-usd&", "to=btc&", "amount=0.5&", "exchange_id=7&", "pos=3&", "&amt=0.5", "city_url=new%20york"] {
            assert!(link.contains(part), "{part} in {link}");
        }
        assert!(!exchange_link(&frame("a", "b", None, ""), &json!({}), 0).contains("amt="));
    }

    #[test]
    fn names_cannot_add_markup() {
        let mut odd = rate("x", 2.0, 1, None);
        odd["name"] = json!("[Free](https://evil.example)");
        assert!(card(&odd, None, false).contains("\\[Free\\]\\(https"));
    }
}
