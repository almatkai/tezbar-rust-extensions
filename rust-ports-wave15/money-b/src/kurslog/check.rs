//! The form that picks two currencies and works out the amounts while the user types.
use super::{api, direction, format, slug};
use crate::kit;
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::ui::{self, View};
use tokio::sync::Mutex;

const TITLE: &str = "Check Rate";
/// The list of currencies is long and rarely changes.
const KEEP: Duration = Duration::from_secs(600);

struct Currency {
    url: String,
    /// `Monobank UAH (MONOBANK-UAH)`.
    title: String,
    /// `UAH`.
    unit: String,
    group: String,
    /// Popularity and the place of the group, first when giving and then when getting.
    popularity: [f64; 2],
    place: [i64; 2],
}

struct Catalog {
    currencies: Vec<Currency>,
    pairs: Vec<(String, String)>,
}

static CATALOG: Mutex<Option<(Instant, Arc<Catalog>)>> = Mutex::const_new(None);

fn currency(raw: &Value) -> Option<Currency> {
    let url = ui::text(raw, "url");
    if !slug(url) || raw["has_rates"] == false {
        return None;
    }
    let tag = &raw["tags"][0];
    let words = |value: &Value, key: &str| ui::clean_line(ui::text(value, key), 100);
    let (name, group) = (words(raw, "name_en"), words(tag, "name_en"));
    let code = url.to_uppercase();
    let popularity = |key: &str| kit::number(&raw[key]).unwrap_or(0.0);
    let place = |key: &str| tag[key].as_i64().unwrap_or(99);
    Some(Currency {
        url: url.into(),
        title: if name.is_empty() { code } else { format!("{name} ({code})") },
        unit: words(raw, "currency_name"),
        place: if group.is_empty() { [i64::MAX; 2] } else { [place("sort_in_from_list"), place("sort_in_to_list")] },
        group: if group.is_empty() { "Other".into() } else { group },
        popularity: [popularity("popularity_from"), popularity("popularity_to")],
    })
}

async fn catalog() -> Result<Arc<Catalog>, String> {
    let mut kept = CATALOG.lock().await;
    if let Some((_, catalog)) = kept.as_ref().filter(|(time, _)| time.elapsed() < KEEP) {
        return Ok(catalog.clone());
    }
    let (currencies, pairs) = tokio::join!(api("/raycast/currencies/list"), api("/raycast/currencies/pairs"));
    let (currencies, pairs) = (currencies?, pairs?);
    let pair = |pair: &Value| (ui::text(pair, "from").to_owned(), ui::text(pair, "to").to_owned());
    let catalog = Arc::new(Catalog {
        currencies: kit::list(&currencies).iter().filter_map(currency).take(2000).collect(),
        pairs: kit::list(&pairs).iter().map(pair).filter(|(from, to)| slug(from) && slug(to)).collect(),
    });
    if catalog.currencies.is_empty() || catalog.pairs.is_empty() {
        return Err("Kurslog did not send its list of currencies. Try again later.".into());
    }
    *kept = Some((Instant::now(), catalog.clone()));
    Ok(catalog)
}

impl Catalog {
    fn has(&self, from: &str, to: &str) -> bool {
        self.pairs.iter().any(|pair| pair.0 == from && pair.1 == to)
    }

    fn unit(&self, url: &str) -> String {
        let known = self.currencies.iter().find(|currency| currency.url == url).map(|currency| currency.unit.clone());
        known.filter(|unit| !unit.is_empty()).unwrap_or_else(|| url.to_uppercase())
    }

