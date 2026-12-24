//! ENS Name Lookup: the address behind an ENS name, and the name of an address.
//!
//! Asks the ENS Universal Resolver through public Ethereum servers that need no key. Names whose
//! records live outside the chain are read through the ENS gateway, as EIP-3668 describes.
use crate::shared::{self, Problem, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use sha3::{Digest, Keccak256};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVERS: [&str; 3] = ["https://ethereum-rpc.publicnode.com", "https://eth.drpc.org", "https://cloudflare-eth.com"];
const RESOLVER: &str = "0xeeeeeeee14d718c2b47d9923deab1335e144eeee";
const HOPS: usize = 4;

/// The first four bytes of a call or of an error.
mod selector {
    pub const RESOLVE: [u8; 4] = [0x90, 0x61, 0xb9, 0x23]; // resolve(bytes,bytes)
    pub const REVERSE: [u8; 4] = [0x5d, 0x78, 0xa2, 0x17]; // reverse(bytes,uint256)
    pub const ADDR: [u8; 4] = [0x3b, 0x3b, 0x57, 0xde]; // addr(bytes32)
    pub const OFFCHAIN: [u8; 4] = [0x55, 0x6f, 0x18, 0x30]; // OffchainLookup
    /// The resolver's ways to say that there is no such record.
    pub const NOTHING: [[u8; 4]; 5] = [
        [0x77, 0x20, 0x9f, 0xe8], // ResolverNotFound
        [0x1e, 0x95, 0x35, 0xf2], // ResolverNotContract
        [0x7b, 0x1c, 0x46, 0x1b], // UnsupportedResolverProfile
        [0x95, 0xc0, 0xc7, 0x52], // ResolverError
        [0xef, 0x9c, 0x03, 0xce], // ReverseAddressMismatch
    ];
}

fn keccak(data: &[u8]) -> [u8; 32] {
    Keccak256::digest(data).into()
}

fn hex(data: &[u8]) -> String {
    data.iter().fold(String::from("0x"), |text, byte| text + &format!("{byte:02x}"))
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits = text.strip_prefix("0x")?;
    if digits.len() % 2 != 0 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..digits.len()).step_by(2).map(|at| u8::from_str_radix(&digits[at..at + 2], 16).ok()).collect()
}

enum Part<'a> {
    Number(usize),
    Bytes(&'a [u8]),
}

fn word(number: usize) -> [u8; 32] {
    let mut word = [0; 32];
    word[24..].copy_from_slice(&(number as u64).to_be_bytes());
    word
}

/// The ABI encoding of a call.
fn encode(selector: [u8; 4], parts: &[Part]) -> Vec<u8> {
    let (mut head, mut tail) = (selector.to_vec(), vec![]);
    for part in parts {
        match part {
            Part::Number(number) => head.extend(word(*number)),
            Part::Bytes(bytes) => {
                head.extend(word(parts.len() * 32 + tail.len()));
                tail.extend(word(bytes.len()));
                tail.extend(*bytes);
                tail.resize(tail.len().next_multiple_of(32), 0);
            }
        }
    }
    head.extend(tail);
    head
}

fn number_at(data: &[u8], at: usize) -> Option<usize> {
    let word = data.get(at..at.checked_add(32)?)?;
    let (zeros, number) = word.split_at(24);
    zeros.iter().all(|b| *b == 0).then(|| u64::from_be_bytes(number.try_into().ok()?).try_into().ok()).flatten()
}

/// The bytes or text whose position, counted from `base`, is written at `base + slot * 32`.
fn bytes_at(data: &[u8], base: usize, slot: usize) -> Option<&[u8]> {
    let at = base.checked_add(number_at(data, base.checked_add(slot * 32)?)?)?;
    let start = at.checked_add(32)?;
    data.get(start..start.checked_add(number_at(data, at)?)?)
}

/// The name as ENS hashes it, or `None` when it cannot be one.
fn normal(name: &str) -> Option<String> {
    let (name, valid) = idna::domain_to_unicode(name.trim().trim_end_matches('.'));
    let fits = valid.is_ok()
        && name.contains('.')
        && name.split('.').all(|label| (1..=255).contains(&label.len()))
        && !name.chars().any(|c| c.is_whitespace() || c.is_control() || "/?#%\\\"<>".contains(c));
    fits.then_some(name)
}

