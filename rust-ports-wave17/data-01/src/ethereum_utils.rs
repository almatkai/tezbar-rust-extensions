//! Tools for work with Ethereum and compatible chains.
mod abi;
mod ens;

use crate::{
    cache,
    kit::{self, text, After, App, Fact, Fault, Page, Row, View},
};
use abi::{Entry, Kind};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const EXPLORERS: [(&str, &str); 6] = [
    ("Etherscan", "https://etherscan.io"), ("Blastscan", "https://blastscan.io"), ("Basescan", "https://basescan.org"),
    ("Optimism", "https://optimistic.etherscan.io"), ("ArbiScan", "https://arbiscan.io"), ("BscScan", "https://bscscan.com"),
];
const ABI_LIMIT: usize = 500_000;
const DATA_LIMIT: usize = 500_000;

// ---------------------------------------------------------------- units

const UNITS: [(&str, i64); 5] = [("wei", 0), ("ether", 18), ("gwei", 9), ("mwei", 6), ("kwei", 3)];
/// Longer endings come before those they contain.
const ENDINGS: [(&str, i64); 6] = [("kwei", 3), ("mwei", 6), ("gwei", 9), ("wei", 0), ("ether", 18), ("eth", 18)];

/// An exact amount: `digits` times ten to the `power`, in wei.
#[derive(Debug)]
struct Amount {
    minus: bool,
    digits: String,
    power: i64,
    /// The unit it was written in.
    unit: i64,
}

impl Amount {
    fn parse(raw: &str) -> Option<Self> {
        let raw = raw.chars().filter(|c| !c.is_whitespace() && !matches!(c, ',' | '_')).collect::<String>().to_lowercase();
        if raw.len() > 300 {
            return None;
        }
        let (number, unit) = ENDINGS.iter().find_map(|(ending, unit)| Some((raw.strip_suffix(ending)?, *unit))).unwrap_or((&raw, 18));
        let (number, power) = match number.split_once('e') {
            Some((number, power)) => (number, power.parse::<i64>().ok().filter(|power| (-100..=100).contains(power))?),
            None => (number, 0),
        };
        let (minus, number) = number.strip_prefix('-').map_or((false, number), |number| (true, number));
        let (whole, part) = number.split_once('.').unwrap_or((number, ""));
        let digits = format!("{whole}{part}");
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let part = i64::try_from(part.len()).ok()?;
        let digits = digits.trim_start_matches('0');
        Some(Self { minus: minus && !digits.is_empty(), digits: digits.into(), power: unit + power - part, unit })
    }

    /// The amount in a unit of ten to the `unit` wei, without rounding.
    fn show(&self, unit: i64) -> String {
        if self.digits.is_empty() {
            return "0".into();
        }
        let shift = self.power - unit;
        let places = usize::try_from(shift.unsigned_abs()).unwrap_or(0);
        let mut digits = self.digits.clone();
        if shift >= 0 {
            digits += &"0".repeat(places);
        } else {
            digits = "0".repeat((places + 1).saturating_sub(digits.len())) + &digits;
            digits.insert(digits.len() - places, '.');
            digits.truncate(digits.trim_end_matches('0').trim_end_matches('.').len());
        }
        if self.minus { format!("-{digits}") } else { digits }
    }
}

/// A comma between thousands, before the decimal point only.
fn grouped(number: &str) -> String {
    let (whole, part) = number.split_once('.').map_or((number, None), |(whole, part)| (whole, Some(part)));
    let (sign, whole) = whole.strip_prefix('-').map_or(("", whole), |whole| ("-", whole));
    let mut out = String::from(sign);
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    part.map_or(out.clone(), |part| format!("{out}.{part}"))
}

// ---------------------------------------------------------------- registries

/// The digits of a hash that name its file in the registry.
fn digest(raw: &str, event: bool) -> Result<String, String> {
    let raw = raw.trim().to_lowercase();
    let digits = raw.strip_prefix("0x").unwrap_or(&raw);
    let hex = digits.bytes().all(|b| b.is_ascii_hexdigit());
    // Whole call data begins with the hash of the function.
    match (event, digits.get(..if event { 64 } else { 8 })) {
        (true, Some(hash)) if hex && digits.len() == 64 => Ok(hash.into()),
        (false, Some(hash)) if hex => Ok(hash.into()),
        (true, _) => Err("Enter the 64 hexadecimal digits of a topic".into()),
        (false, _) => Err("Enter at least the first 8 hexadecimal digits of the call data".into()),
    }
}

