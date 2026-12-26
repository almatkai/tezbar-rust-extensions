//! Transactions: what moved in and out, in the words of a row and of the panel beside it.
use super::{
    api::{short, ALL},
    figures::{fiat, quantity, MINUS},
};
use crate::kit::{self, Fact};
use chrono::{DateTime, Local, NaiveDate};
use serde_json::{json, Value};
use url::Url;

/// An allowance close to the largest number there is has no limit in practice.
const UNLIMITED: f64 = 1e30;
const OPERATIONS: [(&str, &str, &str); 15] = [
    ("approve", "Approved", "🔒"),
    ("bid", "Bid", "🔨"),
    ("burn", "Burned", "🔥"),
    ("claim", "Claimed", "🎁"),
    ("delegate", "Delegated", "👥"),
    ("deploy", "Deployed", "🚀"),
    ("deposit", "Deposited", "📥"),
    ("execute", "Executed", "⚙️"),
    ("mint", "Minted", "✨"),
    ("receive", "Received", "⬇️"),
    ("revoke", "Revoked", "🔓"),
    ("revoke_delegation", "Revoked Delegation", "👤"),
    ("send", "Sent", "⬆️"),
    ("trade", "Traded", "🔄"),
    ("withdraw", "Withdrew", "📤"),
];

/// The first letter large: also for kinds of operations that are newer than this extension.
fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect::<String>().replace('_', " ")
}

pub fn title(entry: &Value) -> String {
    let kind = kit::text(entry, "kind");
    OPERATIONS.iter().find(|(id, _, _)| *id == kind).map_or_else(|| capital(kind), |(_, title, _)| (*title).to_owned())
}

pub fn sign(entry: &Value) -> Value {
    kit::icon(OPERATIONS.iter().find(|(id, _, _)| entry["kind"] == *id).map_or("⚪️", |(_, _, sign)| sign), "blue")
}

/// The movement of one thing in one direction.
#[derive(Clone)]
struct Flow {
    id: String,
    symbol: String,
    nft: bool,
    amount: f64,
    value: Option<f64>,
}

fn thing(part: &Value) -> Flow {
    let (token, nft) = (&part["fungible_info"], &part["nft_info"]);
    let amount = kit::number(&part["quantity"]["float"]).unwrap_or(0.0);
    let value = kit::number(&part["value"]);
    if nft.is_object() {
        return Flow { id: format!("{}:{}", kit::show(&nft["contract_address"]), kit::show(&nft["token_id"])), symbol: kit::show(&nft["name"]), nft: true, amount, value };
    }
    let id = Some(kit::show(&token["id"])).filter(|id| !id.is_empty()).unwrap_or_else(|| format!("{}:{}", kit::show(&token["symbol"]), kit::show(&token["name"])));
    Flow { id, symbol: kit::show(&token["symbol"]), nft: false, amount, value }
}