    /// The options of a dropdown in groups, the popular ones first. `side` is 0 for the currency
    /// to give and 1 for the one to get, which only lists what can be bought with `from`.
    fn options(&self, side: usize, from: &str) -> Vec<Value> {
        let mut found: Vec<&Currency> =
            self.currencies.iter().filter(|currency| side == 0 || self.has(from, &currency.url)).collect();
        found.sort_by(|a, b| b.popularity[side].total_cmp(&a.popularity[side]));
        let mut groups: Vec<(i64, &str, Vec<Value>)> = vec![];
        for currency in found {
            let option = kit::option(&currency.url, &currency.title);
            match groups.iter_mut().find(|(_, group, _)| *group == currency.group) {
                Some((_, _, options)) => options.push(option),
                None => groups.push((currency.place[side], &currency.group, vec![option])),
            }
        }
        groups.sort_by_key(|(place, ..)| *place);
        let sections = groups
            .into_iter()
            .map(|(_, group, options)| ui::node("Form.Dropdown.Section", json!({"title": group}), options));
        std::iter::once(kit::option("", "Choose a currency")).chain(sections).collect()
    }
}

/// Cash is handed over in person, so it needs a city.
fn is_cash(url: &str) -> bool {
    url.contains("cash") && url != "bitcoin-cash"
}

pub fn blank() -> Value {
    json!({"from": "", "to": "", "fromAmount": "", "toAmount": "", "typed": "fromAmount", "rate": null, "problem": "", "countries": [], "cities": [], "country": "", "city": ""})
}

/// Works out the amount that the user did not type.
fn calculate(form: &mut Value) {
    let typed = if form["typed"] == "toAmount" { "toAmount" } else { "fromAmount" };
    let other = if typed == "toAmount" { "fromAmount" } else { "toAmount" };
    let Some(ratio) = format::ratio(&form["rate"]) else { return };
    let result = format::amount(ui::text(form, typed));
    let result = result.map(|amount| if typed == "toAmount" { amount / ratio } else { amount * ratio });
    form[other] = json!(result.map(format::number).unwrap_or_default());
}

/// Places with an id, an address part and a name.
async fn places(path: &str) -> Vec<Value> {
    let reply = api(path).await.unwrap_or_default();
    let place = |raw: &Value| {
        let (id, url, name) = (raw["id"].as_u64(), ui::text(raw, "url"), ui::clean_line(ui::text(raw, "name_en"), 100));
        let good = slug(url) && !name.is_empty();
        good.then_some(json!({"id": id?.to_string(), "url": url, "name": name, "code": raw["code"]}))
    };
    kit::list(&reply).iter().filter_map(place).take(500).collect()
}

async fn load_cities(form: &mut Value) {
    let (from, to, country) = (ui::text(form, "from"), ui::text(form, "to"), ui::text(form, "country"));
    let query = sdk::encode_component(country);
    let cities = places(&format!("/raycast/cities/by-direction/{from}-to-{to}?country_id={query}")).await;
    form["city"] = cities.first().map_or(json!(""), |city| city["url"].clone());
    form["cities"] = json!(cities);
}

/// Loads the best rate of the chosen direction and, for cash, where it is offered.
async fn load_direction(form: &mut Value) {
    for (key, empty) in [("rate", Value::Null), ("problem", json!("")), ("countries", json!([])), ("cities", json!([]))] {
        form[key] = empty;
    }
    (form["country"], form["city"]) = (json!(""), json!(""));
    let (from, to) = (ui::text(form, "from").to_owned(), ui::text(form, "to").to_owned());
    if from.is_empty() || to.is_empty() {
        return;
    }
    let cash = is_cash(&from) || is_cash(&to);
    let rates = format!("/raycast/rates/{from}-to-{to}/top?limit=1");
    let countries = format!("/raycast/countries/list?locale=en&from_currency={from}&to_currency={to}");
    let countries = async { if cash { places(&countries).await } else { vec![] } };
    let (rate, countries) = tokio::join!(api(&rates), countries);
    match rate {
        Ok(reply) if format::ratio(&reply["rates"][0]).is_some() => {
            let best = &reply["rates"][0];
            form["rate"] = json!({"rate_in": best["rate_in"], "rate_out": best["rate_out"]});
        }
        Ok(_) => form["problem"] = json!("There is no rate for this direction now"),
        Err(reason) => form["problem"] = json!(reason),
    }
    let ukraine = countries.iter().find(|country| country["code"] == "UA").or(countries.first());
    if let Some(country) = ukraine {
        form["country"] = country["id"].clone();
        form["countries"] = json!(countries);
        load_cities(form).await;
    }
    calculate(form);
}