fn node(name: &str) -> [u8; 32] {
    name.rsplit('.').fold([0; 32], |node, label| keccak(&[node, keccak(label.as_bytes())].concat()))
}

fn dns(name: &str) -> Vec<u8> {
    let mut wire = vec![];
    for label in name.split('.') {
        wire.push(label.len() as u8);
        wire.extend(label.as_bytes());
    }
    wire.push(0);
    wire
}

/// The 20 bytes of an address, written with capitals that work as a checksum (EIP-55).
fn checksum(address: &[u8]) -> String {
    let plain = hex(address).split_off(2);
    let hash = keccak(plain.as_bytes());
    let capital = |(at, c): (usize, char)| {
        let nibble = hash.get(at / 2).map_or(0, |byte| if at % 2 == 0 { byte >> 4 } else { byte & 15 });
        if nibble > 7 { c.to_ascii_uppercase() } else { c }
    };
    std::iter::once('0').chain(['x']).chain(plain.chars().enumerate().map(capital)).collect()
}

fn address(text: &str) -> Option<Vec<u8>> {
    unhex(&text.to_lowercase()).filter(|bytes| bytes.len() == 20)
}

enum Called {
    Returned(Vec<u8>),
    Reverted(Vec<u8>),
}

fn called(answer: &Value) -> Option<Called> {
    if let Some(result) = answer["result"].as_str() {
        return unhex(result).map(Called::Returned);
    }
    let error = &answer["error"]["data"];
    // Some servers put a word before the data.
    let data = error.as_str().or_else(|| error["data"].as_str())?;
    unhex(data.rsplit(' ').next()?).filter(|data| data.len() >= 4).map(Called::Reverted)
}

/// One `eth_call`, at the first server that gives an answer.
async fn call(to: &str, data: &[u8]) -> Result<Called, Problem> {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "eth_call", "params": [{"to": to, "data": hex(data)}, "latest"]});
    let mut reason = String::new();
    for server in SERVERS {
        let reply = web::Request::post(server, body.clone()).timeout(10).send().await.map_err(Problem::from);
        match reply.and_then(|reply| shared::answer(reply, "")) {
            Ok(answer) => match called(&answer) {
                Some(called) => return Ok(called),
                None => reason = shared::said(&answer["error"], "").unwrap_or_else(|| "The answer cannot be read.".into()),
            },
            Err(problem) => reason = problem.text,
        }
    }
    Err(format!("No public Ethereum server answered. {reason}").into())
}

/// What a contract asks for when its records live outside the chain.
struct Outside {
    sender: Vec<u8>,
    gateways: Vec<String>,
    question: Vec<u8>,
    callback: [u8; 4],
    extra: Vec<u8>,
}

fn outside(args: &[u8]) -> Option<Outside> {
    let urls = number_at(args, 32)?;
    let count = number_at(args, urls)?.min(10);
    let base = urls.checked_add(32)?;
    let urls = (0..count).filter_map(|slot| std::str::from_utf8(bytes_at(args, base, slot)?).ok());
    Some(Outside {
        sender: args.get(12..32)?.to_vec(),
        gateways: urls.filter(|url| url.starts_with("https://")).map(str::to_owned).collect(),
        question: bytes_at(args, 0, 2)?.to_vec(),
        callback: args.get(96..100)?.try_into().ok()?,
        extra: bytes_at(args, 0, 4)?.to_vec(),
    })
}

async fn gateway(asked: &Outside) -> Result<Vec<u8>, Problem> {
    let (sender, data) = (hex(&asked.sender), hex(&asked.question));
    let mut reason = "It names no gateway.".to_owned();
    for url in &asked.gateways {
        let url = url.replace("{sender}", &sender);
        let request = match url.contains("{data}") {
            true => web::Request::get(url.replace("{data}", &data)),
            false => web::Request::post(url, json!({"sender": sender, "data": data})),
        };
        let reply = request.timeout(15).send().await.map_err(Problem::from);
        match reply.and_then(|reply| shared::answer(reply, "")) {
            Ok(answer) => match unhex(ui::text(&answer, "data")) {
                Some(data) => return Ok(data),
                None => reason = "The gateway sent an answer that cannot be read.".into(),
            },
            Err(problem) => reason = problem.text,
        }
    }
    Err(format!("The record of this name is kept outside Ethereum and did not load. {reason}").into())
}