async fn signatures(hash: &str, event: bool) -> Result<Vec<String>, Fault> {
    let base = if event { "https://raw.githubusercontent.com/wmitsuda/topic0/main/signatures" } else { "https://raw.githubusercontent.com/ethereum-lists/4bytes/master/signatures" };
    let reply = kit::read(|| Request::get(format!("{base}/{hash}")).limit(200_000)).await?;
    if reply.status == 404 {
        return Err(Fault::titled("Nothing Found", "The public registry does not know this hash."));
    }
    if !reply.ok() {
        kit::judge(reply, "The registry on GitHub")?;
        return Err(Fault::titled("No Answer", "The registry on GitHub sent no answer. Try again later."));
    }
    let found: Vec<String> = reply.text().split([';', '\n']).map(|one| ui::clean_line(one, 1000)).filter(|one| !one.is_empty()).take(kit::ROWS).collect();
    if found.is_empty() { Err(Fault::titled("Nothing Found", "The public registry has no signature for this hash.")) } else { Ok(found) }
}

/// What the list and the details need of a chain.
fn chain(raw: &Value) -> Option<Value> {
    let id = raw["chainId"].as_u64()?;
    let line = |value: &Value| ui::clean_line(value.as_str().unwrap_or_default(), 200);
    let servers: Vec<String> = kit::array(&raw["rpc"]).iter().map(line).filter(|url| !url.is_empty() && !url.contains("${")).take(12).collect();
    Some(json!({
        "id": id, "name": line(&raw["name"]), "chain": line(&raw["chain"]), "short": line(&raw["shortName"]), "home": line(&raw["infoURL"]),
        "coin": line(&raw["nativeCurrency"]["name"]), "symbol": line(&raw["nativeCurrency"]["symbol"]), "decimals": raw["nativeCurrency"]["decimals"].as_u64(),
        "explorer": line(&raw["explorers"][0]["url"]), "status": line(&raw["status"]), "rpc": servers,
    }))
}

async fn chains() -> Result<Value, Fault> {
    let answer = kit::judge(kit::read(|| Request::get("https://chainid.network/chains.json").timeout(15)).await?, "The chain list")?;
    let found: Vec<Value> = kit::array(&answer).iter().filter_map(chain).collect();
    if found.is_empty() { Err(Fault::titled("No Chains", "The chain list came back empty. Try again later.")) } else { Ok(Value::Array(found)) }
}

/// The chains that fit the query; one with exactly this number comes first.
fn wanted<'a>(all: &'a [Value], query: &str) -> Vec<&'a Value> {
    let mut found: Vec<&Value> = all.iter().filter(|chain| kit::matches(query, &[text(chain, "name"), text(chain, "chain"), text(chain, "short"), &kit::id(&chain["id"])])).collect();
    found.sort_by_key(|chain| kit::id(&chain["id"]) != query.trim());
    found
}

// ---------------------------------------------------------------- ABI forms

/// The field with the mistake, and what is wrong.
type Wrong = (String, String);

fn wrong(field: &str, message: impl Into<String>) -> Wrong {
    (field.into(), message.into())
}

fn entries(values: &Value) -> Result<Vec<Entry>, Wrong> {
    let raw = text(values, "abi");
    if raw.trim().is_empty() {
        return Err(wrong("abi", "Paste the ABI of the contract"));
    }
    if raw.len() > ABI_LIMIT {
        return Err(wrong("abi", "This ABI is too long"));
    }
    abi::read(raw).map_err(|error| wrong("abi", error))
}

fn bytes(values: &Value, field: &str) -> Result<Vec<u8>, Wrong> {
    let raw = text(values, field);
    if raw.len() > DATA_LIMIT {
        return Err(wrong(field, "This is too long"));
    }
    abi::unhex(raw).ok_or_else(|| wrong(field, "Enter hexadecimal digits, two for each byte"))
}

/// Rows of the result screen: name, type and value.
fn results(title: String, fields: &[(String, String)], values: Vec<String>) -> Value {
    let rows: Vec<Value> = fields.iter().zip(values).map(|((name, kind), value)| json!([name, kind, value])).collect();
    json!({"kind": "result", "title": title, "rows": rows})
}

fn named(entry: &Entry) -> Vec<(String, String)> {
    entry.inputs.iter().enumerate().map(|(index, field)| (if field.name.is_empty() { format!("#{}", index + 1) } else { field.name.clone() }, field.kind.name())).collect()
}

fn decode(values: &Value) -> Result<Value, Wrong> {
    let entries = entries(values)?;
    let data = bytes(values, "data")?;
    let of = |kind: &str| entries.iter().filter(|entry| entry.kind == kind).collect::<Vec<_>>();
    let plain = |entry: &Entry, data: &[u8], title: String| {
        let kinds: Vec<&Kind> = entry.inputs.iter().map(|field| &field.kind).collect();
        Ok(results(title, &named(entry), abi::decode_all(&kinds, data).map_err(|error| wrong("data", error))?))
    };
    match text(values, "type") {
        "constructor" => {
            let entry = of("constructor").into_iter().next().ok_or_else(|| wrong("abi", "This ABI has no constructor"))?;
            plain(entry, &data, "Constructor".into())
        }
        "event" => event(&of("event"), values, &data),
        _ => {
            let (selector, data) = data.split_at_checked(4).ok_or_else(|| wrong("data", "The data needs at least the 4 bytes that name the function"))?;
            let calls = of("function").into_iter().chain(of("error"));
            let entry = calls.into_iter().find(|entry| abi::keccak(entry.signature().as_bytes()).starts_with(selector));
            let entry = entry.ok_or_else(|| wrong("data", format!("This ABI has no function with the hash {}", abi::hex(selector))))?;
            plain(entry, data, entry.signature())
        }
    }
}

