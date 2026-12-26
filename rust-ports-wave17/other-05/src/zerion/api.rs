//! What the extension asks of the Zerion API (https://developers.zerion.io), with a key of the
//! user, and of ensdata.net, which knows the ENS names of public addresses.
use super::moves;
use crate::kit::{self, Fault};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.zerion.io/v1/";
const NAMES: &str = "https://api.ensdata.net/";
pub const DASHBOARD: &str = "https://dashboard.zerion.io";
pub const ALL: &str = "all";
/// Positions drawn at most, after sorting by value.
const MOST_ROWS: usize = 2000;

#[derive(Clone)]
pub struct Zerion(String);

pub fn is_evm(text: &str) -> bool {
    text.strip_prefix("0x").is_some_and(|digits| digits.len() == 40 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub fn is_solana(text: &str) -> bool {
    (32..=44).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() && !b"0OIl".contains(&b))
}

/// Dotted words with letters at the end, so that "1.5" is no domain.
fn is_domain(text: &str) -> bool {
    let end = text.rsplit_once('.').map_or("", |(_, end)| end);
    let labels = text.split('.').all(|label| !label.is_empty() && !label.contains(|c: char| c.is_whitespace() || "/?#%\\".contains(c)));
    !text.starts_with("0x") && text.len() <= 253 && labels && end.len() >= 2 && end.bytes().all(|b| b.is_ascii_alphabetic())
}

/// The beginning and the end of an address.
pub fn short(address: &str, front: usize, back: usize) -> String {
    let letters: Vec<char> = address.chars().collect();
    if letters.len() <= front + back {
        return address.to_owned();
    }
    format!("{}…{}", letters[..front].iter().collect::<String>(), letters[letters.len() - back..].iter().collect::<String>())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Identity {
    pub address: String,
    pub name: String,
    pub picture: String,
}

impl Identity {
    pub fn json(&self) -> Value {
        json!({"address": self.address, "name": self.name, "picture": self.picture})
    }
}

/// The wallet behind an address or an ENS name. `None` when it is neither. A Solana address is
/// taken as it is: ensdata knows only Ethereum names.
pub async fn resolve(input: &str) -> Result<Option<Identity>, Fault> {
    static KNOWN: LazyLock<Mutex<HashMap<String, Identity>>> = LazyLock::new(Mutex::default);
    let input = input.trim();
    let plain = if is_evm(input) { Some(input.to_lowercase()) } else { is_solana(input).then(|| input.to_owned()) };
    let plain = plain.map(|address| Identity { address, ..Identity::default() });
    if !is_evm(input) && !is_domain(input) {
        return Ok(plain);
    }
    let key = input.to_lowercase();
    if let Some(known) = kit::lock(&KNOWN).get(&key) {
        return Ok(Some(known.clone()));
    }
    // The name is an extra for an address, but the whole answer for a domain.
    let reply = match web::Request::get(format!("{NAMES}{}", sdk::encode_component(input))).limit(256 * 1024).timeout(10).send().await {
        Ok(reply) if reply.ok() => reply,
        _ if plain.is_some() => return Ok(plain),
        Ok(reply) if matches!(reply.status, 400 | 404) => return Ok(None),
        Ok(reply) => return Err(kit::refused(reply.status, "The ENS name service")),
        Err(message) => return Err(message.into()),
    };
    let answer = reply.json().unwrap_or_default();
    let address = kit::text(&answer, "address");
    if !is_evm(address) {
        return Ok(plain);
    }
    let picture = ["avatar_small", "avatar_url", "avatar"].iter().map(|name| kit::text(&answer, name)).find(|url| !url.is_empty()).unwrap_or_default();
    let found = Identity { address: address.to_lowercase(), name: kit::show(&answer["ens"]), picture: picture.to_owned() };
    let mut known = kit::lock(&KNOWN);
    if known.len() > 500 {
        known.clear();
    }
    known.insert(key, found.clone());
    Ok(Some(found))
}

/// What a wallet is worth.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Portfolio {
    pub total: f64,
    pub absolute: f64,
    pub percent: f64,
    /// The networks it uses, the most valuable first.
    pub chains: Vec<String>,
}

impl Portfolio {
    fn read(answer: &Value) -> Option<Self> {
        let about = answer["data"]["attributes"].as_object()?;
        let number = |part: &str, name: &str| about.get(part).and_then(|part| kit::number(&part[name])).unwrap_or(0.0);
        let mut chains: Vec<(&String, f64)> = about.get("positions_distribution_by_chain").and_then(Value::as_object).into_iter().flatten().map(|(id, value)| (id, kit::number(value).unwrap_or(0.0))).collect();
        chains.sort_by(|a, b| b.1.total_cmp(&a.1));
        Some(Self { total: number("total", "positions"), absolute: number("changes", "absolute_1d"), percent: number("changes", "percent_1d"), chains: chains.into_iter().map(|(id, _)| id.clone()).collect() })
    }

    pub fn json(&self) -> Value {
        json!({"total": self.total, "absolute": self.absolute, "percent": self.percent})
    }
}

impl Zerion {
    pub fn open(preferences: &Value) -> Result<Self, Fault> {
        let payload = json!({"preferences": preferences});
        let key = kit::key(&payload, "apiKey").ok_or_else(|| Fault::setup("API Key Missing", "Create a free API key on dashboard.zerion.io and enter it in the extension settings.").link("Open Zerion Dashboard", DASHBOARD))?;
        Ok(Self(format!("Basic {}", STANDARD.encode(format!("{key}:")))))
    }

    /// `next` addresses come from the service: the key goes to its own host only.
    async fn get(&self, address: &str) -> Result<Value, Fault> {
        let url = if address.starts_with(API) { address.to_owned() } else if address.contains("://") { return Err(kit::unreadable("Zerion")) } else { format!("{API}{address}") };
        let reply = web::Request::get(url).header("Authorization", self.0.clone()).header("Accept", "application/json").limit(16 * 1024 * 1024).timeout(25).send().await?;
        match reply.status {
            401 => return Err(Fault { status: 401, ..Fault::setup("API Key Not Accepted", "Zerion did not accept the API key. Check it in the extension settings.").link("Open Zerion Dashboard", DASHBOARD) }),
            402 | 429 => return Err(Fault { status: reply.status, ..Fault::titled("Request Limit Reached", "Zerion limits how many requests your API key can make. See its usage on the dashboard.").link("Open Zerion Dashboard", DASHBOARD) }),
            _ => {}
        }
        if (400..500).contains(&reply.status) {
            let error = reply.json().unwrap_or_default()["errors"][0].clone();
            let said = ["title", "detail"].iter().map(|name| kit::show(&error[name])).filter(|text| !text.is_empty()).collect::<Vec<_>>().join(": ");
            if !said.is_empty() {
                return Err(Fault { status: reply.status, ..Fault::titled("Request Refused", format!("Zerion answered: {}", ui::clean_line(&said, 400))) });
            }
        }
        kit::judge(&reply, "Zerion")
    }

    async fn rows(&self, address: &str) -> Result<(Vec<Value>, Option<String>), Fault> {
        let mut answer = self.get(address).await?;
        let next = answer["links"]["next"].as_str().filter(|next| !next.is_empty()).map(str::to_owned);
        let rows = answer.get_mut("data").and_then(Value::as_array_mut).map(std::mem::take).ok_or_else(|| kit::unreadable("Zerion"))?;
        Ok((rows, next))
    }

    pub async fn portfolio(&self, address: &str) -> Result<Portfolio, Fault> {
        let answer = self.get(&format!("wallets/{address}/portfolio?currency=usd&filter[positions]=no_filter")).await;
        let answer = match answer {
            // The filter exists only for Ethereum addresses.
            Err(fault) if fault.status == 400 && !is_evm(address) => self.get(&format!("wallets/{address}/portfolio?currency=usd")).await?,
            other => other?,
        };
        Portfolio::read(&answer).ok_or_else(|| kit::unreadable("Zerion"))
    }

    /// Everything the wallet holds, as rows of the screen: grouped by the app that holds it.
    pub async fn positions(&self, address: &str, chain: &str) -> Result<Vec<Value>, Fault> {
        let wide = if is_evm(address) { "&filter[positions]=no_filter" } else { "" };
        let (mut all, mut next) = self.rows(&format!("wallets/{address}/positions/?currency=usd{wide}&sort=-value{}", on(chain))).await?;
        let mut seen = vec![];
        while let Some(address) = next.take() {
            if seen.contains(&address) || seen.len() >= 50 {
                return Err(Fault::titled("Unreadable Answer", "Zerion did not stop sending pages of positions. Try again later."));
            }
            let (more, after) = self.rows(&address).await?;
            all.extend(more);
            seen.push(address);
            next = after;
        }
        Ok(groups(&all, chain))
    }

    /// Transactions, newest first: from the start, or from a `next` address of the answer before.
    pub async fn moves(&self, address: &str, chain: &str, size: u32, next: Option<&str>) -> Result<(Vec<Value>, Option<String>), Fault> {
        let first = format!("wallets/{address}/transactions/?currency=usd&filter[trash]=only_non_trash&page[size]={size}{}", on(chain));
        let (rows, next) = self.rows(next.unwrap_or(&first)).await?;
        Ok((rows.iter().filter_map(moves::read).collect(), next))
    }

    /// The names, icons and transaction pages of all networks, by id. They hardly ever change.
    pub async fn chains(&self) -> Result<Value, Fault> {
        static KNOWN: Mutex<Option<(i64, Value)>> = Mutex::new(None);
        if let Some((_, chains)) = kit::lock(&KNOWN).as_ref().filter(|(at, _)| (0..86_400_000).contains(&(kit::now() - at))) {
            return Ok(chains.clone());
        }
        let (rows, _) = self.rows("chains/").await?;
        let mut chains = json!({});
        for row in rows.iter().take(2000) {
            let about = &row["attributes"];
            chains[kit::show(&row["id"])] = json!({"name": kit::show(&about["name"]), "page": about["explorer"]["tx_url_format"]});
        }
        *kit::lock(&KNOWN) = Some((kit::now(), chains.clone()));
        Ok(chains)
    }

    /// (seconds, dollars) of a wallet or of a token.
    pub async fn chart(&self, whose: &str, period: &str) -> Result<Vec<(i64, f64)>, Fault> {
        let answer = self.get(&format!("{whose}/charts/{period}?currency=usd")).await?;
        let points = answer["data"]["attributes"]["points"].as_array().ok_or_else(|| kit::unreadable("Zerion"))?;
        let mut out: Vec<(i64, f64)> = points.iter().filter_map(|point| Some((point[0].as_i64()?, kit::number(&point[1])?))).collect();
        out.dedup_by_key(|(at, _)| *at);
        Ok(out)
    }

    pub async fn tokens(&self, query: &str) -> Result<Vec<Value>, Fault> {
        let (rows, _) = self.rows(&format!("fungibles/?currency=usd&filter[search_query]={}&sort=-market_data.market_cap&page[size]=6", sdk::encode_component(query))).await?;
        let read = |row: &Value| {
            let about = &row["attributes"];
            json!({
                "id": kit::show(&row["id"]), "name": kit::show(&about["name"]), "symbol": kit::show(&about["symbol"]), "icon": kit::text(&about["icon"], "url"),
                "price": kit::number(&about["market_data"]["price"]), "percent": kit::number(&about["market_data"]["changes"]["percent_1d"]),
            })
        };
        Ok(rows.iter().map(read).collect())
    }

    pub async fn market(&self, token: &str) -> Result<Value, Fault> {
        let answer = self.get(&format!("fungibles/{}?currency=usd", sdk::encode_component(token))).await?;
        let about = &answer["data"]["attributes"];
        if !about.is_object() {
            return Err(kit::unreadable("Zerion"));
        }
        let market = &about["market_data"];
        let places: Vec<f64> = kit::array(&about["implementations"]).iter().filter_map(|place| kit::number(&place["market_data"]["trading_volumes"]["volume_1d"])).collect();
        let volume = kit::number(&market["trading_volumes"]["volume_1d"]).or_else(|| (!places.is_empty()).then(|| places.iter().sum()));
        let changes: Vec<Value> = [("1D", "percent_1d"), ("30D", "percent_30d"), ("90D", "percent_90d"), ("1Y", "percent_365d")].iter().filter_map(|(label, name)| Some(json!([label, kit::number(&market["changes"][name])?]))).collect();
        let link = |link: &Value| {
            let name = ["name", "type"].iter().map(|part| kit::show(&link[part])).find(|name| !name.is_empty()).unwrap_or("Link".into());
            json!([name, link["url"]])
        };
        let links: Vec<Value> = kit::array(&about["external_links"]).iter().filter(|link| link["url"].is_string()).take(20).map(link).collect();
        Ok(json!({
            "price": kit::number(&market["price"]), "percent": kit::number(&market["changes"]["percent_1d"]), "cap": kit::number(&market["market_cap"]), "diluted": kit::number(&market["fully_diluted_valuation"]),
            "volume": volume, "circulating": kit::number(&market["circulating_supply"]), "supply": kit::number(&market["total_supply"]), "changes": changes, "links": links,
        }))
    }

    /// Gains of a wallet with one token, everywhere or in one `place` ("network:contract").
    pub async fn gains(&self, address: &str, token: &str, place: Option<&str>) -> Result<Value, Fault> {
        let (filter, key) = place.map_or(("fungible_ids", token), |place| ("fungible_implementations", place));
        let answer = self.get(&format!("wallets/{address}/pnl?currency=usd&filter[{filter}]={}", sdk::encode_component(key))).await?;
        let about = &answer["data"]["attributes"];
        let own = ["by_id", "by_implementation"].iter().map(|kind| &about["breakdown"][kind][key]).find(|part| part.is_object());
        let stats = own.unwrap_or(about);
        let number = |name: &str| kit::number(&stats[name]);
        let Some(total) = number("total_gain") else { return Err(kit::unreadable("Zerion")) };
        let invested = number("total_invested").unwrap_or(0.0);
        Ok(json!({
            "total": total, "percent": if invested > 0.0 { number("relative_total_gain_percentage") } else { None }, "realized": number("realized_gain"), "unrealized": number("unrealized_gain"),
            "invested": invested, "net": number("net_invested"), "bought": own.and_then(|own| kit::number(&own["average_buy_price"])).filter(|price| *price > 0.0),
        }))
    }
}

/// The filter for one network.
fn on(chain: &str) -> String {
    if chain.is_empty() || chain == ALL { String::new() } else { format!("&filter[chain_ids]={}", sdk::encode_component(chain)) }
}

/// Debts count against a group.
fn worth(row: &Value) -> f64 {
    let value = row["value"].as_f64().unwrap_or(0.0);
    if row["kind"] == "loan" { -value } else { value }
}

fn row(position: &Value, chain: &str) -> Option<Value> {
    let (about, related) = (&position["attributes"], &position["relationships"]);
    let info = &about["fungible_info"];
    let token = kit::show(&related["fungible"]["data"]["id"]);
    // Where the token lives on the chosen network; coins of the network itself have no contract.
    let place = kit::array(&info["implementations"]).iter().find(|place| place["chain_id"] == chain).map(|place| format!("{chain}:{}", kit::text(place, "address")));
    let network = kit::show(&related["chain"]["data"]["id"]);
    (!token.is_empty()).then(|| {
        json!({
            "app": Some(kit::show(&related["dapp"]["data"]["id"])).filter(|app| !app.is_empty()).unwrap_or("wallet".into()), "id": kit::show(&position["id"]), "token": token,
            "name": kit::show(&info["name"]), "symbol": kit::show(&info["symbol"]), "icon": kit::text(&info["icon"], "url"), "kind": about["position_type"].as_str().unwrap_or("wallet"),
            "quantity": kit::number(&about["quantity"]["float"]).unwrap_or(0.0), "value": kit::number(&about["value"]), "price": kit::number(&about["price"]),
            "percent": kit::number(&about["changes"]["percent_1d"]).unwrap_or(0.0), "chains": [network], "place": place,
        })
    })
}

/// The same token on several networks is one row of the wallet itself.
fn merge(rows: Vec<Value>) -> Vec<Value> {
    let mut known: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<Value> = vec![];
    for mut row in rows {
        let sign = if row["kind"] == "loan" { -1.0 } else { 1.0 };
        let (value, quantity) = (worth(&row), sign * row["quantity"].as_f64().unwrap_or(0.0));
        match known.get(kit::text(&row, "token")).and_then(|at| out.get_mut(*at)) {
            Some(same) => {
                same["value"] = json!(same["value"].as_f64().unwrap_or(0.0) + value);
                same["quantity"] = json!(same["quantity"].as_f64().unwrap_or(0.0) + quantity);
                let new = &row["chains"][0];
                if let Some(chains) = same["chains"].as_array_mut().filter(|chains| !chains.contains(new)) {
                    chains.push(new.clone());
                }
            }
            None => {
                known.insert(kit::text(&row, "token").to_owned(), out.len());
                (row["value"], row["quantity"], row["kind"], row["id"]) = (json!(value), json!(quantity), json!("wallet"), row["token"].clone());
                out.push(row);
            }
        }
    }
    out
}

/// Rows with their headline: the groups by value, and the rows in a group by value.
fn groups(positions: &[Value], chain: &str) -> Vec<Value> {
    let mut apps: Vec<(String, Vec<Value>)> = vec![];
    let mut known: HashMap<String, usize> = HashMap::new();
    for row in positions.iter().filter_map(|position| row(position, chain)) {
        let app = kit::text(&row, "app").to_owned();
        let at = *known.entry(app.clone()).or_insert(apps.len());
        if at == apps.len() {
            apps.push((app, vec![]));
        }
        apps[at].1.push(row);
    }
    let mut apps: Vec<(f64, String, Vec<Value>)> = apps.into_iter().map(|(app, rows)| (rows.iter().map(worth).sum(), app, rows)).collect();
    apps.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out = vec![];
    for (total, app, rows) in apps {
        let mut rows = if app == "wallet" { merge(rows) } else { rows };
        rows.sort_by(|a, b| b["value"].as_f64().unwrap_or(0.0).total_cmp(&a["value"].as_f64().unwrap_or(0.0)));
        let mut letters = app.chars();
        let title: String = letters.next().into_iter().flat_map(char::to_uppercase).chain(letters.flat_map(char::to_lowercase)).collect();
        for mut row in rows {
            row["part"] = json!(format!("{title} · ${total:.2}"));
            out.push(row);
        }
    }
    out.truncate(MOST_ROWS);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const WALLET: &str = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045";

    #[test]
    fn addresses_and_names() {
        assert!(is_evm(WALLET) && !is_evm(&WALLET[..41]) && !is_evm("0xzz") && !is_solana(WALLET));
        assert!(is_solana("9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM") && !is_solana("0OIl9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdL"));
        for (text, domain) in [("vitalik.eth", true), ("a.b.xyz", true), ("vitalik", false), ("1.5", false), ("a..eth", false), ("a b.eth", false), ("../x.eth", false), ("0x1.eth", false), (".eth", false)] {
            assert_eq!(is_domain(text), domain, "{text}");
        }
        assert_eq!((short(WALLET, 5, 6), short("abc", 5, 6)), ("0xd8d…A96045".into(), "abc".into()));
    }

    fn position(id: &str, token: &str, chain: &str, app: Option<&str>, kind: &str, value: f64) -> Value {
        let mut position = json!({
            "id": id, "attributes": {"position_type": kind, "value": value, "price": 1.0, "quantity": {"float": value}, "changes": null,
                "fungible_info": {"name": token, "symbol": token, "icon": null, "implementations": [{"chain_id": "base", "address": null}]}},
            "relationships": {"chain": {"data": {"id": chain}}, "fungible": {"data": {"id": token}}},
        });
        if let Some(app) = app {
            position["relationships"]["dapp"] = json!({"data": {"id": app}});
        }
        position
    }

    #[test]
    fn positions_are_grouped() {
        let all = [
            position("1", "eth", "ethereum", None, "wallet", 100.0),
            position("2", "usdc", "base", None, "wallet", 150.0),
            position("3", "eth", "base", None, "wallet", 200.0),
            position("4", "eth", "ethereum", Some("aave"), "deposit", 1000.0),
            position("5", "usdc", "ethereum", Some("aave"), "loan", 900.0),
            json!({"id": "6"}),
        ];
        let rows = groups(&all, "base");
        let brief: Vec<_> = rows.iter().map(|row| (kit::text(row, "part"), kit::text(row, "id"), row["value"].as_f64().unwrap())).collect();
        assert_eq!(brief, [("Wallet · $450.00", "eth", 300.0), ("Wallet · $450.00", "usdc", 150.0), ("Aave · $100.00", "4", 1000.0), ("Aave · $100.00", "5", 900.0)]);
        assert_eq!((&rows[0]["chains"], &rows[0]["place"]), (&json!(["ethereum", "base"]), &json!("base:")));
        assert!(groups(&[], ALL).is_empty() && on(ALL).is_empty());
    }

    #[test]
    fn portfolios() {
        let answer = json!({"data": {"attributes": {"total": {"positions": 12.5}, "changes": {"absolute_1d": -1, "percent_1d": -7.4}, "positions_distribution_by_chain": {"base": 2, "ethereum": 10.5}}}});
        assert_eq!(Portfolio::read(&answer).unwrap(), Portfolio { total: 12.5, absolute: -1.0, percent: -7.4, chains: vec!["ethereum".into(), "base".into()] });
        assert_eq!(Portfolio::read(&json!([])), None);
        assert!(Zerion::open(&json!({})).is_err_and(|fault| fault.settings));
    }
}
