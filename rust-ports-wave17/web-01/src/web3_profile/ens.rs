//! Records of ENS names, read through a public Ethereum server that needs no key.
//!
//! The ENS Universal Resolver answers for every kind of name. Names whose records live outside the
//! chain are read through the gateway they name, as EIP-3668 describes.
use super::address;
use crate::kit::{self, text, Fault};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use sha3::{Digest, Keccak256};
use tezbar_port_kit::web::{safe_link, Request};

const SERVER: &str = "https://ethereum-rpc.publicnode.com";
const SERVICE: &str = "The public Ethereum server";
const RESOLVER: &str = "0xeeeeeeee14d718c2b47d9923deab1335e144eeee";
const HOPS: usize = 4;

/// The first four bytes of a call or of an error.
mod selector {
    pub const RESOLVE: [u8; 4] = [0x90, 0x61, 0xb9, 0x23]; // resolve(bytes,bytes)
    pub const ADDR: [u8; 4] = [0x3b, 0x3b, 0x57, 0xde]; // addr(bytes32)
    pub const COIN: [u8; 4] = [0xf1, 0xcb, 0x7e, 0x06]; // addr(bytes32,uint256)
    pub const TEXT: [u8; 4] = [0x59, 0xd1, 0xd4, 0x3c]; // text(bytes32,string)
    pub const TOKEN: [u8; 4] = [0xc8, 0x7b, 0x56, 0xdd]; // tokenURI(uint256)
    pub const URI: [u8; 4] = [0x0e, 0x89, 0x34, 0x1c]; // uri(uint256)
    pub const OFFCHAIN: [u8; 4] = [0x55, 0x6f, 0x18, 0x30]; // OffchainLookup
    /// The resolver's ways to say that there is no such record.
    pub const NOTHING: [[u8; 4]; 4] = [
        [0x77, 0x20, 0x9f, 0xe8], // ResolverNotFound
        [0x1e, 0x95, 0x35, 0xf2], // ResolverNotContract
        [0x7b, 0x1c, 0x46, 0x1b], // UnsupportedResolverProfile
        [0x95, 0xc0, 0xc7, 0x52], // ResolverError
    ];
}

pub fn keccak(data: &[u8]) -> [u8; 32] {
    Keccak256::digest(data).into()
}

pub fn hex(data: &[u8]) -> String {
    data.iter().fold(String::from("0x"), |text, byte| text + &format!("{byte:02x}"))
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits = text.trim().strip_prefix("0x")?;
    if !digits.len().is_multiple_of(2) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..digits.len()).step_by(2).map(|at| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok()).collect()
}

fn word(number: u64) -> [u8; 32] {
    let mut word = [0; 32];
    word[24..].copy_from_slice(&number.to_be_bytes());
    word
}

/// A whole number of any length up to 256 bits, written in decimal digits.
fn token(digits: &str) -> Option<[u8; 32]> {
    let mut word = [0u8; 32];
    if digits.is_empty() {
        return None;
    }
    for digit in digits.chars() {
        let mut carry = u16::try_from(digit.to_digit(10)?).ok()?;
        for byte in word.iter_mut().rev() {
            let value = u16::from(*byte) * 10 + carry;
            *byte = (value & 0xff) as u8;
            carry = value >> 8;
        }
        if carry > 0 {
            return None;
        }
    }
    Some(word)
}

enum Part<'a> {
    Word([u8; 32]),
    Bytes(&'a [u8]),
}