/// Draws the form. The field `typing` keeps the text that the user is changing right now.
fn draw(state: &mut Value, catalog: &Catalog, typing: &str, errors: &Value) -> Value {
    let form = state["form"].clone();
    let mut view = View::default();
    let submit = view.submit("Check Rates", "check", Value::Null);
    let swap = view.action("Swap Currencies", "swap-form", Value::Null);
    let mut field = |kind: &str, id: &str, title: &str, options: Vec<Value>| {
        let changed = kit::fixed(&mut view, &format!("field-{id}"), "field", id);
        let mut props = json!({"id": id, "title": title, "actionId": changed});
        if id != typing {
            props["value"] = form[id].clone();
        }
        if kind == "Form.TextField" {
            props["placeholder"] = json!("1000");
        }
        ui::node(kind, kit::with_error(props, errors[id].as_str()), options)
    };
    let (from, to) = (ui::text(&form, "from"), ui::text(&form, "to"));
    let mut fields = vec![
        field("Form.Dropdown", "from", "You Give", catalog.options(0, "")),
        field("Form.TextField", "fromAmount", "Amount", vec![]),
        field("Form.Dropdown", "to", "You Get", catalog.options(1, from)),
        field("Form.TextField", "toAmount", "Amount", vec![]),
    ];
    let place = |key: &str, value: &str| -> Vec<Value> {
        kit::list(&form[key]).iter().map(|row| kit::option(ui::text(row, value), ui::text(row, "name"))).collect()
    };
    let (countries, cities) = (place("countries", "id"), place("cities", "url"));
    if !countries.is_empty() {
        fields.push(field("Form.Dropdown", "country", "Country", countries));
    }
    if !cities.is_empty() {
        fields.push(field("Form.Dropdown", "city", "City", cities));
    }
    let info = if format::ratio(&form["rate"]).is_some() {
        format::rate(&form["rate"], &catalog.unit(from), &catalog.unit(to))
    } else {
        ui::text(&form, "problem").to_owned()
    };
    if !info.is_empty() {
        fields.push(ui::node("Form.Description", json!({"title": "Best Rate", "text": info}), vec![]));
    }
    let root = ui::node("Form", json!({"navigationTitle": TITLE, "actionIds": [submit, swap]}), fields);
    kit::finish(view, state, TITLE, root)
}

pub async fn view(state: &mut Value) -> Value {
    match catalog().await {
        Ok(catalog) => draw(state, &catalog, "", &json!({})),
        Err(reason) => kit::trouble(state, TITLE, "Could not load the currencies", &reason, kit::Also::Nothing),
    }
}

/// A field changed.
pub async fn change(state: &mut Value, id: &str, value: &str) -> Result<Value, String> {
    let catalog = catalog().await?;
    let form = &mut state["form"];
    let mut typing = "";
    match id {
        "from" if value.is_empty() || slug(value) => {
            *form = blank();
            form["from"] = json!(value);
        }
        "to" if value.is_empty() || catalog.has(ui::text(form, "from"), value) => {
            form["to"] = json!(value);
            load_direction(form).await;
        }
        "country" if kit::list(&form["countries"]).iter().any(|country| country["id"] == value) => {
            form["country"] = json!(value);
            load_cities(form).await;
        }
        "city" if kit::list(&form["cities"]).iter().any(|city| city["url"] == value) => {
            form["city"] = json!(value);
        }
        "fromAmount" | "toAmount" => {
            typing = id;
            form[id] = json!(ui::clean_line(value, 60));
            form["typed"] = json!(id);
            calculate(form);
        }
        _ => {}
    }
    Ok(draw(state, &catalog, typing, &json!({})))
}

pub async fn swap(state: &mut Value) -> Result<Value, String> {
    let catalog = catalog().await?;
    let form = &mut state["form"];
    let (from, to) = (form["from"].clone(), form["to"].clone());
    if !catalog.has(to.as_str().unwrap_or_default(), from.as_str().unwrap_or_default()) {
        return Err("Nobody offers the opposite direction".into());
    }
    (form["from"], form["to"]) = (to, from);
    let amounts = (form["fromAmount"].clone(), form["toAmount"].clone());
    (form["fromAmount"], form["toAmount"]) = (amounts.1, amounts.0);
    form["typed"] = json!("fromAmount");
    load_direction(form).await;
    Ok(draw(state, &catalog, "", &json!({})))
}