fn event(events: &[&Entry], values: &Value, data: &[u8]) -> Result<Value, Wrong> {
    let mut topics = vec![];
    for index in 0..4 {
        let field = format!("topic{index}");
        if text(values, &field).trim().is_empty() {
            break;
        }
        let topic = bytes(values, &field)?;
        if topic.len() != 32 {
            return Err(wrong(&field, "A topic has 64 hexadecimal digits"));
        }
        topics.push(topic);
    }
    let first = topics.first().ok_or_else(|| wrong("topic0", "Enter the first topic, which names the event"))?;
    let entry = events.iter().find(|entry| !entry.anonymous && abi::keccak(entry.signature().as_bytes())[..] == first[..]);
    let entry = entry.ok_or_else(|| wrong("topic0", "This ABI has no event with this topic"))?;
    let expected = entry.inputs.iter().filter(|field| field.indexed).count();
    if expected != topics.len() - 1 {
        return Err(wrong(&format!("topic{}", topics.len().min(expected + 1).min(3)), format!("This event has {expected} more topics, not {}", topics.len() - 1)));
    }
    let kinds: Vec<&Kind> = entry.inputs.iter().filter(|field| !field.indexed).map(|field| &field.kind).collect();
    let mut kept = abi::decode_all(&kinds, data).map_err(|error| wrong("data", error))?.into_iter();
    let mut topics = topics.iter().enumerate().skip(1);
    let mut shown = vec![];
    for field in &entry.inputs {
        shown.push(if !field.indexed {
            kept.next().unwrap_or_default()
        } else {
            let (index, topic) = topics.next().ok_or_else(|| wrong("topic0", "A topic is missing"))?;
            // Only the hash of such a value is kept on the chain.
            if field.kind.hashed() { format!("{} (hash)", abi::hex(topic)) } else { abi::decode_all(&[&field.kind], topic).map_err(|error| wrong(&format!("topic{index}"), error))?.concat() }
        });
    }
    Ok(results(entry.signature(), &named(entry), shown))
}

/// The entries that can be encoded.
fn choices(entries: &[Entry]) -> Vec<&Entry> {
    entries.iter().filter(|entry| matches!(entry.kind.as_str(), "function" | "constructor" | "event" | "error")).take(1000).collect()
}

fn label(entry: &Entry) -> String {
    match entry.kind.as_str() {
        "constructor" => format!("constructor{}", entry.signature()),
        "function" => entry.signature(),
        kind => format!("{kind} {}", entry.signature()),
    }
}

/// The inputs that belong into the data; an event keeps the indexed ones elsewhere.
fn asked(entry: &Entry) -> Vec<&abi::Field> {
    entry.inputs.iter().filter(|field| entry.kind != "event" || !field.indexed).take(kit::ROWS).collect()
}

fn argument(screen: &Value, item: usize, index: usize) -> String {
    // New ids for another ABI or entry, so that nothing typed for the last one stays.
    format!("arg{}_{item}_{index}", screen["round"].as_u64().unwrap_or(0))
}

fn item(screen: &Value) -> usize {
    screen["item"].as_u64().and_then(|item| usize::try_from(item).ok()).unwrap_or(0)
}

fn encode(screen: &Value, values: &Value) -> Result<Value, Wrong> {
    let entries = entries(values)?;
    let item = item(screen);
    let choices = choices(&entries);
    let entry = choices.get(item).ok_or_else(|| wrong("abi", "This ABI has nothing that can be encoded"))?;
    let fields = asked(entry);
    if fields.len() == kit::ROWS {
        return Err(wrong("abi", "This entry has too many inputs"));
    }
    let given: Vec<Value> = fields.iter().enumerate().map(|(index, _)| json!(text(values, &argument(screen, item, index)))).collect();
    for (index, (field, value)) in fields.iter().zip(&given).enumerate() {
        if value.as_str().is_some_and(|value| value.len() > DATA_LIMIT) {
            return Err(wrong(&argument(screen, item, index), "This value is too long"));
        }
        abi::encode_all(&[(&field.kind, value)]).map_err(|error| wrong(&argument(screen, item, index), format!("{}: {error}", field.kind.name())))?;
    }
    let pairs: Vec<(&Kind, &Value)> = fields.iter().map(|field| &field.kind).zip(&given).collect();
    let data = abi::encode_all(&pairs).map_err(|error| wrong("abi", error))?;
    let hash = abi::keccak(entry.signature().as_bytes());
    let row = |title: &str, value: String| (title.to_owned(), value);
    let rows = match entry.kind.as_str() {
        "constructor" => vec![row("Constructor Data", abi::hex(&data))],
        "event" => vec![row("Event Data", abi::hex(&data)), row("First Topic", abi::hex(&hash))],
        _ => {
            let selector = hash.get(..4).unwrap_or_default();
            vec![row("Call Data", abi::hex(&[selector, &data].concat())), row("Function Hash", abi::hex(selector))]
        }
    };
    Ok(json!({"kind": "result", "title": label(entry), "rows": rows.iter().map(|(title, value)| json!([title, "hex", value])).collect::<Vec<_>>()}))
}

