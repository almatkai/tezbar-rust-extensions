//! Finds out what a blockchain search text is and opens it on the chosen explorer site.
use crate::kit::{self, array, text, After, App, Fault, Page, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};
use url::Url;

const STORE: &str = "choice";
const NAMES: &str = "tokens";
/// Names of tokens on Ethereum. The original carried an old copy of such a list.
const TOKENS: &str = "https://tokens.coingecko.com/ethereum/all.json";
const FRESH: i64 = 24 * 3600;

struct Explorer {
    chain: &'static str,
    site: &'static str,
    host: &'static str,
    id: u64,
    currency: &'static str,
    test: bool,
}

const fn main(chain: &'static str, site: &'static str, host: &'static str, id: u64, currency: &'static str) -> Explorer {
    Explorer { chain, site, host, id, currency, test: false }
}

const fn test(chain: &'static str, site: &'static str, host: &'static str, id: u64, currency: &'static str) -> Explorer {
    Explorer { chain, site, host, id, currency, test: true }
}

const EXPLORERS: [Explorer; 31] = [
    main("Ethereum", "Etherscan", "etherscan.io", 1, "ETH"),
    test("Ethereum Ropsten", "Etherscan", "ropsten.etherscan.io", 3, "ETH"),
    test("Ethereum Rinkeby", "Etherscan", "rinkeby.etherscan.io", 4, "ETH"),
    test("Ethereum Goerli", "Etherscan", "goerli.etherscan.io", 5, "ETH"),
    test("Ethereum Kovan", "Etherscan", "kovan.etherscan.io", 42, "ETH"),
    main("Optimism", "Optimistic", "optimistic.etherscan.io", 10, "ETH"),
    test("Optimism Kovan", "Optimistic", "kovan-optimistic.etherscan.io", 69, "ETH"),
    main("BNB Smart Chain", "BscScan", "bscscan.com", 56, "BNB"),
    test("BNB Smart Chain Testnet", "BscScan", "testnet.bscscan.com", 97, "BNB"),
    main("Hoo Smart Chain", "Hooscan", "hooscan.com", 70, "HOO"),
    main("Polygon", "polygonscan", "polygonscan.com", 137, "MATIC"),
    main("Fantom", "FTMScan", "ftmscan.com", 250, "FTM"),
    test("Fantom Testnet", "FTMScan", "testnet.ftmscan.com", 4002, "FTM"),
    // The original opens the main network for this one.
    test("Polygon Mumbai", "polygonscan", "mumbai.polygonscan.com", 80001, "MATIC"),
    main("Avalanche C-Chain", "snowtrace", "snowtrace.io", 43114, "AVAX"),
    test("Avalanche C-Chain Fuji", "snowtrace", "testnet.snowtrace.io", 43113, "AVAX"),
    test("BitTorrent Chain Donau", "BTTCSCAN", "testnet.bttcscan.com", 1028, "BTT"),
    main("BitTorrent Chain", "BTTCSCAN", "bttcscan.com", 199, "BTT"),
    main("Aurora", "Aurorascan", "aurorascan.dev", 1313161554, "ETH"),
    test("Aurora Testnet", "Aurorascan", "testnet.aurorascan.dev", 1313161555, "ETH"),
    main("Celo Chain", "Celoscan", "celoscan.xyz", 42220, "CELO"),
    test("Celo Alfajores", "Celoscan", "alfajores.celoscan.xyz", 44787, "CELO"),
    main("CLV Chain", "CLVscan", "clvscan.com", 1024, "CLV"),
    main("Huobi ECO Chain", "HecoInfo", "hecoinfo.com", 128, "HT"),
    test("Huobi ECO Chain Testnet", "HecoInfo", "testnet.hecoinfo.com", 256, "htt"),
    main("Arbitrum", "Arbiscan", "arbiscan.io", 42161, "ETH"),
    test("Arbitrum Rinkeby", "Arbiscan", "testnet.arbiscan.io", 421611, "ETH"),
    main("Moonbeam", "Moonscan", "moonbeam.moonscan.io", 1284, "GLMR"),
    test("Moonbeam Moonbase Alpha", "Moonscan", "moonbase.moonscan.io", 1287, "DEV"),
    main("Moonriver", "Moonscan", "moonriver.moonscan.io", 1285, "MOVR"),
    main("Cronos", "cronoscan", "cronoscan.com", 25, "TCRO"),
];

