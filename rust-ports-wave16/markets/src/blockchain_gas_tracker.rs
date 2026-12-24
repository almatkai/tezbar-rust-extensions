//! Blockchain Gas Tracker: what a transaction costs now on Ethereum, Polygon and BNB Chain.
//!
//! The three explorers share one API today, `api.etherscan.io/v2`. It answers without a key for
//! two of the chains, refuses keys made on the old PolygonScan and BscScan sites, and never gives
//! a price without a key. Public nodes and CoinGecko fill those gaps, and the view says so.
use crate::kit::{self, num, pref, text, Act, After, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const EXPLORER: &str = "https://api.etherscan.io/v2/api";
const COINS: &str = "https://api.coingecko.com/api/v3/simple/price";
const KEY_PAGE: &str = "https://etherscan.io/apidashboard";
/// What a plain transfer uses.
const TRANSFER: u64 = 21_000;
const BLOCKS: u64 = 10;

struct Network {
    id: &'static str,
    title: &'static str,
    coin: &'static str,
    chain: &'static str,
    key: &'static str,
    site: &'static str,
    node: &'static str,
    gecko: &'static str,
}

const NETWORKS: [Network; 3] = [
    Network {
        id: "eth", title: "Ethereum", coin: "ETH", chain: "1", key: "ethscanKey",
        site: "https://etherscan.io/gastracker", node: "https://ethereum-rpc.publicnode.com", gecko: "ethereum",
    },
    Network {
        id: "matic", title: "Polygon", coin: "POL", chain: "137", key: "polygonscanKey",
        site: "https://polygonscan.com/gastracker", node: "https://polygon-bor-rpc.publicnode.com", gecko: "polygon-ecosystem-token",
    },
    Network {
        id: "bnb", title: "BNB Smart Chain", coin: "BNB", chain: "56", key: "bscscanKey",
        site: "https://bscscan.com/gastracker", node: "https://bsc-rpc.publicnode.com", gecko: "binancecoin",
    },
];

fn network(id: &str) -> &'static Network {
    NETWORKS.iter().find(|n| n.id == id).unwrap_or(&NETWORKS[0])
}

struct Tracker;

/// Fees in gwei for a slow, a usual and a fast transaction, and the block they are from.
#[derive(Debug, PartialEq)]
struct Gas {
    fees: [f64; 3],
    block: String,
}

/// The `result` of an answer, or the reason there is none. The explorer says "0" for a refusal.
fn result(body: Value, key: &str) -> Result<Value, String> {
    if body["status"] == "1" && body["result"].is_object() {
        return Ok(body["result"].clone());
    }
    let reason = kit::first([kit::show(&body["result"]), kit::show(&body["message"])]);
    let reason = if key.is_empty() { reason } else { reason.replace(key, "***") };
    Err(if reason.is_empty() { "Etherscan sent an unexpected answer".into() } else { ui::clean_line(&reason, 200) })
}

fn oracle(found: &Value) -> Result<Gas, String> {
    let fee = |name: &str| num(&found[name]).filter(|f| *f >= 0.0).ok_or("Etherscan sent no gas prices");
    Ok(Gas { fees: [fee("SafeGasPrice")?, fee("ProposeGasPrice")?, fee("FastGasPrice")?], block: kit::show(&found["LastBlock"]) })
}

async fn explorer(network: &Network, key: &str, module: &str, action: &str) -> Result<Value, String> {
    let mut pairs = vec![("chainid", network.chain), ("module", module), ("action", action)];
    if !key.is_empty() {
        pairs.push(("apikey", key));
    }
    result(web::Request::get(format!("{EXPLORER}?{}", kit::query(&pairs))).json().await?, key)
}

fn hex(value: &Value) -> Option<u128> {
    u128::from_str_radix(value.as_str()?.strip_prefix("0x")?, 16).ok()
}

/// The next base fee plus what recent blocks paid on top: the 10th, 50th and 90th percentile,
/// and of those the median block.
fn from_history(answer: &Value) -> Option<Gas> {
    let base = hex(kit::array(&answer["baseFeePerGas"]).last()?)?;
    let blocks = kit::array(&answer["reward"]);
    let tip = |level: usize| {
        let mut tips: Vec<u128> = blocks.iter().filter_map(|b| hex(&b[level])).collect();
        tips.sort_unstable();
        tips.get(tips.len() / 2).copied()
    };
    let gwei = |level: usize| Some(base.checked_add(tip(level)?)? as f64 / 1e9);
    let block = hex(&answer["oldestBlock"])? + blocks.len().saturating_sub(1) as u128;
    Some(Gas { fees: [gwei(0)?, gwei(1)?, gwei(2)?], block: block.to_string() })
}