// ---------------------------------------------------------------- screens

struct Tools<'a>(&'a str);

impl Tools<'_> {
    /// What the user selected elsewhere, when it fits the command.
    async fn selected(&self, ctx: &ExtensionContext) -> String {
        let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await.unwrap_or_default();
        let raw = ui::clean_line(reply.as_str().unwrap_or(text(&reply, "text")), 300);
        let bare: String = raw.chars().filter(|c| !c.is_whitespace() && *c != ',').collect();
        let fits = if self.0 == "etherscan" { bare.starts_with("0x") } else { Amount::parse(&raw).is_some() };
        if fits { bare } else { String::new() }
    }

    fn units(&self, screen: &Value, view: &mut View) -> Page {
        let query = text(screen, "query");
        let rows = match Amount::parse(query) {
            Some(amount) => {
                let part = amount.show(0).contains('.');
                let units = UNITS.iter().filter(|(_, unit)| *unit != amount.unit);
                units
                    .map(|(name, unit)| {
                        let exact = amount.show(*unit);
                        let accessories = if part && *unit == 0 { vec![kit::tag("Less than one wei is lost", "orange")] } else { vec![] };
                        Row { id: name, title: &grouped(&exact), subtitle: name, accessories, actions: vec![kit::copy(view, "Copy Amount", &exact, "Amount Copied"), view.action("Paste Amount", "paste", exact.as_str())], ..Row::default() }.build()
                    })
                    .collect()
            }
            None if query.is_empty() => vec![ui::empty("List.EmptyView", "Type an Amount", "Examples: 1.5, 20 gwei, 1e18 wei. Without a unit it is ether.", &[])],
            None => vec![ui::empty("List.EmptyView", "Not an Amount", "Type a number, and a unit if it is not ether: wei, kwei, mwei, gwei or ether.", &[])],
        };
        Page::new("Convert Decimal Units", server(screen, rows, "Amount and unit"))
    }

    fn chains(&self, screen: &Value, view: &mut View) -> Page {
        let refresh = kit::refresh(view);
        let mut rows: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .map(|chain| {
                let id = kit::id(&chain["id"]);
                let mut actions = vec![view.action("Show Details", "push", json!({"kind": "chain", "chain": chain}))];
                actions.extend(chain_actions(chain, view));
                actions.push(refresh.clone());
                let mut accessories = vec![];
                if text(chain, "status") == "deprecated" {
                    accessories.push(kit::tag("Deprecated", "red"));
                }
                accessories.push(kit::note(id.as_str()));
                Row { id: &id, title: text(chain, "name"), subtitle: text(chain, "symbol"), accessories, actions, ..Row::default() }.build()
            })
            .collect();
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No Such Chain", "Search by name, coin or chain number.", &[refresh]));
        }
        let mut root = server(screen, rows, "Name, coin or chain number");
        root["props"]["pagination"] = json!({"hasMore": screen["left"] == true});
        Page::new("Search Chains", root)
    }

    fn records(&self, screen: &Value, view: &mut View) -> Page {
        let refresh = kit::refresh(view);
        let mut rows: Vec<Value> = kit::array(&screen["records"])
            .iter()
            .map(|record| {
                let (title, value) = (text(record, "title"), text(record, "value"));
                let link = match title {
                    "Address" => format!("https://etherscan.io/address/{value}"),
                    "GitHub" if !value.contains('/') => format!("https://github.com/{}", sdk::encode_component(value)),
                    "Twitter" if !value.contains('/') => format!("https://x.com/{}", sdk::encode_component(value.trim_start_matches('@'))),
                    _ => value.to_owned(),
                };
                let mut actions = vec![kit::copy(view, &format!("Copy {title}"), value, &format!("{title} Copied"))];
                if link.starts_with("https://") || link.starts_with("http://") {
                    actions.push(view.action("Open in Browser", "open", link));
                }
                actions.push(refresh.clone());
                Row { id: title, title, subtitle: value, actions, ..Row::default() }.build()
            })
            .collect();
        if !text(screen, "note").is_empty() {
            rows.push(Row { id: "note", title: text(screen, "note"), icon: kit::icon("warning", "orange"), actions: vec![refresh.clone()], ..Row::default() }.build());
        }
        if rows.is_empty() {
            let (title, hint) = if ens::normal(text(screen, "query")).is_some() { ("No Records", "This name has no records, or nobody owns it.") } else { ("Type a Whole Name", "For example a name that ends in .eth") };
            rows.push(ui::empty("List.EmptyView", title, hint, &[refresh]));
        }
        Page::new("Resolve Name", server(screen, rows, "ENS name"))
    }

    fn explorers(&self, screen: &Value, view: &mut View) -> Page {
        let query = text(screen, "query");
        let rows = EXPLORERS.iter().map(|(name, base)| {
            let url = if query.is_empty() { (*base).to_owned() } else { format!("{base}/search?f=0&q={}", sdk::encode_component(query)) };
            let subtitle = if query.is_empty() { "Open the start page".into() } else { format!("Search on {name}") };
            let actions = vec![view.action("Open in Browser", "open", url.as_str()), kit::copy(view, "Copy Link", &url, "Link Copied")];
            Row { id: name, title: name, subtitle: &subtitle, icon: kit::icon("globe", "blue"), actions, ..Row::default() }.build()
        });
        let rows = rows.collect();
        Page::new("Search on Etherscan", server(screen, rows, "Address, transaction or token"))
    }

    fn form(&self, screen: &Value, view: &mut View) -> Page {
        let input = |kind: &str, id: &str, title: &str, hint: &str| kit::field(kind, id, title, screen, json!(""), json!({"placeholder": hint}));
        match self.0 {
            "checksum-address" => {
                let actions = vec![view.submit("Copy Checksummed Address", "checksum", Value::Null)];
                Page::new("Checksum Address", kit::form(vec![input("TextField", "address", "Address", "0x…")], actions))
            }
            "decode-abi" => {
                let actions = vec![view.submit("Decode", "decode", Value::Null)];
                let kind = if text(screen, "type").is_empty() { "function" } else { text(screen, "type") };
                let options = json!([["function", "Function"], ["event", "Event"], ["constructor", "Constructor"]]);
                let mut fields = vec![
                    input("TextArea", "abi", "ABI", "[{\"type\": \"function\", …}]"),
                    kit::field("Dropdown", "type", "Type", screen, json!(kind), json!({"options": options, "value": kind, "actionId": kit::live(view, "type")})),
                ];
                if kind == "event" {
                    fields.extend((0..4).map(|index| input("TextField", &format!("topic{index}"), &format!("Topic {index}"), if index == 0 { "0x… names the event" } else { "Leave empty if there is none" })));
                }
                fields.push(input("TextArea", "data", "Data", if kind == "constructor" { "0x… only the parameters" } else { "0x…" }));
                Page::new("Decode ABI", kit::form(fields, actions))
            }
            "encode-abi" => self.encoder(screen, view),
            _ => {
                let event = self.0 == "decode-event-topic";
                let actions = vec![view.submit("Look Up", "lookup", Value::Null)];
                let (title, field, hint) = if event { ("Decode Event Topic", "Topic", "0x… 64 digits") } else { ("Decode Function Signature", "Function Hash or Call Data", "0x… at least 8 digits") };
                Page::new(title, kit::form(vec![input("TextField", "hash", field, hint)], actions))
            }
        }
    }

    fn encoder(&self, screen: &Value, view: &mut View) -> Page {
        let abi = kit::field("TextArea", "abi", "ABI", screen, json!(""), json!({"placeholder": "[{\"type\": \"function\", …}]", "actionId": kit::live(view, "abi")}));
        let mut fields = vec![abi];
        let mut actions = vec![];
        match entries(&screen["values"]) {
            Err(_) if text(&screen["values"], "abi").trim().is_empty() => fields.push(kit::describe("", "The functions, events and constructor of the contract appear here.")),
            Err((_, message)) => fields.push(kit::describe("Not Readable", &message)),
            Ok(entries) => {
                let (choices, item) = (choices(&entries), item(screen));
                let options: Vec<Value> = choices.iter().enumerate().map(|(index, entry)| json!([index.to_string(), ui::clean_line(&label(entry), 300)])).collect();
                match choices.get(item) {
                    None => fields.push(kit::describe("Nothing to Encode", "This ABI has no function, event or constructor.")),
                    Some(entry) => {
                        fields.push(kit::field("Dropdown", "item", "Function, Event or Constructor", screen, json!(item.to_string()), json!({"options": options, "value": item.to_string(), "actionId": kit::live(view, "item")})));
                        let inputs = asked(entry);
                        for (index, field) in inputs.iter().enumerate() {
                            let title = if field.name.is_empty() { format!("#{}", index + 1) } else { field.name.clone() };
                            let hint = match field.kind {
                                Kind::List(..) | Kind::Tuple(_) => format!("{} as a JSON list", field.kind.name()),
                                _ => field.kind.name(),
                            };
                            fields.push(kit::field("TextField", &argument(screen, item, index), &title, screen, json!(""), json!({"placeholder": ui::clean_line(&hint, 200)})));
                        }
                        if inputs.is_empty() {
                            fields.push(kit::describe("", "This entry has no inputs for the data."));
                        }
                        actions.push(view.submit("Encode", "encode", Value::Null));
                    }
                }
            }
        }
        Page::new("Encode ABI", kit::form(fields, actions))
    }
}