fn explorer(chain: &str) -> &'static Explorer {
    EXPLORERS.iter().find(|one| one.chain == chain).unwrap_or(&EXPLORERS[0])
}

/// The hexadecimal number of so many digits, with its `0x`.
fn hex(search: &str, digits: usize) -> Option<String> {
    let bare = search.strip_prefix("0x").unwrap_or(search);
    (bare.len() == digits && bare.chars().all(|c| c.is_ascii_hexdigit())).then(|| format!("0x{bare}"))
}

/// A name with a dot. ENS takes DNS names and most scripts as well.
fn ens(search: &str) -> bool {
    let odd = |c: char| c.is_whitespace() || c.is_control() || "/:@?#".contains(c);
    search.chars().count() > 2 && search.contains('.') && !search.contains(odd) && search.split('.').all(|label| !label.is_empty())
}

struct Match {
    title: String,
    url: String,
}

/// Everything the text can mean on this explorer. `token` is the known token of the address.
fn find(search: &str, on: &Explorer, token: &Value) -> Vec<Match> {
    let mut found = vec![];
    let mut add = |title: String, parts: &[&str], query: Option<&str>| {
        let Ok(mut url) = Url::parse(&format!("https://{}", on.host)) else { return };
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty().extend(parts);
        }
        if let Some(query) = query {
            url.query_pairs_mut().append_pair("search", query);
        }
        found.push(Match { title, url: url.into() });
    };
    let address = hex(search, 40);
    if let Some(address) = address.as_deref().filter(|_| token.is_object()) {
        let decimals = token["decimals"].as_u64().unwrap_or(0);
        add(format!("{} token ({}) - {decimals} decimals {address}", text(token, "name"), text(token, "symbol")), &["token", address], None);
    }
    if let Some(hash) = hex(search, 64) {
        add(format!("Transaction {hash}"), &["tx", &hash], None);
    }
    if !search.is_empty() && search.len() <= 78 && search.chars().all(|c| c.is_ascii_digit()) {
        add(format!("Block height {search}"), &["block", search], None);
    }
    if let Some(address) = &address {
        add(format!("Address {address}"), &["address", address], None);
    }
    if on.id == 1 && ens(search) {
        add(format!("ENS name {search}"), &["enslookup-search"], Some(search));
    }
    found
}

/// The parts of the token list that are shown, by address in lower case.
fn names(list: &Value) -> Value {
    let one = |token: &Value| {
        let (address, name, symbol) = (hex(text(token, "address"), 40)?, ui::clean_line(text(token, "name"), 120), ui::clean_line(text(token, "symbol"), 40));
        let known = !name.is_empty() && token["chainId"] == 1;
        known.then(|| (address.to_lowercase(), json!({"name": name, "symbol": symbol, "decimals": token["decimals"].as_u64()})))
    };
    Value::Object(array(&list["tokens"]).iter().filter_map(one).collect())
}

/// The token behind an address on Ethereum, or null.
async fn token(ctx: &ExtensionContext, address: &str) -> Result<Value, String> {
    let now = chrono::Utc::now().timestamp();
    let saved = sdk::read_store(ctx, NAMES).await.unwrap_or_default();
    let known = |list: &Value| list.get(address).cloned().unwrap_or_default();
    let age = saved["time"].as_i64().and_then(|time| now.checked_sub(time));
    if age.is_some_and(|age| (0..FRESH).contains(&age)) {
        return Ok(known(&saved["tokens"]));
    }
    let list = Request::get(TOKENS).limit(16 * 1024 * 1024).json().await.map(|list| names(&list));
    match list {
        Ok(list) if list.as_object().is_some_and(|all| !all.is_empty()) => {
            let found = known(&list);
            // Without the copy the list is only read again next time.
            let _ = sdk::update_store(ctx, NAMES, move |store| {
                *store = json!({"time": now, "tokens": list});
                Ok(())
            })
            .await;
            Ok(found)
        }
        _ if saved["tokens"].is_object() => Ok(known(&saved["tokens"])),
        Ok(_) => Err("The list of tokens cannot be read".into()),
        Err(why) => Err(why),
    }
}