/// The data that the resolver returns in the end, or `None` when there is no record.
async fn ask(mut data: Vec<u8>) -> Result<Option<Vec<u8>>, Problem> {
    for _ in 0..HOPS {
        let error = match call(RESOLVER, &data).await? {
            Called::Returned(data) => return Ok(Some(data)),
            Called::Reverted(error) => error,
        };
        let (kind, args) = error.split_at(4);
        if selector::NOTHING.iter().any(|nothing| nothing == kind) {
            return Ok(None);
        }
        // A contract may only ask on its own behalf.
        let asked = if kind == selector::OFFCHAIN { outside(args).filter(|asked| hex(&asked.sender) == RESOLVER) } else { None };
        let asked = asked.ok_or("The ENS contract refused this question")?;
        let answer = gateway(&asked).await?;
        data = encode(asked.callback, &[Part::Bytes(&answer), Part::Bytes(&asked.extra)]);
    }
    Err("The record of this name could not be followed to its end".into())
}

async fn address_of(name: &str) -> Result<Option<String>, Problem> {
    let question = [selector::ADDR.as_slice(), &node(name)].concat();
    let found = ask(encode(selector::RESOLVE, &[Part::Bytes(&dns(name)), Part::Bytes(&question)])).await?;
    let record = found.as_deref().and_then(|data| bytes_at(data, 0, 0)).and_then(|record| record.get(12..32));
    Ok(record.filter(|address| address.iter().any(|b| *b != 0)).map(checksum))
}

async fn name_of(address: &[u8]) -> Result<Option<String>, Problem> {
    let found = ask(encode(selector::REVERSE, &[Part::Bytes(address), Part::Number(60)])).await?;
    let name = found.as_deref().and_then(|data| bytes_at(data, 0, 0)).and_then(|name| std::str::from_utf8(name).ok());
    Ok(name.map(|name| ui::clean_line(name, 300)).filter(|name| !name.is_empty()))
}

/// `null` until the text is a whole address or name.
async fn look_up(query: &str) -> Value {
    if let Some(bytes) = address(query) {
        let address = checksum(&bytes);
        return shared::outcome(name_of(&bytes).await.map(|name| json!({"reverse": true, "address": address, "name": name})));
    }
    match normal(query) {
        Some(name) => shared::outcome(address_of(&name).await.map(|address| json!({"address": address, "name": name}))),
        None => Value::Null,
    }
}