fn server(screen: &Value, rows: Vec<Value>, hint: &str) -> Value {
    kit::list(rows, json!({"__hasServerSearch": true, "filtering": false, "searchText": text(screen, "query"), "searchBarPlaceholder": hint}))
}

fn chain_actions(chain: &Value, view: &mut View) -> Vec<String> {
    let mut actions = vec![kit::copy(view, "Copy Chain ID", &kit::id(&chain["id"]), "Chain ID Copied")];
    for (title, field) in [("Open Homepage", "home"), ("Open Explorer", "explorer")] {
        if !text(chain, field).is_empty() {
            actions.push(view.action(title, "open", text(chain, field)));
        }
    }
    actions
}

fn chain_page(chain: &Value, view: &mut View) -> Page {
    let mut markdown = format!("# {}\n\n", ui::escape_markdown(text(chain, "name")));
    let servers = kit::array(&chain["rpc"]);
    if servers.is_empty() {
        markdown += "No public server is listed for this chain.";
    } else {
        markdown += "## Public Servers\n\n";
        servers.iter().filter_map(Value::as_str).for_each(|url| markdown += &format!("- {}\n", ui::escape_markdown(url)));
    }
    let coin = format!("{} ({})", text(chain, "coin"), text(chain, "symbol"));
    let facts = vec![
        Fact::Label("Chain ID", kit::id(&chain["id"])),
        Fact::Label("Coin", coin),
        Fact::Label("Decimals", kit::show(&chain["decimals"])),
        Fact::Label("Status", kit::title_case(text(chain, "status"))),
        Fact::Line,
        Fact::Link("Homepage", text(chain, "home").into(), text(chain, "home").into()),
        Fact::Link("Explorer", text(chain, "explorer").into(), text(chain, "explorer").into()),
    ];
    let mut actions = chain_actions(chain, view);
    if let Some(server) = servers.first().and_then(Value::as_str) {
        actions.push(kit::copy(view, "Copy Server Address", server, "Address Copied"));
    }
    Page::new(text(chain, "name"), kit::detail(&markdown, facts, actions))
}

