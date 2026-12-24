//! DolarCripto AR: one chosen price in the menu bar, the others in its menu. The interface is in
//! Spanish, like the original.
use crate::{
    kit::{self, num, text},
    tray::{self, Menu, Source},
};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web;

const STORE: &str = "prices";
const DOLLAR: &str = "https://criptoya.com/api/dolar";
const TETHER: &str = "https://criptoya.com/api/binancep2p/usdt/ars/0.1";
const COINS: &str = "https://api.coingecko.com/api/v3/simple/price?ids=bitcoin,ethereum&vs_currencies=usd";

const DOLLARS: [&str; 4] = ["Oficial", "Blue", "MEP", "CCL"];
const CRYPTO: [&str; 3] = ["BTC", "ETH", "USDT"];

pub struct Prices;

/// The prices in the three answers. A missing one is left out, so the last known stays.
fn read(dollar: &Value, coins: &Value, tether: &Value) -> Vec<(&'static str, f64)> {
    let official = num(&dollar["ahorro"]["ask"]).or_else(|| num(&dollar["oficial"]["ask"]));
    let bond = |kind: &str| num(&dollar[kind]["al30"]["24hs"]["price"]);
    let all = [
        ("Oficial", official),
        ("Blue", num(&dollar["blue"]["ask"])),
        ("MEP", bond("mep")),
        ("CCL", bond("ccl")),
        ("BTC", num(&coins["bitcoin"]["usd"])),
        ("ETH", num(&coins["ethereum"]["usd"])),
        ("USDT", num(&tether["ask"])),
    ];
    all.into_iter().filter_map(|(name, price)| Some((name, price.filter(|p| *p > 0.0)?))).collect()
}

/// Pesos as `$1.705`, dollars as `US$47.000`.
fn price(name: &str, value: f64) -> String {
    let sign = if matches!(name, "BTC" | "ETH") { "US$" } else { "$" };
    format!("{sign}{}", kit::grouped(value.floor(), 0).replace(',', "."))
}

fn menu(store: &Value) -> Menu {
    let prices = &store["prices"];
    let selected = DOLLARS.iter().chain(&CRYPTO).find(|name| store["selected"] == **name).unwrap_or(&"Blue");
    let shown = |name: &str| num(&prices[name]).map_or_else(|| "sin datos".into(), |value| price(name, value));
    let mut menu = Menu { title: shown(selected), tooltip: format!("{selected}: {}", shown(selected)), ..Menu::default() };
    for (title, names) in [("Dólar", &DOLLARS[..]), ("Criptos", &CRYPTO[..])] {
        menu.label(title);
        for name in names {
            menu.choice(&format!("{name}: {}", shown(name)), name == selected, json!({"select": name}));
        }
    }
    menu.separator();
    if let Some(time) = store["at"].as_i64().and_then(|at| DateTime::from_timestamp(at, 0)) {
        menu.label(&format!("Actualizado {}", time.with_timezone(&Local).format("%d/%m %H:%M")));
    }
    let old: Vec<&str> = kit::array(&store["old"]).iter().filter_map(Value::as_str).collect();
    if !old.is_empty() {
        menu.label(&format!("No se pudo actualizar: {}", old.join(", ")));
    }
    menu
}

impl Source for Prices {
    const KEY: &'static str = "index";
    const EVERY: Duration = if cfg!(feature = "fixture-network") { Duration::from_millis(400) } else { Duration::from_secs(180) };
    const REFRESH: &'static str = "Actualizar ahora";
    const REMOVE: &'static str = "Quitar de la barra";

    async fn build(ctx: &ExtensionContext, fresh: bool) -> Menu {
        let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        let age = Utc::now().timestamp() - store["at"].as_i64().unwrap_or(0);
        if !fresh && kit::array(&store["old"]).is_empty() && (0..180).contains(&age) {
            return menu(&store);
        }
        let get = |url: &str| web::Request::get(url).json();
        let (dollar, coins, tether) = tokio::join!(get(DOLLAR), get(COINS), get(TETHER));
        let found = read(&dollar.unwrap_or_default(), &coins.unwrap_or_default(), &tether.unwrap_or_default());
        let saved = sdk::update_store(ctx, STORE, {
            let found = found.clone();
            move |store| {
                merge(store, &found);
                Ok(())
            }
        })
        .await;
        match saved {
            Ok(store) => menu(&store),
            Err(_) => {
                // A damaged or unwritable file must not hide prices that did arrive.
                let mut store = json!({"selected": store["selected"]});
                merge(&mut store, &found);
                menu(&store)
            }
        }
    }

    async fn clicked(ctx: &ExtensionContext, data: &Value) -> Result<(), String> {
        let name = text(data, "select").to_owned();
        sdk::update_store(ctx, STORE, move |store| {
            store["selected"] = json!(name);
            Ok(())
        })
        .await
        .map(|_| ())
    }
}

fn merge(store: &mut Value, found: &[(&str, f64)]) {
    for (name, value) in found {
        store["prices"][*name] = json!(value);
    }
    let old: Vec<&str> = DOLLARS.into_iter().chain(CRYPTO).filter(|name| !found.iter().any(|(f, _)| f == name)).collect();
    store["old"] = json!(old);
    if !found.is_empty() {
        store["at"] = json!(Utc::now().timestamp());
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    tray::enable::<Prices>(ctx).await?;
    let place = if cfg!(windows) { "el área de notificación" } else { "la barra de menú" };
    let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    Ok(sdk::no_view(&if store["prices"].as_object().is_some_and(|p| !p.is_empty()) {
        format!("DolarCripto está en {place}")
    } else {
        format!("DolarCripto está en {place}, pero no pudo obtener los precios. Lo intentará de nuevo.")
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_are_found_and_nonsense_is_not() {
        let dollar = json!({"oficial": {"ask": 1655}, "blue": {"ask": "1705.9"}, "mep": {"al30": {"24hs": {"price": 0}}}, "ccl": {}});
        assert_eq!(read(&dollar, &json!([]), &json!({"ask": 1754})), [("Oficial", 1655.0), ("Blue", 1705.9), ("USDT", 1754.0)]);
        assert_eq!(read(&Value::Null, &Value::Null, &Value::Null), []);
    }

    #[test]
    fn prices_use_argentine_notation() {
        assert_eq!(price("Blue", 1705.9), "$1.705");
        assert_eq!(price("BTC", 1_047_000.0), "US$1.047.000");
    }

    #[test]
    fn a_failed_source_keeps_its_last_price() {
        let mut store = json!({"prices": {"Blue": 1700.0, "BTC": 47000.0}, "at": 5});
        merge(&mut store, &[("BTC", 48000.0)]);
        assert_eq!(store["prices"], json!({"Blue": 1700.0, "BTC": 48000.0}));
        assert_eq!(store["old"], json!(["Oficial", "Blue", "MEP", "CCL", "ETH", "USDT"]));
        merge(&mut store, &[]);
        assert!(store["at"].as_i64() > Some(5));
        assert_eq!(menu(&store).title, "$1.700");
        assert_eq!(menu(&json!({"selected": "нет"})).title, "sin datos");
    }
}