async fn clipboard(ctx: &ExtensionContext) -> String {
    let answer = ctx.host("host.clipboard.read", json!({})).await.unwrap_or_default();
    let copied = answer.as_str().unwrap_or(text(&answer, "text")).trim();
    if copied.len() > 1000 { String::new() } else { copied.to_owned() }
}

struct Explorers {
    choosing: bool,
}

impl Explorers {
    fn draw_choice(&self, screen: &Value, view: &mut View) -> Page {
        let (query, current) = (text(screen, "query"), text(screen, "chain"));
        let mut rows = vec![];
        for one in &EXPLORERS {
            let network = if one.test { "Testnet" } else { "Mainnet" };
            if !kit::matches(query, &format!("{} {} {} {} {network}", one.chain, one.currency, one.site, one.id)) {
                continue;
            }
            let url = format!("https://{}", one.host);
            let ids = vec![view.action("Open in Browser", "open", url.as_str()), view.action("Change Explorer", "choose", one.chain), view.action("Copy to Clipboard", "copy", url.as_str())];
            kit::key(view, &["cmd"], "c");
            let selected = if one.chain == current { vec![kit::note("✅ Selected")] } else { vec![] };
            let mut row = kit::row(one.chain, one.chain, kit::icon("⛓", if one.test { "secondaryText" } else { "blue" }), selected, ids);
            let facts = [("Explorer Name", one.site.to_owned()), ("Currency", one.currency.to_owned()), ("Chain ID", one.id.to_string()), ("Network Type", network.to_owned())];
            kit::aside(&mut row, &format!("# {}\n\n[{}]({url})", one.chain, one.host), &facts.map(|(name, value)| (name.to_owned(), value)));
            rows.push(row);
        }
        let found = !rows.is_empty();
        if !found {
            rows.push(kit::nothing(screen, "", "", &[]));
        }
        let mut root = kit::list(screen, "Search for an explorer…", false, rows);
        kit::prop(&mut root, "isShowingDetail", found);
        Page::new("Explorers", root)
    }
}