fn show(state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let mut view = ui::View::default();
    let result = &state["result"];
    let data = &result["data"];
    let child = if result["error"].is_string() {
        shared::failed(&mut view, "The lookup failed", result)
    } else if !data.is_object() {
        let title = if query.is_empty() { "Look up a name or an address" } else { "This is not a whole name or address yet" };
        ui::empty("List.EmptyView", title, "Type an ENS name such as vitalik.eth, or an address: 0x and 40 characters.", &[])
    } else {
        let reverse = data["reverse"] == true;
        let mut row = |id: &str, title: &str, value: Option<&str>, link: &str, copy: &str| {
            let mut actions = vec![];
            if let Some(value) = value {
                actions.push(view.action("View on Etherscan", "open", format!("{link}{}", sdk::encode_component(value))));
                actions.push(view.action(copy, "copy", value));
            }
            actions.push(view.action("Refresh", "refresh", Value::Null));
            ui::list_item(id, title, "", Some(value.unwrap_or("Not found")), actions)
        };
        let title = if reverse { "Address" } else { "Resolved Address" };
        let address = row("address", title, data["address"].as_str(), "https://etherscan.io/address/", "Copy Address");
        let name = row("name", "ENS Name", data["name"].as_str(), "https://etherscan.io/enslookup-search?search=", "Copy ENS Name");
        ui::section(if reverse { "Name of This Address" } else { "Address of This Name" }, vec![name, address])
    };
    let root = shared::search_list(&query, "ENS name (vitalik.eth) or address (0x...)", vec![child]);
    shared::finish(view, state, "ENS Lookup", root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        RUN | SEARCH => {
            *state = json!({"query": shared::term(ui::text(payload, "searchText"))});
            if op == SEARCH {
                shared::pause().await;
            }
            ("refresh".to_owned(), Value::Null)
        }
        ACT => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    if let Some(reply) = shared::common(ctx, &verb, &data).await {
        return reply;
    }
    if verb == "refresh" {
        state["result"] = look_up(ui::text(state, "query")).await;
    }
    Ok(show(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_hashed_as_ens_does() {
        assert_eq!(hex(&node("vitalik.eth")), "0xee6c4522aab0003e8d14cd40a6af439055fd2577951148c14b6cea9a53475835");
        assert_eq!(hex(&keccak(b"")), "0xc5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470");
        assert_eq!(dns("ab.eth"), b"\x02ab\x03eth\0");
        for (selector, text) in [
            (selector::RESOLVE, "resolve(bytes,bytes)"),
            (selector::REVERSE, "reverse(bytes,uint256)"),
            (selector::ADDR, "addr(bytes32)"),
            (selector::OFFCHAIN, "OffchainLookup(address,string[],bytes,bytes4,bytes)"),
            (selector::NOTHING[0], "ResolverNotFound(bytes)"),
            (selector::NOTHING[1], "ResolverNotContract(bytes,address)"),
            (selector::NOTHING[2], "UnsupportedResolverProfile(bytes4)"),
            (selector::NOTHING[3], "ResolverError(bytes)"),
            (selector::NOTHING[4], "ReverseAddressMismatch(string,bytes)"),
        ] {
            assert_eq!(selector, keccak(text.as_bytes())[..4], "{text}");
        }
    }

    #[test]
    fn names_are_normalised_or_refused() {
        for (raw, name) in [(" Vitalik.ETH ", "vitalik.eth"), ("Привет.eth", "привет.eth"), ("🦄.eth", "🦄.eth"), ("a.b.eth.", "a.b.eth")] {
            assert_eq!(normal(raw).as_deref(), Some(name));
        }
        let long = format!("{}.eth", "a".repeat(300));
        for bad in ["", "vitalik", ".", ".eth", "a..eth", "a b.eth", "a/b.eth", long.as_str()] {
            assert_eq!(normal(bad), None, "{bad}");
        }
    }

    #[test]
    fn addresses_carry_their_checksum() {
        let text = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045";
        assert_eq!(checksum(&address(&text.to_lowercase()).unwrap()), text);
        for bad in ["", "0x", "0x12", "d8dA6BF26964aF9D7eEd9e03E53415D37aA96045", "0xжжжжжжжжжжжжжжжжжжжж", "0xzzdA6BF26964aF9D7eEd9e03E53415D37aA96045"] {
            assert_eq!(address(bad), None, "{bad}");
        }
    }

    #[test]
    fn encoded_calls_can_be_read_back() {
        let data = encode([1, 2, 3, 4], &[Part::Bytes(b"abc"), Part::Number(60), Part::Bytes(&[7; 33])]);
        assert_eq!((&data[..4], data.len()), (&[1, 2, 3, 4][..], 4 + 96 + 64 + 96));
        let args = &data[4..];
        assert_eq!((bytes_at(args, 0, 0), number_at(args, 32), bytes_at(args, 0, 2)), (Some(&b"abc"[..]), Some(60), Some(&[7; 33][..])));
    }

    #[test]
    fn broken_answers_do_not_crash() {
        assert_eq!(bytes_at(&[0xff; 64], 0, 0), None);
        assert_eq!(number_at(&word(usize::MAX), 0), Some(usize::MAX));
        assert_eq!(bytes_at(&word(usize::MAX), 0, 0), None);
        assert!(outside(&[]).is_none() && outside(&[0; 160]).is_some_and(|asked| asked.gateways.is_empty()));
        for answer in [json!(null), json!({"error": {"code": 1}}), json!({"error": {"data": "0x"}}), json!({"result": "0x1"}), json!({"result": 5})] {
            assert!(called(&answer).is_none(), "{answer}");
        }
        assert!(matches!(called(&json!({"error": {"data": "Reverted 0x77209fe8"}})), Some(Called::Reverted(data)) if data == selector::NOTHING[0]));
    }
}
