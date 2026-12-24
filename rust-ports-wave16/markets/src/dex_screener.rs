//! DEX Screener: find a token pair by name, symbol or address.
use crate::kit::{self, num, text, Act, After, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.dexscreener.com/latest/dex/search";

struct Dex;

fn shape(body: &Value) -> Result<Vec<Value>, String> {
    // `null` means that nothing was found.
    let pairs = match &body["pairs"] {
        Value::Array(pairs) => pairs.as_slice(),
        Value::Null if body.is_object() => &[],
        _ => return Err("DEX Screener sent an unexpected answer. Try again later.".into()),
    };
    Ok(pairs
        .iter()
        .filter(|p| !text(&p["baseToken"], "symbol").is_empty())
        .take(kit::ROWS)
        .map(|p| {
            json!({
                "name": kit::show(&p["baseToken"]["name"]), "base": kit::show(&p["baseToken"]["symbol"]), "quote": kit::show(&p["quoteToken"]["symbol"]),
                "token": kit::show(&p["baseToken"]["address"]), "chain": kit::show(&p["chainId"]), "dex": kit::show(&p["dexId"]),
                "url": kit::show(&p["url"]), "price": num(&p["priceUsd"]), "change": num(&p["priceChange"]["h24"]),
                "liquidity": num(&p["liquidity"]["usd"]), "volume": num(&p["volume"]["h24"]), "image": kit::show(&p["info"]["imageUrl"]),
            })
        })
        .collect())
}

impl App for Dex {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"server": true})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value, _prefs: &Value) -> Result<(), Fault> {
        let query = text(screen, "query").to_owned();
        screen["pairs"] = json!([]);
        if !query.is_empty() {
            let body = web::Request::get(format!("{API}?{}", kit::query(&[("q", &query)]))).json().await?;
            screen["pairs"] = json!(shape(&body)?);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        let mut rows = vec![];
        for (index, pair) in kit::array(&screen["pairs"]).iter().enumerate() {
            let price = num(&pair["price"]);
            let mut actions = vec![view.action("Open in Browser", "open", text(pair, "url")), kit::copy(view, "Copy Token Address", text(pair, "token"), "Address copied")];
            if let Some(price) = price {
                actions.push(kit::copy(view, "Copy Price", &kit::fine(price), "Price copied"));
            }
            actions.push(kit::refresh(view));
            let short = |name: &str, label: &str| num(&pair[name]).map_or_else(String::new, |v| format!("{label} ${}", kit::short(v)));
            let notes = vec![
                short("liquidity", "Liquidity"),
                short("volume", "24h"),
                num(&pair["change"]).map_or_else(String::new, |c| kit::percent(c, 2)),
                price.map_or_else(|| "No price".into(), |p| kit::with_currency(&kit::fine(p), "USD")),
            ];
            let title = format!("{} | ${}/${}", text(pair, "name"), text(pair, "base"), text(pair, "quote"));
            let subtitle = format!("{} on {}", text(pair, "dex"), text(pair, "chain"));
            let icon = kit::picture(text(pair, "image"), "\u{1fa99}");
            rows.push(Row { id: &format!("pair-{index}"), title: &title, subtitle: &subtitle, icon, notes, actions, ..Row::default() }.build());
        }
        let query = text(screen, "query");
        let child = if !rows.is_empty() {
            ui::section("Pairs", rows)
        } else if query.is_empty() {
            ui::empty("List.EmptyView", "Search for a Token", "Type a token name, a pair or a contract address", &[])
        } else {
            let refresh = kit::refresh(view);
            ui::empty("List.EmptyView", "No Pairs", &format!("No pair matches \"{query}\""), &[refresh])
        };
        ("DEX Screener".into(), kit::list(vec![child], kit::own_search("Token, pair or address", false)))
    }

    async fn act(&self, _ctx: &ExtensionContext, _act: Act<'_>, _screen: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Dex, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_pairs_is_an_answer_and_nonsense_is_not() {
        assert_eq!(shape(&json!({"schemaVersion": "1.0.0", "pairs": null})).unwrap(), Vec::<Value>::new());
        assert!(shape(&json!([])).is_err() && shape(&json!({"pairs": "x"})).is_err() && shape(&Value::Null).is_err());
    }

    #[test]
    fn a_pair_without_a_price_stays() {
        let pairs = shape(&json!({"pairs": [{"baseToken": {"name": "Пепе", "symbol": "PEPE"}, "quoteToken": {"symbol": "SOL"}, "priceUsd": "0.000003912"}, {"baseToken": {"symbol": "X"}}, {"url": "x"}, 4]})).unwrap();
        assert_eq!(pairs.len(), 2);
        assert_eq!((num(&pairs[0]["price"]), num(&pairs[1]["price"])), (Some(0.000003912), None));
    }
}