impl App for Explorers {
    fn home(&self) -> Value {
        json!({"kind": if self.choosing { "explorers" } else { "search" }, "search": true, "reload": !self.choosing})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if !screen["chain"].is_string() {
            let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            kit::set(screen, "chain", explorer(text(&saved, "chain")).chain);
        }
        if self.choosing {
            return Ok(());
        }
        let on = explorer(text(screen, "chain"));
        if !screen["query"].is_string() {
            // Only a text that means something here appears; anything else copied stays private.
            let copied = clipboard(ctx).await;
            let fits = !find(&copied, on, &Value::Null).is_empty();
            kit::set(screen, "query", if fits { copied.as_str() } else { "" });
            kit::set(screen, "copied", if fits { copied.as_str() } else { "" });
        }
        let address = hex(text(screen, "query").trim(), 40).filter(|_| on.id == 1);
        let known = match address {
            Some(address) => token(ctx, &address.to_lowercase()).await,
            None => Ok(Value::Null),
        };
        kit::set(screen, "trouble", known.as_ref().err().map(String::as_str));
        kit::set(screen, "token", known.unwrap_or_default());
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if self.choosing {
            return self.draw_choice(screen, view);
        }
        let (query, on) = (text(screen, "query").trim(), explorer(text(screen, "chain")));
        let copied = !query.is_empty() && query == text(screen, "copied");
        let mut rows = vec![];
        for one in find(query, on, &screen["token"]) {
            let url = one.url.as_str();
            let mut ids = vec![view.action("Open in Browser", "open", url), view.action("Copy to Clipboard", "copy", url)];
            kit::key(view, &["cmd"], "c");
            ids.push(view.action("Paste", "paste", url));
            kit::key(view, &["cmd"], "v");
            rows.push(kit::row(&one.title, &one.title, kit::icon("⛓", "blue"), vec![kit::note(if copied { "From clipboard" } else { "" })], ids));
        }
        if let Some(why) = screen["trouble"].as_str() {
            let ids = vec![kit::refresh(view)];
            rows.push(kit::row("trouble", "Token names are not available", kit::icon("!", "yellow"), vec![kit::note(why)], ids));
        }
        if rows.is_empty() {
            let ens = if on.id == 1 { " ENS name," } else { "" };
            rows.push(ui::empty("List.EmptyView", &format!("Searching on the {} network", on.chain), &format!("Type an address, transaction hash,{ens} or block number."), &[]));
        }
        let mut root = kit::list(screen, "Search by address, transaction hash, block or token…", false, rows);
        let dropdown = view.dropdown("Current Network", on.chain, "network", EXPLORERS.iter().map(|one| (one.chain, one.chain)));
        kit::prop(&mut root, "searchBarAccessory", dropdown);
        Page::new(format!("Search {}", on.site), root)
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let chain = match verb {
            "choose" => data.as_str().unwrap_or_default(),
            "network" => text(&payload["formValues"], "value"),
            _ => return Ok(After::Stay),
        };
        let chain = explorer(chain).chain;
        kit::remember(ctx, STORE, "chain".into(), json!(chain)).await?;
        kit::set(screen, "chain", chain);
        if text(screen, "query").is_empty() {
            // Another network can understand what is in the clipboard.
            kit::set(screen, "query", Value::Null);
        }
        Ok(if self.choosing { After::Said(format!("Explorer changed to {chain}")) } else { After::Reload })
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Explorers { choosing: command == "list-explorers" }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADDRESS: &str = "dAC17F958D2ee523a2206206994597C13D831ec7";

    fn urls(search: &str, chain: &str, token: &Value) -> Vec<String> {
        find(search, explorer(chain), token).into_iter().map(|one| one.url).collect()
    }

    #[test]
    fn texts_are_recognised() {
        let hash = "a".repeat(64);
        for search in [hash.clone(), format!("0x{hash}")] {
            assert_eq!(urls(&search, "Polygon Mumbai", &Value::Null), [format!("https://mumbai.polygonscan.com/tx/0x{hash}")]);
        }
        for search in [ADDRESS.to_owned(), format!("0x{ADDRESS}")] {
            assert_eq!(urls(&search, "Cronos", &Value::Null), [format!("https://cronoscan.com/address/0x{ADDRESS}")]);
        }
        let token = json!({"name": "Tether", "symbol": "USDT", "decimals": 6});
        assert_eq!(urls(ADDRESS, "Ethereum", &token), [format!("https://etherscan.io/token/0x{ADDRESS}"), format!("https://etherscan.io/address/0x{ADDRESS}")]);
        assert_eq!(find(ADDRESS, explorer(""), &token)[0].title, format!("Tether token (USDT) - 6 decimals 0x{ADDRESS}"));
        assert_eq!(urls("15000000", "Ethereum", &Value::Null), ["https://etherscan.io/block/15000000"]);
        assert_eq!(urls("vitalik.eth", "Ethereum", &Value::Null), ["https://etherscan.io/enslookup-search?search=vitalik.eth"]);
        assert_eq!(urls("ник🚀.eth", "Ethereum", &Value::Null).len(), 1);
        for (search, chain) in [("", "Ethereum"), ("vitalik.eth", "Polygon"), ("a..eth", "Ethereum"), ("https://a.b", "Ethereum"), ("привет мир", "Ethereum"), ("0x12", "Ethereum"), ("٣٣", "Ethereum")] {
            assert!(urls(search, chain, &Value::Null).is_empty(), "{search}");
        }
    }

    #[test]
    fn token_lists_are_read_carefully() {
        let list = json!({"tokens": [
            {"chainId": 1, "address": format!("0x{ADDRESS}"), "name": "Tether\n", "symbol": "USDT", "decimals": 6},
            {"chainId": 5, "address": format!("0x{}", "1".repeat(40)), "name": "Other"}, {"chainId": 1, "address": "0x1", "name": "Bad"}, 7]});
        let names = names(&list);
        assert_eq!(names, json!({format!("0x{}", ADDRESS.to_lowercase()): {"name": "Tether", "symbol": "USDT", "decimals": 6}}));
        assert_eq!(super::names(&json!([])), json!({}));
    }

    #[test]
    fn every_network_has_its_own_name_and_id() {
        for (index, one) in EXPLORERS.iter().enumerate() {
            assert!(EXPLORERS[..index].iter().all(|other| other.chain != one.chain && other.id != one.id && other.host != one.host), "{}", one.chain);
        }
        assert_eq!(explorer("gone").chain, "Ethereum");
    }
}