/// Transfers in one direction, one entry for each thing.
fn moved(transfers: &[Value], direction: &str) -> Vec<Value> {
    let mut flows: Vec<Flow> = vec![];
    for transfer in transfers.iter().filter(|transfer| transfer["direction"] == direction) {
        let flow = thing(transfer);
        match flows.iter_mut().find(|known| known.id == flow.id) {
            Some(known) => {
                known.amount += flow.amount;
                known.value = match (known.value, flow.value) {
                    (None, None) => None,
                    (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
                };
            }
            None => flows.push(flow),
        }
    }
    let sign = match direction {
        "in" => "+",
        "out" => MINUS,
        _ => "",
    };
    let line = |flow: &Flow| {
        let amount = if flow.nft && flow.amount == 1.0 { String::new() } else { format!("{} ", quantity(flow.amount)) };
        json!({"text": format!("{sign}{amount}{}", flow.symbol).trim_end(), "more": flow.value.map(fiat), "sign": sign})
    };
    flows.iter().take(50).map(line).collect()
}

/// Permissions given, or taken back. A permission for nothing takes back the one before it.
fn allowed(about: &Value, taken_back: bool) -> Vec<Value> {
    let tokens = kit::array(&about["approvals"]).iter().map(thing).filter(|flow| (flow.amount == 0.0) == taken_back).map(|flow| {
        let amount = if flow.amount == 0.0 { String::new() } else if flow.amount >= UNLIMITED { "Unlimited ".into() } else { format!("{} ", quantity(flow.amount)) };
        json!({"text": format!("{amount}{}", flow.symbol), "more": null, "sign": ""})
    });
    let collections = kit::array(&about["collection_approvals"]).iter().filter(|part| (part["cancelled"] == true) == taken_back).map(|part| {
        let name = Some(kit::show(&part["collection_info"]["name"])).filter(|name| !name.is_empty()).unwrap_or("Unknown Collection".into());
        let spender = Some(kit::text(part, "spender")).filter(|spender| !spender.is_empty()).map(|spender| format!("spender {}", short(spender, 6, 4)));
        json!({"text": format!("All {name}"), "more": spender, "sign": ""})
    });
    tokens.chain(collections).take(50).collect()
}

/// What the screens keep of a transaction.
pub fn read(entry: &Value) -> Option<Value> {
    let about = &entry["attributes"];
    let (hash, kind) = (kit::text(about, "hash"), kit::text(about, "operation_type"));
    if hash.is_empty() || kind.is_empty() {
        return None;
    }
    let transfers = kit::array(&about["transfers"]);
    // Whom a plain transfer went to or came from.
    let other = |direction: &str, party: &str, otherwise: &str| {
        let found = transfers.iter().find(|transfer| transfer["direction"] == direction).map(|transfer| kit::text(transfer, party)).filter(|address| !address.is_empty());
        found.unwrap_or(kit::text(about, otherwise)).to_owned()
    };
    let (label, party) = match kind {
        "send" => ("to", other("out", "recipient", "sent_to")),
        "receive" => ("from", other("in", "sender", "sent_from")),
        _ => ("", String::new()),
    };
    let fee = about["fee"].is_object().then(|| {
        let paid = &about["fee"];
        let amount = format!("{} {}", quantity(kit::number(&paid["quantity"]["float"]).unwrap_or(0.0)), kit::show(&paid["fungible_info"]["symbol"]));
        [Some(amount.trim().to_owned()), kit::number(&paid["value"]).map(fiat)].into_iter().flatten().collect::<Vec<_>>().join(" · ")
    });
    let app = &about["application_metadata"];
    let names = transfers.iter().chain(kit::array(&about["approvals"])).flat_map(|part| [kit::show(&part["fungible_info"]["name"]), kit::show(&part["nft_info"]["name"])]).take(40).collect::<Vec<_>>().join(" ");
    Some(json!({
        "id": kit::show(&entry["id"]), "hash": hash, "kind": kind, "status": kit::show(&about["status"]), "chain": kit::show(&entry["relationships"]["chain"]["data"]["id"]),
        "at": about["mined_at"].as_str().and_then(kit::moment), "block": about["mined_at_block"].as_u64().filter(|block| *block > 0), "nonce": about["nonce"].as_u64(),
        "from": kit::show(&about["sent_from"]), "to": kit::show(&about["sent_to"]), "fee": fee, "label": label, "party": party, "names": names,
        "app": kit::show(&app["name"]), "method": kit::show(&app["method"]["name"]),
        "in": moved(transfers, "in"), "out": moved(transfers, "out"), "self": moved(transfers, "self"), "granted": allowed(about, false), "revoked": allowed(about, true),
    }))
}

/// Text to search in.
pub fn words(entry: &Value) -> String {
    let flows = ["in", "out", "self", "granted", "revoked"].iter().flat_map(|part| kit::array(&entry[*part])).map(|flow| kit::text(flow, "text")).collect::<Vec<_>>().join(" ");
    format!("{} {} {} {} {} {} {flows}", title(entry), kit::text(entry, "kind"), kit::text(entry, "app"), kit::text(entry, "party"), kit::text(entry, "hash"), kit::text(entry, "names"))
}

fn joined(flow: &Value, open: &str, close: &str) -> String {
    match flow["more"].as_str() {
        Some(more) => format!("{}{open}{more}{close}", kit::text(flow, "text")),
        None => kit::text(flow, "text").to_owned(),
    }
}

/// The main side of a transaction and the other one: what came in first, except for a deposit.
/// Permissions stand in when nothing moved.
fn sides(entry: &Value) -> (&[Value], &[Value]) {
    let part = |name: &str| kit::array(&entry[name]);
    let (first, second) = if entry["kind"] == "deposit" { (part("out"), part("in")) } else { (part("in"), part("out")) };
    if !first.is_empty() && !second.is_empty() {
        return (first, second);
    }
    let main = [first, second, part("self"), part("granted")].into_iter().find(|side| !side.is_empty()).unwrap_or(part("revoked"));
    (main, &[])
}

fn brief(side: &[Value]) -> String {
    match side {
        [] => String::new(),
        [flow] => kit::text(flow, "text").to_owned(),
        [flow, ..] => format!("{}{} assets", kit::text(flow, "sign"), side.len()),
    }
}

/// The texts at the end of a row. Under the headline of its day a row shows the time, elsewhere
/// how long ago it was.
pub fn extras(entry: &Value, network: &str, by_day: bool, narrow: bool) -> Vec<String> {
    let (main, other) = sides(entry);
    let state = match kit::text(entry, "status") {
        "failed" => "Failed",
        "pending" => "Pending",
        _ => "",
    };
    if narrow {
        return vec![state.into(), brief(main)];
    }
    let second = match (main, other) {
        ([flow], []) => kit::text(flow, "more").to_owned(),
        _ => brief(other),
    };
    let second = if second.starts_with("spender") { String::new() } else { second };
    let time = match entry["at"].as_i64() {
        _ if state == "Pending" => state.into(),
        Some(at) if by_day => kit::local(at, "%-I:%M %p"),
        Some(at) => kit::distance(kit::now(), at),
        None => String::new(),
    };
    vec![if state == "Failed" { state.into() } else { String::new() }, brief(main), second, network.into(), time]
}

/// The headline of the day of a transaction.
pub fn day(at: Option<i64>, today: NaiveDate) -> String {
    let Some(date) = at.and_then(DateTime::from_timestamp_millis).map(|at| at.with_timezone(&Local).date_naive()) else { return "Pending".into() };
    match today.signed_duration_since(date).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => date.format("%b %-d, %Y").to_string(),
    }
}