fn result_page(screen: &Value, view: &mut View) -> Page {
    let all = kit::array(&screen["rows"]);
    let mut rows: Vec<Value> = all
        .iter()
        .take(kit::ROWS)
        .enumerate()
        .map(|(index, row)| {
            let (name, kind, value) = (kit::show(&row[0]), kit::show(&row[1]), row[2].as_str().unwrap_or_default());
            let actions = vec![kit::copy(view, "Copy Value", value, "Value Copied"), view.action("Paste Value", "paste", value)];
            let mut item = Row { id: &index.to_string(), title: &name, actions, ..Row::default() }.build();
            let shown = if value.is_empty() { "*Empty*".into() } else { ui::escape_markdown(&ui::bounded(value, 5000)) };
            kit::aside(&mut item, &shown, vec![Fact::Label("Name", name), Fact::Label("Type", kind)]);
            item
        })
        .collect();
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No Parameters", "This entry has no inputs.", &[]));
    } else if all.len() > kit::ROWS {
        rows.push(Row { id: "more", title: &format!("{} more are not shown", all.len() - kit::ROWS), ..Row::default() }.build());
    }
    Page::new(ui::clean_line(text(screen, "title"), 200), kit::list(rows, json!({"isShowingDetail": !all.is_empty()})))
}