/// The ABI encoding of a call.
fn encode(selector: [u8; 4], parts: &[Part]) -> Vec<u8> {
    let (mut head, mut tail) = (selector.to_vec(), vec![]);
    for part in parts {
        match part {
            Part::Word(word) => head.extend(word),
            Part::Bytes(bytes) => {
                head.extend(word((parts.len() * 32 + tail.len()) as u64));
                tail.extend(word(bytes.len() as u64));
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

/// The name as ENS hashes it, or `None` when it cannot be a whole name.
pub fn normal(name: &str) -> Option<String> {
    let (name, valid) = idna::domain_to_unicode(name.trim().trim_end_matches('.'));
    let fits = valid.is_ok()
        && name.contains('.')
        && name.split('.').all(|label| (1..=255).contains(&label.len()))
        && name.rsplit('.').next().is_some_and(|last| last.chars().count() > 1)
        && !name.chars().any(|c| c.is_whitespace() || c.is_control() || "/?#%\\\"<>".contains(c));
    fits.then_some(name)
}

fn node(name: &str) -> [u8; 32] {
    name.rsplit('.').fold([0; 32], |node, label| keccak(&[node, keccak(label.as_bytes())].concat()))
}

fn dns(name: &str) -> Vec<u8> {
    let mut wire = vec![];
    for label in name.split('.') {
        // `normal` keeps labels at 255 bytes.
        wire.push(u8::try_from(label.len()).unwrap_or(u8::MAX));
        wire.extend(label.as_bytes());
    }
    wire.push(0);
    wire
}

async fn rpc(method: &str, params: Value) -> Result<Value, Fault> {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let reply = kit::read(|| Request::post(SERVER, body.clone()).timeout(8)).await?;
    // A refused call can come with a status of its own and still say why in JSON.
    match reply.json() {
        Ok(answer) if answer["error"].is_object() || answer["result"].is_string() => Ok(answer),
        _ => kit::judge(reply, SERVICE),
    }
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

async fn call(contract: &str, data: &[u8]) -> Result<Called, Fault> {
    let answer = rpc("eth_call", json!([{"to": contract, "data": hex(data)}, "latest"])).await?;
    called(&answer).ok_or_else(|| Fault::titled("No Answer", format!("{SERVICE} sent an answer that cannot be read. Try again later.")))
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
    let count = number_at(args, urls)?.min(5);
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

async fn gateway(asked: &Outside) -> Result<Vec<u8>, Fault> {
    let (sender, data) = (hex(&asked.sender), hex(&asked.question));
    let mut last = Fault::titled("No Gateway", "The records of this name are kept outside Ethereum, and it does not say where.");
    for url in &asked.gateways {
        let url = url.replace("{sender}", &sender);
        let request = if url.contains("{data}") {
            Request::get(url.replace("{data}", &data))
        } else {
            Request::post(url, json!({"sender": sender, "data": data}))
        };
        let reply = request.timeout(8).send().await.map_err(Fault::from);
        match reply.and_then(|reply| kit::judge(reply, "The server with the records of this name")) {
            Ok(answer) => match unhex(text(&answer, "data")) {
                Some(data) => return Ok(data),
                None => last = "The server with the records of this name sent an answer that cannot be read.".into(),
            },
            Err(fault) => last = fault,
        }
    }
    Err(last)
}

/// The data that the resolver returns in the end, or `None` when there is no record.
async fn ask(mut data: Vec<u8>) -> Result<Option<Vec<u8>>, Fault> {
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

async fn resolve(name: &str, question: Vec<u8>) -> Result<Option<Vec<u8>>, Fault> {
    let found = ask(encode(selector::RESOLVE, &[Part::Bytes(&dns(name)), Part::Bytes(&question)])).await?;
    Ok(found.as_deref().and_then(|data| bytes_at(data, 0, 0)).map(<[u8]>::to_vec))
}

pub async fn text_record(name: &str, key: &str) -> Result<Option<String>, Fault> {
    let question = encode(selector::TEXT, &[Part::Word(node(name)), Part::Bytes(key.as_bytes())]);
    let answer = resolve(name, question).await?;
    let found = answer.as_deref().and_then(|answer| bytes_at(answer, 0, 0));
    Ok(found.map(|bytes| String::from_utf8_lossy(bytes).trim().to_owned()).filter(|text| !text.is_empty()))
}

/// The address for one kind of coin, by its number in SLIP-44 or ENSIP-11.
pub async fn coin_address(name: &str, coin: u64) -> Result<Option<String>, Fault> {
    if coin == address::ETHEREUM {
        let answer = resolve(name, encode(selector::ADDR, &[Part::Word(node(name))])).await?;
        let raw = answer.as_deref().and_then(|answer| answer.get(12..32));
        return Ok(raw.filter(|raw| raw.iter().any(|b| *b != 0)).and_then(|raw| address::written(coin, raw)));
    }
    let answer = resolve(name, encode(selector::COIN, &[Part::Word(node(name)), Part::Word(word(coin))])).await?;
    Ok(answer.as_deref().and_then(|answer| bytes_at(answer, 0, 0)).and_then(|raw| address::written(coin, raw)))
}

/// The balance of an address in ether.
pub async fn balance(address: &str) -> Result<f64, Fault> {
    let answer = rpc("eth_getBalance", json!([address, "latest"])).await?;
    let wei = answer["result"].as_str().and_then(|raw| u128::from_str_radix(raw.trim_start_matches("0x"), 16).ok());
    wei.map(|wei| wei as f64 / 1e18).ok_or_else(|| format!("{SERVICE} did not give the balance.").into())
}

/// An address of a picture or of a description, with public gateways for the files that have none.
fn reachable(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Some(rest) = raw.strip_prefix("ipfs://") {
        return safe_link(&format!("https://ipfs.io/ipfs/{}", rest.strip_prefix("ipfs/").unwrap_or(rest)));
    }
    if let Some(rest) = raw.strip_prefix("ar://") {
        return safe_link(&format!("https://arweave.net/{rest}"));
    }
    if raw.starts_with("data:image/") && raw.len() < 200_000 && !raw.contains(['(', ')', ' ', '\n', '<', '>']) {
        return Some(raw.to_owned());
    }
    safe_link(raw).filter(|url| url.starts_with("https://"))
}

/// The picture of a token that a name uses as its avatar: `eip155:1/erc721:<contract>/<number>`.
async fn nft(raw: &str) -> Option<String> {
    let (standard, rest) = raw.strip_prefix("eip155:1/")?.split_once(':')?;
    let (contract, number) = rest.split_once('/')?;
    unhex(contract).filter(|raw| raw.len() == 20)?;
    let id = token(number)?;
    let selector = match standard {
        "erc721" => selector::TOKEN,
        "erc1155" => selector::URI,
        _ => return None,
    };
    let Called::Returned(answer) = call(contract, &encode(selector, &[Part::Word(id)])).await.ok()? else { return None };
    let uri = String::from_utf8_lossy(bytes_at(&answer, 0, 0)?).replace("{id}", hex(&id).trim_start_matches("0x"));
    let about: Value = if let Some(data) = uri.strip_prefix("data:application/json;base64,") {
        serde_json::from_slice(&STANDARD.decode(data).ok()?).ok()?
    } else if let Some(data) = uri.strip_prefix("data:application/json").and_then(|rest| rest.split_once(',')) {
        serde_json::from_str(data.1).ok()?
    } else {
        Request::get(reachable(&uri)?).follow().timeout(8).json().await.ok()?
    };
    reachable(about["image"].as_str().or_else(|| about["image_url"].as_str())?)
}

/// The address of the picture a name shows, when there is one the app can load.
pub async fn avatar(name: &str) -> Result<Option<String>, Fault> {
    let Some(raw) = text_record(name, "avatar").await? else { return Ok(None) };
    Ok(match reachable(&raw) {
        Some(url) => Some(url),
        None => nft(&raw).await,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked_and_hashed() {
        for bad in ["", "vitalik", "vitalik.", "vitalik.e", "a..eth", "a b.eth", ".eth", "https://a.eth/x"] {
            assert_eq!(normal(bad), None, "{bad}");
        }
        assert_eq!(normal(" ViTaLiK.eth ").as_deref(), Some("vitalik.eth"));
        // From EIP-137.
        assert_eq!(hex(&node("foo.eth")), "0xde9b09fd7c5f901e23a3f19fecc54828e9c848539801e86591bd9801b019f84f");
        for (selector, text) in [
            (selector::RESOLVE, "resolve(bytes,bytes)"),
            (selector::ADDR, "addr(bytes32)"),
            (selector::COIN, "addr(bytes32,uint256)"),
            (selector::TEXT, "text(bytes32,string)"),
            (selector::TOKEN, "tokenURI(uint256)"),
            (selector::URI, "uri(uint256)"),
            (selector::OFFCHAIN, "OffchainLookup(address,string[],bytes,bytes4,bytes)"),
        ] {
            assert_eq!(selector, keccak(text.as_bytes())[..4], "{text}");
        }
    }

    #[test]
    fn numbers_of_tokens_can_be_long() {
        assert_eq!(token("258").map(|w| w[30..].to_vec()), Some(vec![1, 2]));
        let most = "115792089237316195423570985008687907853269984665640564039457584007913129639935";
        assert_eq!(token(most), Some([0xff; 32]));
        assert_eq!((token(&format!("{most}0")), token(""), token("1x"), token("-1")), (None, None, None, None));
    }

    #[test]
    fn pictures_come_from_safe_places() {
        assert_eq!(reachable("ipfs://ipfs/Qm1/a.png").as_deref(), Some("https://ipfs.io/ipfs/Qm1/a.png"));
        assert_eq!(reachable("https://a.example/x.png").as_deref(), Some("https://a.example/x.png"));
        for bad in ["", "http://127.0.0.1/x", "file:///c:/x", "javascript:x", "data:text/html,x", "eip155:1/erc721:0x1/2"] {
            assert_eq!(reachable(bad), None, "{bad}");
        }
    }

    #[test]
    fn broken_answers_do_no_harm() {
        for data in [vec![], vec![0xff; 31], vec![0xff; 64], word(32).to_vec()] {
            assert_eq!(bytes_at(&data, 0, 0), None);
            assert!(outside(&data).is_none());
        }
        assert!(called(&json!({"result": "zz"})).is_none() && called(&json!(null)).is_none() && called(&json!({"error": {"data": "0x01"}})).is_none());
    }
}