/// Its page on a site for transactions of that network, or the history of the wallet at Zerion.
pub fn page(entry: &Value, chains: &Value, wallet: &str) -> (String, bool) {
    let made = chains[kit::text(entry, "chain")]["page"].as_str().map(|page| page.replace("{HASH}", kit::text(entry, "hash")));
    match made.filter(|url| url.starts_with("https://") && Url::parse(url).is_ok()) {
        Some(url) => (url, true),
        None => (format!("https://app.zerion.io/{wallet}/history"), false),
    }
}

/// The name of a network. Without one its id has to do.
pub fn network(chains: &Value, id: &str) -> String {
    if id == ALL {
        return "All Networks".into();
    }
    Some(kit::text(&chains[id], "name")).filter(|name| !name.is_empty()).map_or_else(|| capital(&id.replace('-', " ")), str::to_owned)
}

pub fn facts(entry: &Value, chains: &Value, wallet: &str) -> Vec<Fact> {
    let mut out = vec![Fact::Named(title(entry), capital(kit::text(entry, "status"))), Fact::Line];
    for (part, label) in [("in", "Received"), ("out", "Sent"), ("self", "Moved"), ("granted", "Approved"), ("revoked", "Revoked")] {
        out.extend(kit::array(&entry[part]).iter().map(|flow| Fact::Label(label, joined(flow, " · ", ""))));
    }
    if out.len() > 2 {
        out.push(Fact::Line);
    }
    let (app, method) = (kit::text(entry, "app"), kit::text(entry, "method"));
    let (url, known) = page(entry, chains, wallet);
    let host = Url::parse(&url).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or("Explorer".into());
    let when = match entry["at"].as_i64() {
        _ if entry["status"] == "pending" => "Pending".into(),
        Some(at) => kit::local(at, "%b %-d, %Y, %-I:%M %p"),
        None => "Unknown".into(),
    };
    let count = |name: &str| entry[name].as_u64().map(|number| number.to_string()).unwrap_or_default();
    out.extend([
        Fact::Label("Dapp", if method.is_empty() || app.is_empty() { app.into() } else { format!("{app} · {method}") }),
        Fact::Label("Chain", network(chains, kit::text(entry, "chain"))),
        Fact::Label("Fee", kit::text(entry, "fee").into()),
        Fact::Label("From", short(kit::text(entry, "from"), 6, 4)),
        Fact::Label("To", short(kit::text(entry, "to"), 6, 4)),
        Fact::Label("Date", when),
        Fact::Label("Block", count("block")),
        Fact::Label("Nonce", count("nonce")),
        Fact::Label("Hash", short(kit::text(entry, "hash"), 6, 4)),
        Fact::Link("Explorer", if known { host } else { "Zerion Web App".into() }, url),
    ]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transfer(symbol: &str, direction: &str, amount: f64, value: Value) -> Value {
        json!({"fungible_info": {"id": symbol, "symbol": symbol, "name": symbol}, "direction": direction, "quantity": {"float": amount}, "value": value, "sender": "0xaaaaaaaaaaaaaaaa", "recipient": "0xbbbbbbbbbbbbbbbb"})
    }

    fn entry(kind: &str, transfers: Vec<Value>, more: Value) -> Value {
        let mut about = json!({"operation_type": kind, "hash": "0xh", "status": "confirmed", "transfers": transfers, "approvals": [], "mined_at": "2026-01-05T10:00:00Z"});
        for (name, value) in more.as_object().unwrap() {
            about[name] = value.clone();
        }
        read(&json!({"id": "t", "attributes": about, "relationships": {"chain": {"data": {"id": "base"}}}})).unwrap()
    }

    #[test]
    fn a_trade_shows_both_sides() {
        let trade = entry("trade", vec![transfer("ETH", "out", 1.0, json!(3000)), transfer("USDC", "in", 1500.0, json!(1500)), transfer("USDC", "in", 1500.5, Value::Null)], json!({}));
        assert_eq!(extras(&trade, "Base", false, true), ["", "+3,000.5 USDC"]);
        assert_eq!(extras(&trade, "Base", true, false)[1..4], ["+3,000.5 USDC", "\u{2212}1 ETH", "Base"]);
        assert_eq!(trade["in"][0]["more"], "$1,500.00");
        assert!(words(&trade).contains("Traded") && words(&trade).contains("USDC"));
    }

    #[test]
    fn a_transfer_names_the_other_party() {
        let sent = entry("send", vec![transfer("ETH", "out", 0.5, json!(0.001))], json!({"status": "failed"}));
        assert_eq!((kit::text(&sent, "label"), kit::text(&sent, "party")), ("to", "0xbbbbbbbbbbbbbbbb"));
        assert_eq!(extras(&sent, "Base", true, false)[..3], ["Failed", "\u{2212}0.5 ETH", "<$0.01"]);
        let bare = entry("receive", vec![], json!({"sent_from": "0xcc"}));
        assert_eq!(kit::text(&bare, "party"), "0xcc");
    }

    #[test]
    fn permissions() {
        let some = |amount: f64| json!({"approvals": [{"fungible_info": {"symbol": "DAI"}, "quantity": {"float": amount}}]});
        assert_eq!(entry("approve", vec![], some(1e59))["granted"][0]["text"], "Unlimited DAI");
        assert_eq!(entry("approve", vec![], some(5.0))["granted"][0]["text"], "5 DAI");
        let back = entry("revoke", vec![], some(0.0));
        assert_eq!((brief(sides(&back).0), kit::array(&back["granted"]).len()), ("DAI".into(), 0));
        let all = entry("approve", vec![], json!({"collection_approvals": [{"collection_info": {"name": "Punks"}, "cancelled": false, "spender": "0x1234567890abcdef"}]}));
        assert_eq!(joined(&all["granted"][0], " (", ")"), "All Punks (spender 0x1234…cdef)");
        assert_eq!(extras(&all, "", false, false)[2], "");
    }

    #[test]
    fn days_and_pages() {
        let today = Local::now().date_naive();
        let now = kit::now();
        assert_eq!((day(None, today), day(Some(now), today)), ("Pending".into(), "Today".into()));
        assert!([", 1970", ", 1969"].iter().any(|year| day(Some(0), today).ends_with(year)));
        let sent = entry("send", vec![], json!({}));
        assert_eq!(page(&sent, &json!({"base": {"page": "https://basescan.org/tx/{HASH}"}}), "0x1"), ("https://basescan.org/tx/0xh".into(), true));
        assert_eq!(page(&sent, &json!({"base": {"page": "javascript:{HASH}"}}), "0x1"), ("https://app.zerion.io/0x1/history".into(), false));
        assert_eq!((network(&json!({"base": {"name": "Base"}}), "base"), network(&json!({}), "new-chain"), title(&json!({"kind": "wrap_it"}))), ("Base".into(), "New chain".into(), "Wrap it".into()));
        assert_eq!(read(&json!({"attributes": []})), None);
    }
}
