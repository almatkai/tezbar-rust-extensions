//! Coinpaprika: prices and statistics of the 1,500 largest coins. One request brings them all.
use crate::kit::{self, num, text, Act, After, App, Fault, Meta, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.coinpaprika.com/v1/tickers?limit=1500&quotes=USD,BTC";
const STORE: &str = "favorites";
/// What is kept of each quote, in this order.
const FIGURES: [&str; 8] =
    ["price", "market_cap", "percent_change_24h", "percent_change_7d", "percent_change_30d", "percent_change_1y", "percent_from_price_ath", "ath_price"];

struct Paprika;

fn shape(body: &Value) -> Result<Vec<Value>, String> {
    let quote = |coin: &Value, unit: &str| -> Value { FIGURES.iter().map(|name| json!(num(&coin["quotes"][unit][*name]))).collect() };
    let mut coins: Vec<Value> = kit::array(body)
        .iter()
        .filter(|c| !text(c, "id").is_empty() && !text(c, "name").is_empty() && c["quotes"]["USD"].is_object())
        .map(|c| {
            json!({"id": kit::show(&c["id"]), "name": kit::show(&c["name"]), "symbol": kit::show(&c["symbol"]).to_uppercase(), "rank": c["rank"].as_u64(),
                "usd": quote(c, "USD"), "btc": quote(c, "BTC"), "top": kit::show(&c["quotes"]["USD"]["ath_date"]), "topb": kit::show(&c["quotes"]["BTC"]["ath_date"])})
        })
        .collect();
    if coins.is_empty() {
        return Err("Coinpaprika sent no coins. Try again later.".into());
    }
    coins.sort_by_key(|c| c["rank"].as_u64().unwrap_or(u64::MAX));
    coins.truncate(1500);
    Ok(coins)
}

fn dollars(value: Option<f64>) -> String {
    value.map_or_else(|| "-".into(), |v| kit::with_currency(&kit::fine(v), "USD"))
}

fn bitcoins(value: Option<f64>) -> String {
    value.map_or_else(|| "-".into(), |v| format!("{} BTC", kit::fine(v)))
}

fn change(value: Option<f64>) -> String {
    value.map_or_else(|| "-".into(), |v| kit::percent(v, 2))
}

fn facts(coin: &Value) -> Vec<Meta> {
    let usd = |figure: usize| num(&coin["usd"][figure]);
    let btc = |figure: usize| num(&coin["btc"][figure]);
    let both = |figure: usize| format!("{} | {}", change(usd(figure)), change(btc(figure)));
    let cap = usd(1).filter(|v| *v > 0.0).map_or_else(|| "-".into(), |v| format!("${} | {} BTC", kit::short(v), kit::short(btc(1).unwrap_or(0.0))));
    vec![
        Meta::Label("Price", dollars(usd(0))),
        Meta::Label("Price in Bitcoin", bitcoins(btc(0))),
        Meta::Label("Market Cap", cap),
        Meta::Rule,
        Meta::Label("Change in USD | BTC", " ".into()),
        Meta::Label("1 Day", both(2)),
        Meta::Label("7 Days", both(3)),
        Meta::Label("30 Days", both(4)),
        Meta::Label("1 Year", both(5)),
        Meta::Rule,
        Meta::Label("All-Time High", format!("{}, {}", dollars(usd(7)), kit::day(text(coin, "top")))),
        Meta::Label("All-Time High in Bitcoin", format!("{}, {}", bitcoins(btc(7)), kit::day(text(coin, "topb")))),
        Meta::Label("Since Then", both(6)),
    ]
}

impl Paprika {
    async fn settings(ctx: &ExtensionContext, screen: &mut Value) {
        let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        screen["favorites"] = json!(kit::array(&store["ids"]));
        screen["show"] = json!(store["show"] == true);
    }
}

impl App for Paprika {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, _prefs: &Value) -> Result<(), Fault> {
        let body = web::Request::get(API).limit(12 * 1024 * 1024).timeout(20).json().await?;
        screen["coins"] = json!(shape(&body)?);
        Self::settings(ctx, screen).await;
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        let query = text(screen, "query");
        let favorites = kit::array(&screen["favorites"]);
        let show = screen["show"] == true;
        let refresh = kit::refresh(view);
        let toggle = view.action(if show { "Hide Favorites in Coin List" } else { "Show Favorites in Coin List" }, "show", Value::Null);
        let coins: Vec<&Value> = kit::array(&screen["coins"]).iter().filter(|c| kit::matches(query, &[text(c, "name"), text(c, "symbol")])).collect();
        let row = |coin: &Value, favorite: bool, group: &str, view: &mut View| {
            let (id, name) = (text(coin, "id"), text(coin, "name"));
            let price = dollars(num(&coin["usd"][0]));
            let actions = vec![
                view.action(if favorite { "Remove From Favorites" } else { "Add To Favorites" }, "favorite", json!([id, name])),
                view.action("Open in Browser", "open", format!("https://coinpaprika.com/coin/{id}/")),
                kit::copy(view, "Copy Price", &price, "Price copied"),
                toggle.clone(),
                refresh.clone(),
            ];
            let rank = coin["rank"].as_u64().map_or_else(String::new, |r| format!("#{r}"));
            let icon = json!(if favorite { "\u{2b50}" } else { "\u{1fa99}" });
            let mut item = Row { id: &format!("{group}-{id}"), title: name, subtitle: text(coin, "symbol"), icon, notes: vec![rank], actions, ..Row::default() }.build();
            kit::aside(&mut item, "", &facts(coin));
            item
        };
        let is_favorite = |coin: &Value| favorites.contains(&coin["id"]);
        let starred: Vec<Value> = favorites
            .iter()
            .filter_map(|id| coins.iter().find(|c| c["id"] == *id))
            .take(kit::ROWS)
            .map(|c| row(c, true, "favorite", view))
            .collect();
        let rest: Vec<&&Value> = coins.iter().filter(|c| show || !is_favorite(c)).collect();
        let limit = kit::limit(screen);
        let listed: Vec<Value> = rest.iter().take(limit).map(|c| row(c, is_favorite(c), "coin", view)).collect();
        let mut children = vec![];
        if !starred.is_empty() {
            children.push(ui::section("Favorites", starred));
        }
        if !listed.is_empty() {
            children.push(ui::section("Coin List", listed));
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Coins", &format!("None of the 1,500 largest coins matches \"{query}\""), &[refresh]));
        }
        let mut props = kit::own_search("Search by coin name or symbol", rest.len() > limit);
        props["isShowingDetail"] = json!(true);
        ("Cryptocurrencies".into(), kit::list(children, props))
    }

    async fn act(&self, ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        let (id, name) = (act.data[0].clone(), kit::show(&act.data[1]));
        let favorite = act.verb == "favorite";
        let store = sdk::update_store(ctx, STORE, move |store| {
            if favorite {
                let mut ids = kit::array(&store["ids"]).to_vec();
                let before = ids.len();
                ids.retain(|known| *known != id);
                if ids.len() == before {
                    ids.push(id);
                }
                store["ids"] = json!(ids);
            } else {
                store["show"] = json!(store["show"] != true);
            }
            Ok(())
        })
        .await?;
        Self::settings(ctx, screen).await;
        Ok(if favorite {
            let added = kit::array(&store["ids"]).contains(&act.data[0]);
            After::Said(format!("{name} {} favorites", if added { "added to" } else { "removed from" }))
        } else {
            After::Redraw
        })
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Paprika, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coins_are_ordered_and_nonsense_is_dropped() {
        let quote = json!({"USD": {"price": 2.5, "ath_date": "2024-12-17T14:59:00Z", "ath_price": 5}, "BTC": {"price": "0.00001"}});
        let body = json!([{"id": "b", "name": "Б", "symbol": "b", "rank": 2, "quotes": quote}, {"id": "a", "name": "A", "symbol": "a", "rank": 1, "quotes": quote}, {"id": "c", "name": "C"}, 3]);
        let coins = shape(&body).unwrap();
        assert_eq!(coins.iter().map(|c| text(c, "symbol")).collect::<Vec<_>>(), ["A", "B"]);
        assert_eq!((num(&coins[0]["usd"][0]), num(&coins[0]["btc"][0]), num(&coins[0]["usd"][1])), (Some(2.5), Some(0.00001), None));
        assert!(shape(&json!({"error": "x"})).is_err() && shape(&json!([])).is_err());
    }

    #[test]
    fn missing_figures_are_shown_as_missing() {
        assert_eq!((dollars(None), bitcoins(None), change(None)), ("-".into(), "-".into(), "-".into()));
        assert_eq!((dollars(Some(0.0000123)), bitcoins(Some(1.0)), change(Some(-1.234))), ("$0.0000123".into(), "1.00 BTC".into(), "-1.23%".into()));
    }
}