impl App for Tools<'_> {
    fn home(&self, _: &Value) -> Value {
        json!({"server": matches!(self.0, "convert-decimals" | "search-chains" | "resolve-name" | "etherscan"), "query": "", "values": {}})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if !text(screen, "kind").is_empty() {
            return Ok(());
        }
        let opened = std::mem::replace(&mut screen["opened"], json!(true)) == true;
        match self.0 {
            "convert-decimals" | "etherscan" if !opened => screen["query"] = json!(self.selected(ctx).await),
            "search-chains" => {
                // Refresh asks for a new list.
                let all = cache::get(ctx, "chains", 1, opened && screen["searching"] != true, chains()).await?;
                show_chains(kit::array(&all), screen, kit::ROWS);
            }
            "resolve-name" => {
                (screen["records"], screen["note"]) = (json!([]), Value::Null);
                if let Some(name) = ens::normal(text(screen, "query")) {
                    let (records, note) = resolve(name).await?;
                    (screen["records"], screen["note"]) = (Value::Array(records), json!(note));
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn more(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.0 == "search-chains" && text(screen, "kind").is_empty() {
            let all = cache::get(ctx, "chains", 1, false, chains()).await?;
            let shown = kit::array(&screen["rows"]).len();
            show_chains(kit::array(&all), screen, shown + kit::ROWS);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match (text(screen, "kind"), self.0) {
            ("result", _) => result_page(screen, view),
            ("chain", _) => chain_page(&screen["chain"], view),
            (_, "convert-decimals") => self.units(screen, view),
            (_, "search-chains") => self.chains(screen, view),
            (_, "resolve-name") => self.records(screen, view),
            (_, "etherscan") => self.explorers(screen, view),
            _ => self.form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let values = &payload["formValues"];
        match verb {
            "checksum" => {
                let raw = text(values, "address").trim();
                let bytes = abi::address(raw).map_err(|error| kit::invalid(screen, payload, &[("address", error)]))?;
                let good = abi::checksum(&bytes);
                kit::typed(screen, payload);
                ui::copy_text(ctx, &good, "").await?;
                let said = if raw == good { "The Address Was Already Correct" } else { "Checksummed Address Copied" };
                Ok(After::Said(said.into(), good))
            }
            "lookup" => {
                let event = self.0 == "decode-event-topic";
                let hash = digest(text(values, "hash"), event).map_err(|error| kit::invalid(screen, payload, &[("hash", error)]))?;
                kit::typed(screen, payload);
                let found = signatures(&hash, event).await?;
                let rows: Vec<Value> = found.iter().map(|one| json!([one, if event { "event" } else { "function" }, one])).collect();
                Ok(After::Push(json!({"kind": "result", "title": format!("0x{}", ui::bounded(&hash, 16)), "rows": rows})))
            }
            // Only the changed field is sent.
            "type" => {
                screen["type"] = json!(text(values, "value"));
                screen["errors"] = Value::Null;
                Ok(After::Redraw)
            }
            "abi" => {
                screen["values"] = json!({"abi": ui::bounded(text(values, "value"), ABI_LIMIT + 1)});
                (screen["errors"], screen["item"]) = (Value::Null, json!(0));
                screen["round"] = json!(screen["round"].as_u64().unwrap_or(0) + 1);
                Ok(After::Redraw)
            }
            "item" => {
                screen["item"] = json!(text(values, "value").parse::<usize>().unwrap_or(0));
                screen["errors"] = Value::Null;
                Ok(After::Redraw)
            }
            "decode" | "encode" => {
                let result = if verb == "decode" { decode(values) } else { encode(screen, values) };
                let result = result.map_err(|(field, error)| kit::invalid(screen, payload, &[(field.as_str(), error)]))?;
                kit::typed(screen, payload);
                Ok(After::Push(result))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn show_chains(all: &[Value], screen: &mut Value, limit: usize) {
    let found = wanted(all, text(screen, "query"));
    let left = found.len() > limit;
    screen["rows"] = found.into_iter().take(limit).cloned().collect();
    screen["left"] = json!(left);
}

/// The records of a name, and a note when some could not be read.
async fn resolve(name: String) -> Result<(Vec<Value>, String), Fault> {
    let answers = kit::fan_out(ens::RECORDS.to_vec(), 3, |(key, title)| {
        let name = name.clone();
        async move { ens::record(&name, key).await.map(|value| (title, value)) }
    })
    .await;
    let failed = answers.iter().filter(|answer| answer.is_err()).count();
    let all = answers.len();
    let (mut rows, mut reason) = (vec![], None);
    for answer in answers {
        match answer {
            Ok((title, Some(value))) => rows.push(json!({"title": title, "value": ui::clean_line(&value, 5000)})),
            Ok(_) => {}
            Err(fault) => reason = Some(fault),
        }
    }
    match reason {
        Some(fault) if failed == all => Err(fault),
        Some(fault) => Ok((rows, format!("{failed} records not loaded: {}", fault.message))),
        None => Ok((rows, String::new())),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Tools(command), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_are_exact() {
        let show = |raw: &str, unit: i64| Amount::parse(raw).unwrap().show(unit);
        assert_eq!((show("1", 0), show("1.5 gwei", 0), show("1wei", 18)), ("1000000000000000000".into(), "1500000000".into(), "0.000000000000000001".into()));
        assert_eq!((show("1e18 wei", 18), show("1,234.50 ETH", 18), show("-2 kwei", 0), show("0.000", 9)), ("1".into(), "1234.5".into(), "-2000".into(), "0".into()));
        assert_eq!(show("123456789012345678901234567890.123456789012345678", 0), "123456789012345678901234567890123456789012345678");
        assert_eq!(show("0.5 wei", 0), "0.5");
        for bad in ["", "gwei", "1.2.3", "0x10", "1e", "1e999", "е", "٣", "--1", ".", &"9".repeat(301)] {
            assert!(Amount::parse(bad).is_none(), "{bad}");
        }
        assert_eq!((grouped("-1234567.12345"), grouped("123"), grouped("1000")), ("-1,234,567.12345".into(), "123".into(), "1,000".into()));
    }

    #[test]
    fn hashes_are_read() {
        assert_eq!(digest(" 0xA9059CBB0000 ", false).unwrap(), "a9059cbb");
        assert_eq!(digest(&"Ab".repeat(32), true).unwrap(), "ab".repeat(32));
        for (bad, event) in [("", false), ("0x12", false), ("приветприветпривет", false), ("a9059cbb", true), ("", true), (&"a".repeat(65), true)] {
            assert!(digest(bad, event).is_err(), "{bad}");
        }
    }

    const ABI: &str = r#"[{"type":"function","name":"transfer","inputs":[{"name":"to","type":"address"},{"name":"amount","type":"uint256"}]},
        {"type":"event","name":"Named","inputs":[{"name":"who","type":"address","indexed":true},{"name":"tag","type":"string","indexed":true},{"name":"n","type":"uint8"}]},
        {"type":"constructor","inputs":[{"name":"n","type":"int8"}]}, {"type":"receive"}]"#;
    const WHO: &str = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed";

    #[test]
    fn a_call_goes_there_and_back() {
        let screen = json!({"round": 2, "item": 0});
        let made = encode(&screen, &json!({"abi": ABI, "arg2_0_0": WHO, "arg2_0_1": "1000"})).unwrap();
        let data = made["rows"][0][2].as_str().unwrap();
        assert!(data.starts_with("0xa9059cbb") && data.len() == 2 + 2 * 68, "{data}");
        let back = decode(&json!({"abi": ABI, "type": "function", "data": data})).unwrap();
        assert_eq!(back["rows"], json!([["to", "address", WHO], ["amount", "uint256", "1000"]]));
        assert_eq!(encode(&screen, &json!({"abi": ABI, "arg2_0_0": WHO, "arg2_0_1": "x"})).unwrap_err().0, "arg2_0_1");
        assert_eq!(encode(&json!({"item": 9}), &json!({"abi": ABI})).unwrap_err().0, "abi");
        let made = encode(&json!({"item": 2}), &json!({"abi": ABI, "arg0_2_0": "-1"})).unwrap();
        assert_eq!(decode(&json!({"abi": ABI, "type": "constructor", "data": made["rows"][0][2]})).unwrap()["rows"][0][2], "-1");
    }

    #[test]
    fn events_use_their_topics() {
        let topic = abi::hex(&abi::keccak(b"Named(address,string,uint8)"));
        let who = format!("0x{}{}", "0".repeat(24), &WHO[2..]);
        let hash = "0x".to_owned() + &"ab".repeat(32);
        let mut values = json!({"abi": ABI, "type": "event", "topic0": topic, "topic1": who, "topic2": hash, "data": abi::hex(&abi::word(7))});
        let shown = decode(&values).unwrap();
        assert_eq!((&shown["rows"][0][2], &shown["rows"][1][2], &shown["rows"][2][2]), (&json!(WHO), &json!(format!("{hash} (hash)")), &json!("7")));
        values["topic2"] = json!("");
        assert_eq!(decode(&values).unwrap_err().0, "topic2");
        values["topic0"] = json!("0x00");
        assert_eq!(decode(&values).unwrap_err().0, "topic0");
        for (field, value) in [("abi", "нет"), ("data", "0x123"), ("abi", "")] {
            let mut values = json!({"abi": ABI, "data": "0xa9059cbb"});
            values[field] = json!(value);
            assert_eq!(decode(&values).unwrap_err().0, field);
        }
        assert_eq!(decode(&json!({"abi": ABI, "data": "0x01"})).unwrap_err().0, "data");
    }

    #[test]
    fn chains_are_found_by_name_and_number() {
        let list = json!([{"chainId": 10, "name": "OP"}, {"chainId": 1, "name": "Main", "rpc": ["https://a.example/${KEY}", "https://b.example", 5]}, {"name": "none"}, null]);
        let all: Vec<Value> = kit::array(&list).iter().filter_map(chain).collect();
        assert_eq!((all.len(), &all[1]["rpc"]), (2, &json!(["https://b.example"])));
        assert_eq!(wanted(&all, "1").iter().map(|chain| text(chain, "name")).collect::<Vec<_>>(), ["Main", "OP"]);
        assert!(wanted(&all, "ж").is_empty());
    }
}