async fn node(network: &Network) -> Result<Gas, String> {
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "eth_feeHistory", "params": [format!("{BLOCKS:#x}"), "latest", [10, 50, 90]]});
    let body = web::Request::post(network.node, call).json().await?;
    from_history(&body["result"]).ok_or_else(|| format!("The {} node sent no gas prices", network.title))
}

/// Fees, and why they do not come from the explorer.
async fn gas(network: &Network, key: &str) -> Result<(Gas, Option<String>), String> {
    let refused = if network.id == "bnb" && key.is_empty() {
        "Etherscan serves BNB Smart Chain only to paid keys".to_owned()
    } else {
        match explorer(network, key, "gastracker", "gasoracle").await.and_then(|found| oracle(&found)) {
            Ok(gas) => return Ok((gas, None)),
            Err(reason) => reason,
        }
    };
    match node(network).await {
        Ok(gas) => Ok((gas, Some(refused))),
        Err(reason) => Err(format!("No gas prices. Etherscan: {refused}. Public node: {reason}")),
    }
}

/// Dollars for one coin. The explorer names the field after the coin: `ethusd`, `maticusd`.
fn price_in(found: &Value) -> Option<f64> {
    let fields = found.as_object()?;
    fields.iter().find(|(name, _)| name.ends_with("usd")).and_then(|(_, value)| num(value)).filter(|p| *p > 0.0)
}

async fn price(network: &Network, key: &str) -> Option<f64> {
    if !key.is_empty() {
        if let Some(price) = explorer(network, key, "stats", "ethprice").await.ok().as_ref().and_then(price_in) {
            return Some(price);
        }
    }
    let url = format!("{COINS}?{}", kit::query(&[("ids", network.gecko), ("vs_currencies", "usd")]));
    let body = web::Request::get(url).json().await.ok()?;
    num(&body[network.gecko]["usd"]).filter(|p| *p > 0.0)
}

/// The search field holds the gas limit. `None` when it is not a number the chain would accept.
fn gas_limit(typed: &str) -> Option<u64> {
    let digits: String = typed.chars().filter(|c| !c.is_whitespace() && !matches!(c, ',' | '_')).collect();
    if digits.is_empty() {
        return Some(TRANSFER);
    }
    digits.parse().ok().filter(|n| (1..=1_000_000_000).contains(n))
}

fn cost(gwei: f64, limit: u64, price: Option<f64>, coin: &str) -> Vec<String> {
    let coins = gwei * limit as f64 / 1e9;
    let native = format!("{} {coin}", kit::fine(coins));
    match price {
        Some(price) => vec![native, kit::with_currency(&kit::fine(coins * price), "USD")],
        None => vec![native],
    }
}

