//! Records of ENS names, read through public Ethereum servers that need no key.
//!
//! The ENS Universal Resolver answers for every kind of name. Names whose records live outside the
//! chain are read through the gateway they name, as EIP-3668 describes.
use super::abi::{checksum, hex, keccak, unhex, word};
use crate::kit::{self, text, Fault};
use num_bigint::BigUint;
use serde_json::{json, Value};
use tezbar_port_kit::web::Request;

const SERVERS: [&str; 2] = ["https://ethereum-rpc.publicnode.com", "https://eth.drpc.org"];
const RESOLVER: &str = "0xeeeeeeee14d718c2b47d9923deab1335e144eeee";
const HOPS: usize = 4;

/// The first four bytes of a call or of an error.
mod selector {
    pub const RESOLVE: [u8; 4] = [0x90, 0x61, 0xb9, 0x23]; // resolve(bytes,bytes)
    pub const ADDR: [u8; 4] = [0x3b, 0x3b, 0x57, 0xde]; // addr(bytes32)
    pub const TEXT: [u8; 4] = [0x59, 0xd1, 0xd4, 0x3c]; // text(bytes32,string)
    pub const CONTENT: [u8; 4] = [0xbc, 0x1c, 0x58, 0xd1]; // contenthash(bytes32)
    pub const OFFCHAIN: [u8; 4] = [0x55, 0x6f, 0x18, 0x30]; // OffchainLookup
    /// The resolver's ways to say that there is no such record.
    pub const NOTHING: [[u8; 4]; 4] = [
        [0x77, 0x20, 0x9f, 0xe8], // ResolverNotFound
        [0x1e, 0x95, 0x35, 0xf2], // ResolverNotContract
        [0x7b, 0x1c, 0x46, 0x1b], // UnsupportedResolverProfile
        [0x95, 0xc0, 0xc7, 0x52], // ResolverError
    ];
}

/// The records shown: the key of the record and its title.
pub const RECORDS: [(&str, &str); 6] = [("address", "Address"), ("avatar", "Avatar"), ("contenthash", "Content Hash"), ("url", "Website"), ("com.github", "GitHub"), ("com.twitter", "Twitter")];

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
async fn call(data: &[u8]) -> Result<Called, Fault> {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "eth_call", "params": [{"to": RESOLVER, "data": hex(data)}, "latest"]});
    let mut last = Fault::titled("No Answer", "The public Ethereum servers sent an answer that cannot be read. Try again later.");
    for server in SERVERS {
        let reply = Request::post(server, body.clone()).timeout(8).send().await.map_err(Fault::from);
        match reply.and_then(|reply| kit::judge(reply, "The public Ethereum server")) {
            Ok(answer) => {
                if let Some(called) = called(&answer) {
                    return Ok(called);
                }
            }
            Err(fault) => last = fault,
        }
    }
    Err(last)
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
        let request = if url.contains("{data}") { Request::get(url.replace("{data}", &data)) } else { Request::post(url, json!({"sender": sender, "data": data})) };
        match request.timeout(10).send().await.map_err(Fault::from).and_then(|reply| kit::judge(reply, "The server with the records of this name")) {
            Ok(answer) => match unhex(text(&answer, "data")) {
                Some(data) => return Ok(data),
                None => last = Fault::titled("Unreadable Answer", "The server with the records of this name sent an answer that cannot be read."),
            },
            Err(fault) => last = fault,
        }
    }
    Err(last)
}

/// The data that the resolver returns in the end, or `None` when there is no record.
async fn ask(mut data: Vec<u8>) -> Result<Option<Vec<u8>>, Fault> {
    for _ in 0..HOPS {
        let error = match call(&data).await? {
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

fn base58(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    let zeros = bytes.iter().take_while(|byte| **byte == 0).count();
    let digits = BigUint::from_bytes_be(bytes).to_radix_be(58);
    let digits = digits.iter().skip_while(|digit| **digit == 0).filter_map(|digit| LETTERS.get(usize::from(*digit)));
    std::iter::repeat_n(&b'1', zeros).chain(digits).map(|letter| char::from(*letter)).collect()
}

/// A content hash as an address: IPFS, IPNS or Swarm, otherwise its bytes.
fn content(bytes: &[u8]) -> String {
    // After the prefix come the kind of hash, its length, and the hash.
    let hash = |prefix: &[u8]| bytes.strip_prefix(prefix).filter(|hash| hash.get(1).is_some_and(|size| hash.len() == usize::from(*size) + 2));
    if let Some(hash) = hash(&[0xe3, 0x01, 0x01, 0x70]) {
        return format!("ipfs://{}", base58(hash));
    }
    if let Some(hash) = hash(&[0xe5, 0x01, 0x01, 0x72]) {
        return format!("ipns://{}", base58(hash));
    }
    match bytes.strip_prefix(&[0xe4, 0x01, 0x01, 0xfa, 0x01, 0x1b, 0x20]) {
        Some(hash) if hash.len() == 32 => format!("bzz://{}", hex(hash).trim_start_matches("0x")),
        _ => hex(bytes),
    }
}

/// One record as text, or `None` when the name does not have it.
pub async fn record(name: &str, record: &str) -> Result<Option<String>, Fault> {
    let node = node(name);
    let question = match record {
        "address" => encode(selector::ADDR, &[Part::Word(node)]),
        "contenthash" => encode(selector::CONTENT, &[Part::Word(node)]),
        key => encode(selector::TEXT, &[Part::Word(node), Part::Bytes(key.as_bytes())]),
    };
    let found = ask(encode(selector::RESOLVE, &[Part::Bytes(&dns(name)), Part::Bytes(&question)])).await?;
    let Some(answer) = found.as_deref().and_then(|data| bytes_at(data, 0, 0)) else { return Ok(None) };
    Ok(match record {
        "address" => answer.get(12..32).filter(|address| address.iter().any(|b| *b != 0)).map(checksum),
        "contenthash" => bytes_at(answer, 0, 0).filter(|bytes| !bytes.is_empty()).map(content),
        _ => bytes_at(answer, 0, 0).map(|bytes| String::from_utf8_lossy(bytes).trim().to_owned()).filter(|text| !text.is_empty()),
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
            (selector::TEXT, "text(bytes32,string)"),
            (selector::CONTENT, "contenthash(bytes32)"),
            (selector::OFFCHAIN, "OffchainLookup(address,string[],bytes,bytes4,bytes)"),
        ] {
            assert_eq!(selector, keccak(text.as_bytes())[..4], "{text}");
        }
    }

    #[test]
    fn content_hashes_become_addresses() {
        // The example of EIP-1577.
        let ipfs = unhex("0xe3010170122029f2d17be6139079dc48696d1f582a8530eb9805b561eda517e22a892c7e3f1f").unwrap();
        assert_eq!(content(&ipfs), "ipfs://QmRAQB6YaCyidP37UdDnjFY5vQuiBrcqdyoW1CuDgwxkD4");
        assert_eq!((content(&[0xe3, 0x01, 0x01, 0x70]), content(&[]), base58(&[0, 0, 1])), ("0xe3010170".into(), "0x".into(), "112".into()));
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