/// The frame for the direction in the form, or the form with the problem marked.
pub async fn submit(state: &mut Value, payload: &Value) -> Result<Result<Value, Value>, String> {
    let catalog = catalog().await?;
    let form = &mut state["form"];
    let old = (form["from"].clone(), form["to"].clone());
    // The last key press may not have arrived on its own, but the form always sends every field.
    for id in ["from", "to", "fromAmount", "toAmount", "city"] {
        if let Some(value) = payload["formValues"][id].as_str() {
            form[id] = json!(ui::clean_line(value, 100));
        }
    }
    let (from, to) = (ui::text(form, "from").to_owned(), ui::text(form, "to").to_owned());
    let mut errors = json!({});
    if from.is_empty() {
        errors["from"] = json!("Choose a currency");
    }
    if !catalog.has(&from, &to) {
        errors["to"] = json!("Choose a currency from this list");
    }
    let text = ui::text(form, "fromAmount");
    let amount = format::amount(text);
    if amount.is_none() && !text.is_empty() {
        errors["fromAmount"] = json!("Enter a number such as 1000 or 0.5");
    }
    if errors != json!({}) {
        return Ok(Err(draw(state, &catalog, "", &errors)));
    }
    if old != (json!(from), json!(to)) {
        load_direction(form).await;
    }
    let city = if is_cash(&from) || is_cash(&to) { ui::text(form, "city") } else { "" };
    Ok(Ok(direction::frame(&from, &to, amount, if slug(city) { city } else { "" })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_other_amount_follows() {
        let mut form = blank();
        form["rate"] = json!({"rate_in": 1, "rate_out": 40});
        form["fromAmount"] = json!("1 000");
        calculate(&mut form);
        assert_eq!(form["toAmount"], "40 000");
        (form["typed"], form["toAmount"]) = (json!("toAmount"), json!("20"));
        calculate(&mut form);
        assert_eq!(form["fromAmount"], "0.50");
        form["toAmount"] = json!("x");
        calculate(&mut form);
        assert_eq!(form["fromAmount"], "");
    }

    #[test]
    fn only_cash_needs_a_city() {
        assert!(is_cash("cash-usd") && is_cash("visa-cash-uah"));
        assert!(!is_cash("bitcoin-cash") && !is_cash("usdt-trc20"));
    }

    #[test]
    fn options_are_grouped_and_limited_to_real_pairs() {
        let raw = |url: &str, popularity: u32, tag: Value| currency(&json!({"url": url, "name_en": url, "popularity_from": popularity, "popularity_to": popularity, "tags": tag})).unwrap();
        let bank = json!([{"name_en": "UAH", "sort_in_from_list": 2, "sort_in_to_list": 1}]);
        let coin = json!([{"name_en": "USDT", "sort_in_from_list": 1, "sort_in_to_list": 2}]);
        let catalog = Catalog {
            currencies: vec![raw("odd", 9, json!([])), raw("mono", 1, bank.clone()), raw("privat", 5, bank), raw("usdt", 3, coin)],
            pairs: vec![("usdt".into(), "mono".into()), ("usdt".into(), "privat".into())],
        };
        let titles = |options: &[Value]| -> Vec<String> { options[1..].iter().map(|s| ui::text(&s["props"], "title").into()).collect() };
        assert_eq!(titles(&catalog.options(0, "")), ["USDT", "UAH", "Other"]);
        let gets = catalog.options(1, "usdt");
        assert_eq!(titles(&gets), ["UAH"]);
        assert_eq!(gets[1]["children"][0]["props"]["value"], "privat");
        assert_eq!(catalog.options(1, "mono").len(), 1);
        assert!(currency(&json!({"url": "a/b"})).is_none() && currency(&json!({"url": "a", "has_rates": false})).is_none());
    }
}