impl App for Tracker {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value, prefs: &Value) -> Result<(), Fault> {
        if text(screen, "network").is_empty() {
            screen["network"] = kit::choices(ctx).await["network"].clone();
        }
        let network = network(text(screen, "network"));
        screen["network"] = json!(network.id);
        // Keys belong to an Etherscan account now, so its key serves every chain.
        let key = kit::first([pref(prefs, network.key).into(), pref(prefs, "ethscanKey").into()]);
        let (gas, price) = tokio::join!(gas(network, &key), price(network, &key));
        let (gas, note) = gas?;
        screen["fees"] = json!(gas.fees);
        screen["block"] = json!(gas.block);
        screen["note"] = json!(note);
        screen["price"] = json!(price);
        Ok(())
    }

    fn draw(&self, screen: &Value, _prefs: &Value, view: &mut View) -> (String, Value) {
        let network = network(text(screen, "network"));
        let price = num(&screen["price"]);
        let typed = text(screen, "query");
        let limit = gas_limit(typed);
        let refresh = kit::refresh(view);
        let site = view.action("Open Gas Tracker", "open", network.site);
        let settings = view.action("Open Settings", "settings", Value::Null);
        let common = || vec![refresh.clone(), site.clone(), settings.clone()];
        let mut rows = vec![];
        for (index, (title, icon)) in [("Slow", "\u{1f7e2}"), ("Average", "\u{1f7e1}"), ("Fast", "\u{1f534}")].into_iter().enumerate() {
            let gwei = num(&screen["fees"][index]).unwrap_or(0.0);
            let notes = limit.map_or_else(Vec::new, |limit| cost(gwei, limit, price, network.coin));
            let mut actions = common();
            actions.insert(1, kit::copy(view, "Copy Gas Price", &gwei.to_string(), "Gas price copied"));
            let subtitle = format!("{} gwei", kit::fine(gwei));
            rows.push(Row { id: title, title, subtitle: &subtitle, icon: json!(icon), notes, actions, ..Row::default() }.build());
        }
        let limits = match limit {
            Some(limit) => format!("Cost of {} gas", kit::grouped(limit as f64, 0)),
            None => format!("\"{typed}\" is not a gas limit. Type a number such as 21000."),
        };
        let shown = price.map_or_else(|| "not available now".into(), |p| kit::with_currency(&kit::fine(p), "USD"));
        let mut facts = vec![
            Row { id: "price", title: &format!("{} Price", network.coin), icon: json!("\u{1fa99}"), notes: vec![shown], actions: common(), ..Row::default() }.build(),
            Row { id: "block", title: "Last Block", icon: json!("\u{1f9f1}"), notes: vec![text(screen, "block").into()], actions: common(), ..Row::default() }.build(),
        ];
        if let Some(note) = screen["note"].as_str() {
            let key = view.action("Get an API Key", "open", KEY_PAGE);
            let actions = vec![settings.clone(), key, refresh.clone()];
            let subtitle = format!("Etherscan: {note}");
            facts.push(Row { id: "note", title: "Fees estimated from a public node", subtitle: &subtitle, icon: json!("\u{2139}\u{fe0f}"), actions, ..Row::default() }.build());
        }
        facts.push(Row { id: "site", title: "Go to Gas Tracker", icon: json!("\u{1f310}"), actions: vec![site.clone(), refresh.clone()], ..Row::default() }.build());
        let mut props = kit::own_search("Gas limit (21000 for a plain transfer)", false);
        props["searchBarAccessory"] = view.dropdown("Network", network.id, "network", NETWORKS.iter().map(|n| (n.id, n.title)));
        let root = kit::list(vec![ui::section(&limits, rows), ui::section(network.title, facts)], props);
        ("Current Gas".into(), root)
    }

    async fn act(&self, ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> Result<After, Fault> {
        let chosen = network(text(act.values, "value")).id;
        screen["network"] = json!(chosen);
        let _ = kit::remember(ctx, "network", json!(chosen)).await;
        Ok(After::Reload)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Tracker, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_told_without_the_key() {
        let body = json!({"status": "0", "message": "NOTOK", "result": "Invalid API Key abc123"});
        assert_eq!(result(body, "abc123").unwrap_err(), "Invalid API Key ***");
        assert!(result(json!([]), "").is_err());
        assert!(oracle(&json!({"SafeGasPrice": "1", "ProposeGasPrice": "x", "FastGasPrice": "2"})).is_err());
        let gas = oracle(&json!({"LastBlock": "7", "SafeGasPrice": "0.07", "ProposeGasPrice": "0.08", "FastGasPrice": "1"})).unwrap();
        assert_eq!(gas, Gas { fees: [0.07, 0.08, 1.0], block: "7".into() });
    }

    #[test]
    fn fees_come_from_the_next_base_fee_and_the_median_tip() {
        let answer = json!({"oldestBlock": "0x10", "baseFeePerGas": ["0x1", "0x2", "0x3", "0x3b9aca00"],
            "reward": [["0x0", "0x3b9aca00", "0x77359400"], ["0x0", "0x3b9aca00", "0xffffffffff"], ["0x5", "0x0", "0x77359400"]]});
        assert_eq!(from_history(&answer), Some(Gas { fees: [1.0, 2.0, 3.0], block: "18".into() }));
        for bad in [json!(null), json!({"baseFeePerGas": ["0x1"], "reward": [], "oldestBlock": "0x1"}), json!({"baseFeePerGas": ["zz"]})] {
            assert_eq!(from_history(&bad), None);
        }
    }

    #[test]
    fn the_price_field_is_not_the_timestamp() {
        assert_eq!(price_in(&json!({"ethbtc": "0.03", "ethusd": "1551.2", "ethusd_timestamp": "1798"})), Some(1551.2));
        assert_eq!(price_in(&json!({"maticusd": "0"})), None);
    }

    #[test]
    fn the_gas_limit_is_read_from_the_search_field() {
        assert_eq!((gas_limit(""), gas_limit(" 65,000 "), gas_limit("1")), (Some(TRANSFER), Some(65_000), Some(1)));
        for bad in ["0", "-5", "много", "1.5", "99999999999999999999", "1000000001"] {
            assert_eq!(gas_limit(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_cost_without_a_price_is_in_coins() {
        assert_eq!(cost(10.0, 21_000, Some(2000.0), "ETH"), ["0.00021 ETH", "$0.42"]);
        assert_eq!(cost(10.0, 21_000, None, "ETH"), ["0.00021 ETH"]);
    }
}
