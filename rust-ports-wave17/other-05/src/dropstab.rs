//! DropsTab: prices of coins and trading pairs, and the block explorers for an address.
//!
//! Only public data and public addresses: nothing is signed or sent.
use crate::kit::{self, After, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SEARCH: &str = "https://api2.icodrops.com/portfolio/api/marketTotal/search";
const MARKETS: &str = "https://api2.icodrops.com/portfolio/api/markets";
const TRENDING: &str = "https://api2.icodrops.com/portfolio/api/markets/mostSearched?size=6&fields=currencyId,name,symbol,slug,links,image,rank,ico,trading,price,marketCap,change&withAd=false";
const GAS: &str = "https://dropscapital.com/api/widgets/eth-gas/";
const MACRO: &str = "https://dropscapital.com/api/widgets/";
const SERVICE: &str = "DropsTab";
const STORE: &str = "favorites";
const COIN: [&str; 11] = ["currencyId", "rank", "symbol", "name", "slug", "links", "image", "price", "marketCap", "change", "trading"];
const PAIRS: [&str; 5] = ["currencyId", "rank", "symbol", "name", "markets"];
/// All markets of three coins are a few megabytes.
const LIMIT: usize = 24 * 1024 * 1024;
const KEPT: usize = 100;

/// Large amounts with a letter: "1.27 T".
fn large(amount: f64) -> String {
    let units = [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")];
    units.iter().find(|(size, _)| amount / size > 1.0).map_or(format!("{amount:.2}"), |(size, letter)| format!("{:.2} {letter}", amount / size))
}

fn price(value: &Value) -> String {
    match kit::number(&value["USD"]) {
        Some(price) if price < 1.0 => format!("$ {price} USD"),
        Some(price) => format!("$ {} USD", kit::grouped(price)),
        None => "N/A".into(),
    }
}

/// What a row and a favorite need of a coin.
fn coin(raw: &Value) -> Option<Value> {
    let id = raw["currencyId"].as_u64()?;
    let link = |kind: &str| kit::array(&raw["links"]).iter().find(|link| link["type"] == kind).map(|link| kit::text(link, "link").to_owned()).unwrap_or_default();
    let rank = raw["rank"].as_u64().map_or("N/A".into(), |rank| format!("# {rank}"));
    Some(json!({
        "id": id, "name": kit::show(&raw["name"]), "symbol": kit::show(&raw["symbol"]), "icon": kit::text(raw, "image"), "slug": kit::text(raw, "slug"),
        "price": price(&raw["price"]), "cap": kit::number(&raw["marketCap"]["USD"]).map_or("N/A".into(), large), "rank": rank,
        "change": kit::number(&raw["change"]["1D"]["USD"]), "twitter": link("TWITTER"), "website": link("WEBSITE"),
    }))
}

/// What a row and a favorite need of a trading pair.
fn pair(raw: &Value, currency: &Value) -> Value {
    json!({
        "id": raw["id"], "currency": currency, "title": format!("{}{}", kit::show(&raw["base"]), kit::show(&raw["quote"])), "type": kit::show(&raw["type"]),
        "price": kit::show(&raw["price"]["USD"]), "volume": kit::number(&raw["volume24h"]).map_or("N/A".into(), large), "exchange": kit::show(&raw["exchangeName"]),
        "icon": kit::text(raw, "exchangeImage"), "link": kit::text(raw, "link"),
    })
}

/// The four busiest spot pairs of every coin.
fn busiest(answer: &Value) -> Vec<Value> {
    let coin = |coin: &Value| {
        let volume = |market: &&Value| kit::number(&market["volume24h"]).unwrap_or(0.0);
        let mut spot: Vec<&Value> = kit::array(&coin["markets"]).iter().filter(|market| market["type"] == "SPOT").collect();
        spot.sort_by(|a, b| volume(b).total_cmp(&volume(a)));
        let headline = format!("{} ({})", kit::show(&coin["name"]), kit::show(&coin["symbol"]));
        spot.into_iter().take(4).map(move |market| json!({"section": headline, "pair": pair(market, &coin["currencyId"])})).collect::<Vec<_>>()
    };
    kit::array(&answer["markets"]["content"]).iter().take(3).flat_map(coin).collect()
}

async fn post(url: &str, body: Value) -> Result<Value, Fault> {
    let answer = kit::judge(&web::Request::post(url, body).limit(LIMIT).timeout(25).send().await?, SERVICE)?;
    if answer.is_object() { Ok(answer) } else { Err(kit::unreadable(SERVICE)) }
}

async fn search(query: &str) -> Result<Vec<Value>, Fault> {
    let answer = post(SEARCH, json!({"query": query, "searchItems": [{"type": "markets", "fields": COIN}]})).await?;
    Ok(kit::array(&answer["markets"]).iter().take(100).filter_map(coin).collect())
}

async fn by_id(ids: &[Value], fields: &[&str]) -> Result<Value, Fault> {
    let body = json!({"page": 0, "size": 100, "sort": "rank", "order": "ASC", "fields": fields, "currencyIds": ids, "filters": {"trading": true, "eligibleForTop": true}});
    let answer = post(MARKETS, body).await?;
    if answer["markets"]["content"].is_array() { Ok(answer) } else { Err(kit::unreadable(SERVICE)) }
}

async fn movers(order: &str) -> Result<Vec<Value>, Fault> {
    let body = json!({
        "page": 0, "size": 4, "sort": "change", "order": order, "timeframe": "1D", "quote": "USD", "fields": COIN,
        "filters": {"trading": true, "maxRank": 300, "volume": {"from": 100_000}},
    });
    let answer = post(MARKETS, body).await?;
    Ok(kit::array(&answer["markets"]["content"]).iter().filter_map(coin).collect())
}

async fn trending() -> Result<Vec<Value>, Fault> {
    let answer = kit::judge(&web::Request::get(TRENDING).timeout(25).send().await?, SERVICE)?;
    if answer.is_array() { Ok(kit::array(&answer).iter().take(20).filter_map(coin).collect()) } else { Err(kit::unreadable(SERVICE)) }
}

/// The saved favorites with the prices of now, in the same order. Those the service does not send
/// stay as they are.
async fn renewed(kind: &str, saved: &[Value]) -> Result<Vec<Value>, Fault> {
    let pairs = kind == "pairs";
    let mut ids: Vec<Value> = saved.iter().map(|one| one[if pairs { "currency" } else { "id" }].clone()).collect();
    ids.dedup();
    let fields: &[&str] = if pairs { &PAIRS } else { &COIN };
    let answer = by_id(&ids, fields).await?;
    let content = kit::array(&answer["markets"]["content"]);
    let fresh = |one: &Value| {
        if !pairs {
            return content.iter().find(|raw| raw["currencyId"] == one["id"]).and_then(coin);
        }
        let markets = &content.iter().find(|raw| raw["currencyId"] == one["currency"])?["markets"];
        kit::array(markets).iter().find(|market| market["id"] == one["id"] && market["type"] == "SPOT").map(|market| pair(market, &one["currency"]))
    };
    Ok(saved.iter().map(|one| fresh(one).unwrap_or_else(|| one.clone())).collect())
}

// ---- Addresses and transactions ----

const EXPLORERS: [(&str, &str, &str); 16] = [
    ("View on Etherscan", "eth", "etherscan.io"),
    ("View on DeBank", "debank", "debank.com"),
    ("View on Arbiscan", "arb", "arbiscan.io"),
    ("View on zkSync Explorer", "zksync", "explorer.zksync.io"),
    ("View on Optimism", "optimism", "optimistic.etherscan.io"),
    ("View on Base", "base", "basescan.org"),
    ("View on BscScan", "bsc", "bscscan.com"),
    ("View on Snowtrace", "avax", "snowtrace.io"),
    ("View on Polygonscan", "matic", "polygonscan.com"),
    ("View on FtmScan", "ftm", "ftmscan.com"),
    ("View on Injective", "inj", "explorer.injective.network"),
    ("View on Mantle", "mnt", "explorer.mantle.xyz"),
    ("View on Manta", "manta", "manta.socialscan.io"),
    ("View on Linea", "linea", "explorer.linea.build"),
    ("View on Scroll", "scroll", "scrollscan.com"),
    ("View on Blast", "blast", "blastscan.io"),
];

fn hex(text: &str, length: usize) -> bool {
    text.len() == length && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn base58(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_alphanumeric() && !b"0OIl".contains(&b))
}

/// The explorers that know this address or transaction: title and link.
fn explorers(text: &str) -> Vec<(String, String)> {
    let bare = text.strip_prefix("0x").unwrap_or_default();
    let (address, transaction) = (hex(bare, 40), hex(bare, 64));
    let mut found: Vec<(String, String)> = vec![];
    if address || transaction {
        for (title, network, host) in EXPLORERS {
            let path = match network {
                "debank" if transaction => continue,
                "debank" => "profile",
                "inj" if address => "account",
                _ if address => "address",
                _ => "tx",
            };
            found.push((title.into(), format!("https://{host}/{path}/{text}")));
        }
    }
    let mut add = |title: &str, link: String| found.push((title.into(), link));
    let plain = text.bytes().all(|b| b.is_ascii_alphanumeric());
    let bitcoin = plain && ((text.starts_with(['1', '3']) && (26..=40).contains(&text.len())) || (text.starts_with("bc1") && (28..=62).contains(&text.len())));
    if bitcoin {
        add("View on Blockchain.com", format!("https://www.blockchain.com/btc/address/{text}"));
    }
    if base58(text) && (32..=44).contains(&text.len()) {
        add("View on Solscan", format!("https://solscan.io/account/{text}"));
    }
    if plain && text.starts_with('T') && text.len() == 34 {
        add("View on Tronscan", format!("https://tronscan.org/#/address/{text}"));
    }
    if hex(text, 64) {
        add("View on Blockchain.com", format!("https://www.blockchain.com/btc/tx/{text}"));
    }
    found
}

// ---- Pages of numbers ----

/// The gas prices as a table. `None` when the answer holds none.
fn gas_table(answer: &Value) -> Option<String> {
    let mut table = String::from("## Ethereum Gas Tracker\n\n| Type | High | Average | Low |\n| --- | --- | --- | --- |\n");
    let rows = answer.as_array().filter(|rows| !rows.is_empty())?;
    for row in rows.iter().take(100) {
        let usd = |name: &str| kit::number(&row[name]).map_or("N/A".into(), |usd| format!("${usd:.2}"));
        let kind = kit::text(row, "gas_type");
        let kind = if kind == "Base" { "ETH Send" } else { kind };
        table += &format!("| {} | {} | {} | {} |\n", ui::escape_markdown(&ui::clean_line(kind, 100)), usd("fast_usd"), usd("normal_usd"), usd("slow_usd"));
    }
    Some(table)
}

fn macro_page(answer: &Value) -> Option<String> {
    let arrow = |value: f64| if value > 0.0 { "↑" } else { "↓" };
    let inflow = |fund: &Value| kit::number(&fund["inflow"]).map_or("N/A".into(), |value| format!("{}${value:.2} M {}", if value > 0.0 { "+" } else { "" }, arrow(value)));
    let mut page = format!("### ETF Inflows - {}\n\n- **BTC ETF**: {}\n- **ETH ETF**: {}\n\n### Macro Data\n\n", kit::md(&answer["btc_etf"]["date"]), inflow(&answer["btc_etf"]), inflow(&answer["eth_etf"]));
    let mut any = answer["btc_etf"].is_object();
    for (name, title) in [("sp500", "S&P 500"), ("gold", "Gold"), ("silver", "Silver"), ("brent", "Brent"), ("nvidia", "NVIDIA"), ("apple", "Apple")] {
        let one = &answer[name];
        any |= one.is_object();
        let price = kit::number(&one["price"]).map_or("N/A".into(), |price| format!("${price:.2}"));
        let change = kit::number(&one["change_1d"]).map_or("N/A".into(), |change| format!("{change:+.2}% {}", arrow(change)));
        page += &format!("- **{title}**: {price}, {change}\n");
    }
    any.then_some(page)
}

async fn page(url: &str, read: fn(&Value) -> Option<String>) -> Result<String, Fault> {
    let reply = web::Request::get(url).timeout(15).send().await?;
    if reply.status == 404 {
        let message = "DropsCapital no longer offers these numbers at the address this extension uses (HTTP 404). The other DropsTab commands are not affected.";
        return Err(Fault::titled("No Longer Offered", message).link("Open DropsTab", "https://dropstab.com/"));
    }
    read(&kit::judge(&reply, "DropsCapital")?).ok_or_else(|| kit::unreadable("DropsCapital"))
}

struct DropsTab;

impl DropsTab {
    /// The list of favorites in the private file that a command uses.
    fn shelf(screen: &Value) -> &'static str {
        match kit::text(screen, "kind") {
            "exchange-search" => "pairs",
            "search-wallet" => "addresses",
            _ => "coins",
        }
    }

    fn is_favorite(screen: &Value, one: &Value) -> bool {
        let same = |other: &Value| if one["url"].is_string() { other["url"] == one["url"] } else { other["id"] == one["id"] };
        kit::array(&screen["favorites"]).iter().any(same)
    }

    fn star(screen: &Value, one: &Value, view: &mut View) -> String {
        let known = Self::is_favorite(screen, one);
        view.action(if known { "Remove from Favorites" } else { "Add to Favorites" }, "star", json!({"one": one, "add": !known}))
    }

    fn coin_row(screen: &Value, id: &str, coin: &Value, view: &mut View) -> Value {
        let movers = screen["kind"] == "gainers-and-losers";
        let mut actions = vec![kit::open(view, "Open in DropsTab", &format!("https://dropstab.com/coins/{}", sdk::encode_component(kit::text(coin, "slug"))))];
        if !movers {
            actions.push(Self::star(screen, coin, view));
        }
        for (name, title) in [("twitter", "Open Twitter"), ("website", "Open Website")] {
            if web::safe_link(kit::text(coin, name)).is_some() {
                actions.push(kit::open(view, title, kit::text(coin, name)));
            }
        }
        actions.push(kit::refresh(view));
        let mut extras: Vec<String> = ["rank", "price", "cap"].iter().map(|name| kit::text(coin, name).to_owned()).collect();
        if movers {
            extras.push(coin["change"].as_f64().map_or("N/A".into(), |change| format!("{change:+.2}%")));
        }
        let icon = kit::picture_or(kit::text(coin, "icon"), kit::icon("🪙", "yellow"));
        Row { id, title: kit::text(coin, "symbol"), subtitle: kit::text(coin, "name"), icon, extras, actions }.build()
    }

    fn pair_row(screen: &Value, id: &str, pair: &Value, view: &mut View) -> Value {
        let actions = vec![kit::open(view, "Open in Browser", kit::text(pair, "link")), Self::star(screen, pair, view), kit::refresh(view)];
        let subtitle = format!("Market: {} - Price: {}$ - Volume: ${}", kit::text(pair, "type"), kit::text(pair, "price"), kit::text(pair, "volume"));
        let icon = kit::picture_or(kit::text(pair, "icon"), kit::icon("🏦", "blue"));
        Row { id, title: kit::text(pair, "title"), subtitle: &subtitle, icon, extras: vec![kit::text(pair, "exchange").into()], actions }.build()
    }

    fn address_row(screen: &Value, id: &str, one: &Value, view: &mut View) -> Value {
        let (name, network) = (kit::text(one, "name"), kit::text(one, "network"));
        let actions = vec![
            kit::open(view, network, kit::text(one, "url")),
            Self::star(screen, one, view),
            kit::copy(view, "Copy Address or Hash", name, "Copied to the clipboard"),
        ];
        Row { id, title: name, icon: kit::icon("link", "blue"), extras: vec![network.into()], actions, ..Row::default() }.build()
    }

    /// Favorites are shown while nothing is typed.
    fn rows(screen: &Value, view: &mut View) -> Vec<(String, Value)> {
        let (kind, query) = (kit::text(screen, "kind"), kit::text(screen, "query").trim());
        let draw = |id: String, one: &Value, view: &mut View| match kind {
            "exchange-search" => Self::pair_row(screen, &id, one, view),
            "search-wallet" => Self::address_row(screen, &id, one, view),
            _ => Self::coin_row(screen, &id, one, view),
        };
        let mut rows = vec![];
        if query.is_empty() && kind != "gainers-and-losers" {
            for (index, one) in kit::array(&screen["favorites"]).iter().enumerate() {
                rows.push(("Favorites".to_owned(), draw(format!("f{index}"), one, view)));
            }
        }
        for (index, one) in kit::array(&screen["results"]).iter().enumerate() {
            let one = if kind == "search-crypto" { (if query.is_empty() { "Trending" } else { "Results" }, one) } else { (kit::text(one, "section"), &one["pair"]) };
            rows.push((one.0.to_owned(), draw(format!("r{index}"), one.1, view)));
        }
        if kind == "search-wallet" && !query.is_empty() {
            for (index, (network, url)) in explorers(query).iter().enumerate() {
                rows.push(("Search Results".to_owned(), draw(format!("e{index}"), &json!({"name": query, "network": network, "url": url}), view)));
            }
        }
        if !kit::text(screen, "trouble").is_empty() {
            let actions = vec![kit::refresh(view)];
            let row = Row { id: "trouble", title: "Trending coins could not be loaded", subtitle: kit::text(screen, "trouble"), icon: kit::icon("exclamationmark", "red"), actions, ..Row::default() };
            rows.push(("Trending".to_owned(), row.build()));
        }
        rows
    }
}

impl App for DropsTab {
    fn home(&self, command: &str, payload: &Value) -> Value {
        let search = match command {
            "search-crypto" | "exchange-search" => json!("remote"),
            "search-wallet" => json!("here"),
            _ => Value::Null,
        };
        let given = [kit::text(&payload["argumentValues"], "startAddressOrHash"), kit::text(payload, "searchText")];
        let query = given.into_iter().find(|text| !text.trim().is_empty()).unwrap_or_default();
        json!({"kind": command, "search": search, "query": ui::clean_line(query, 300)})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let (kind, query) = (kit::text(screen, "kind").to_owned(), kit::text(screen, "query").trim().to_owned());
        match kind.as_str() {
            "gas-tracker" => screen["page"] = json!(page(GAS, gas_table).await?),
            "macro-view" => screen["page"] = json!(page(MACRO, macro_page).await?),
            "gainers-and-losers" => {
                let (up, down) = tokio::try_join!(movers("DESC"), movers("ASC"))?;
                if up.is_empty() && down.is_empty() {
                    return Err(kit::unreadable(SERVICE));
                }
                let rows = |section: &str, coins: Vec<Value>| coins.into_iter().map(|coin| json!({"section": section, "pair": coin})).collect::<Vec<_>>();
                screen["results"] = json!([rows("Gainers", up), rows("Losers", down)].concat());
            }
            _ => {
                let shelf = Self::shelf(screen);
                let saved = sdk::read_store(ctx, STORE).await?[shelf].clone();
                screen["favorites"] = saved.clone();
                screen["trouble"] = json!("");
                if kind == "search-wallet" {
                    return Ok(());
                }
                if !query.is_empty() {
                    let coins = search(&query).await?;
                    screen["results"] = if kind == "search-crypto" {
                        json!(coins)
                    } else {
                        let ids: Vec<Value> = coins.iter().take(3).map(|coin| coin["id"].clone()).collect();
                        let markets = if ids.is_empty() { Value::Null } else { by_id(&ids, &PAIRS).await? };
                        json!(busiest(&markets))
                    };
                    return Ok(());
                }
                let favorites = kit::array(&saved);
                let renew = async { if favorites.is_empty() { None } else { renewed(shelf, favorites).await.ok() } };
                let popular = async { if kind == "search-crypto" { trending().await } else { Ok(vec![]) } };
                let (renewed, popular) = tokio::join!(renew, popular);
                if let Some(renewed) = renewed {
                    let fresh = renewed.clone();
                    // Another window may have changed the list since; only its members get new prices.
                    screen["favorites"] = kit::change(ctx, STORE, shelf, move |now| json!(kit::array(&now).iter().map(|one| fresh.iter().find(|new| new["id"] == one["id"]).unwrap_or(one).clone()).collect::<Vec<_>>())).await?;
                }
                screen["results"] = match popular {
                    Ok(coins) => json!(coins),
                    Err(fault) if favorites.is_empty() => return Err(fault),
                    Err(fault) => {
                        screen["trouble"] = json!(fault.message);
                        json!([])
                    }
                };
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let kind = kit::text(screen, "kind");
        if let Some(page) = screen["page"].as_str() {
            let again = kit::refresh(view);
            return (if kind == "gas-tracker" { "Ethereum Gas Tracker" } else { "Macro View" }.into(), kit::detail(page, vec![], vec![again]));
        }
        let (title, hint, first, empty) = match kind {
            "exchange-search" => ("CEX Pairs Search", "Search for trading pairs...", "Type a coin to see its busiest trading pairs.", "No exchange pair was found for this coin."),
            "search-wallet" => ("Wallet and Transaction Explorer", "Enter wallet address or transaction hash...", "Type or paste a public address or a transaction hash.", "This is not a whole wallet address or transaction hash."),
            "gainers-and-losers" => ("Gainers & Losers", "", "", ""),
            _ => ("Search Crypto", "Search by name...", "Type the name of a coin.", "No coin has this name."),
        };
        let rows = Self::rows(screen, view);
        let children = if rows.is_empty() {
            let blank = kit::text(screen, "query").trim().is_empty();
            let again = kit::refresh(view);
            vec![kit::nothing(if blank { title } else { "Nothing Found" }, if blank { first } else { empty }, &[again])]
        } else {
            kit::sections(rows)
        };
        let props = if kind == "gainers-and-losers" { json!({}) } else { kit::props(screen, hint, false) };
        (title.into(), kit::list(children, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "star" {
            return Ok(After::Redraw);
        }
        let (add, one) = (data["add"] == true, data["one"].clone());
        if add && kit::array(&screen["favorites"]).len() >= KEPT {
            return Err(Fault::titled("Too Many Favorites", "Remove one first: this list holds 100."));
        }
        screen["favorites"] = kit::change(ctx, STORE, Self::shelf(screen), move |old| {
            let key = if one["url"].is_string() { "url" } else { "id" };
            let mut all: Vec<Value> = kit::array(&old).iter().filter(|other| other[key] != one[key]).cloned().collect();
            if add {
                all.push(one);
            }
            json!(all)
        })
        .await?;
        Ok(After::Said(if add { "Added to favorites" } else { "Removed from favorites" }.into()))
    }

    /// The prices of favorites follow while they are on the screen.
    fn due(&self, screen: &Value) -> bool {
        screen["search"] == "remote" && kit::text(screen, "query").trim().is_empty() && !kit::array(&screen["favorites"]).is_empty()
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&DropsTab, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts() {
        for (amount, text) in [(1.5e12, "1.50 T"), (2.5e9, "2.50 B"), (1e6, "1000.00 K"), (999.0, "999.00"), (0.0, "0.00")] {
            assert_eq!(large(amount), text);
        }
        assert_eq!((price(&json!({"USD": "0.06371"})), price(&json!({"USD": "46867.4549"})), price(&Value::Null)), ("$ 0.06371 USD".into(), "$ 46,867.45 USD".into(), "N/A".into()));
    }

    #[test]
    fn addresses_lead_to_their_explorers() {
        let hosts = |text: &str| explorers(text).iter().map(|(_, url)| url.trim_start_matches("https://").split('/').next().unwrap_or_default().to_owned()).collect::<Vec<_>>();
        let (a40, a64) = (format!("0x{}", "aB".repeat(20)), "0f".repeat(32));
        assert_eq!((hosts(&a40).len(), hosts(&format!("0x{a64}")).len()), (16, 15));
        assert!(explorers(&a40).iter().any(|(_, url)| *url == format!("https://debank.com/profile/{a40}")));
        assert_eq!(hosts(&a64), ["www.blockchain.com"]);
        assert_eq!(hosts(&format!("bc1q{}", "0".repeat(38))), ["www.blockchain.com"]);
        // Without a zero or an l it could as well belong to Solana.
        assert_eq!(hosts(&format!("bc1q{}", "a".repeat(38))), ["www.blockchain.com", "solscan.io"]);
        assert_eq!(hosts(&format!("T{}", "z".repeat(33))), ["solscan.io", "tronscan.org"]);
        assert_eq!(hosts(&"9".repeat(44)), ["solscan.io"]);
        for bad in ["", "0x", "vitalik.eth", "0xПривет", &format!("{a40}/../x"), &format!("{a40}?x=1"), &"1".repeat(500)] {
            assert!(explorers(bad).is_empty(), "{bad}");
        }
    }

    #[test]
    fn the_busiest_spot_pairs() {
        let market = |id: u32, kind: &str, volume: &str| json!({"id": id, "type": kind, "volume24h": volume, "base": "BTC", "quote": "USDT", "price": {"USD": "1.5"}, "exchangeName": "X", "link": "https://x.example/a"});
        let answer = json!({"markets": {"content": [{"currencyId": 1, "name": "Bitcoin", "symbol": "BTC", "markets": [market(1, "SPOT", "5"), market(2, "PERPETUAL", "900"), market(3, "SPOT", "2500000"), market(4, "SPOT", "7"), market(5, "SPOT", "6"), market(6, "SPOT", "1")]}]}});
        let rows = busiest(&answer);
        assert_eq!(rows.iter().map(|row| row["pair"]["id"].as_u64().unwrap()).collect::<Vec<_>>(), [3, 4, 5, 1]);
        assert_eq!((kit::text(&rows[0], "section"), kit::text(&rows[0]["pair"], "volume"), kit::text(&rows[0]["pair"], "title")), ("Bitcoin (BTC)", "2.50 M", "BTCUSDT"));
        assert!(busiest(&json!([1])).is_empty());
    }

    #[test]
    fn pages_of_numbers() {
        let gas = gas_table(&json!([{"gas_type": "Base", "fast_usd": "1.234", "normal_usd": 1, "slow_usd": null}, {"gas_type": "a|b"}])).unwrap();
        assert!(gas.contains("| ETH Send | $1.23 | $1.00 | N/A |") && gas.contains("a\\|b"));
        assert_eq!((gas_table(&json!([])), gas_table(&json!({"detail": "x"})), macro_page(&json!([]))), (None, None, None));
        let page = macro_page(&json!({"btc_etf": {"inflow": "12.5", "date": "2026-12-24"}, "eth_etf": {"inflow": "-3"}, "gold": {"price": "4000.123", "change_1d": "-0.5"}})).unwrap();
        assert!(page.contains("**BTC ETF**: +$12.50 M ↑") && page.contains("**ETH ETF**: $-3.00 M ↓") && page.contains("**Gold**: $4000.12, -0.50% ↓") && page.contains("**Apple**: N/A, N/A"));
    }
}
