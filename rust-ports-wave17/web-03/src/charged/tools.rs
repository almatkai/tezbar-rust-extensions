//! The Starknet utilities: which values each of them needs and what it answers.
use super::{literal::Literal, numbers as n};
use crate::kit;
use num_bigint::BigUint;
use serde_json::{json, Value};
use starknet_types_core::felt::Felt;
use tezbar_port_kit::ui;

/// How a value is entered.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Number,
    Text,
    /// A list of numbers.
    Numbers,
    /// Values of a constructor, also nested.
    Values,
    Json,
    /// A percentage as a decimal number.
    Share,
    Network,
}

pub struct Tool {
    pub id: &'static str,
    pub section: &'static str,
    pub title: &'static str,
    /// The names of the values, what they are, and whether they are needed.
    pub inputs: &'static [(&'static str, Kind, bool)],
}

use Kind::{Json, Network, Number, Numbers, Share, Text, Values};

const fn tool(id: &'static str, section: &'static str, title: &'static str, inputs: &'static [(&'static str, Kind, bool)]) -> Tool {
    Tool { id, section, title, inputs }
}

pub const TOOLS: [Tool; 16] = [
    tool("selector", "Hash", "Get Selector From Name", &[("funcName", Text, true)]),
    tool("legacy", "Hash", "Get Class Hash from Legacy Contract", &[("contract", Json, true)]),
    tool("casm", "Hash", "Get Class Hash from Casm", &[("casm", Json, true)]),
    tool("sierra", "Hash", "Get Class Hash from Sierra", &[("sierra", Json, true)]),
    tool(
        "address",
        "Hash",
        "Calculate Contract Address From Hash",
        &[("salt", Number, true), ("classHash", Number, true), ("constructorCalldata", Values, true), ("deployerAddress", Number, true)],
    ),
    tool(
        "invoke",
        "Hash",
        "Calculate Transaction Hash",
        &[("contractAddress", Number, true), ("version", Number, true), ("calldata", Numbers, true), ("maxFee", Number, true), ("chainId", Network, true), ("nonce", Number, true)],
    ),
    tool(
        "declare",
        "Hash",
        "Calculate Declare Transaction Hash",
        &[
            ("classHash", Number, true),
            ("senderAddress", Number, true),
            ("version", Number, true),
            ("maxFee", Number, true),
            ("chainId", Network, true),
            ("nonce", Number, true),
            ("compiledClassHash", Number, false),
        ],
    ),
    tool(
        "deploy",
        "Hash",
        "Calculate Deploy Account Transaction Hash",
        &[
            ("contractAddress", Number, true),
            ("classHash", Number, true),
            ("constructorCalldata", Numbers, true),
            ("salt", Number, true),
            ("version", Number, true),
            ("maxFee", Number, true),
            ("chainId", Network, true),
            ("nonce", Number, true),
        ],
    ),
    tool("storage", "Hash", "Get storage address from name", &[("input", Text, true), ("args", Numbers, false)]),
    tool("random", "Stark", "Generate random address", &[]),
    tool("fee", "Stark", "Estimated Fee To Max Fee", &[("estimatedFee", Number, true), ("overhead", Share, false)]),
    tool("from-u256", "U256", "U256 to BN", &[("uint256", Json, true)]),
    tool("to-u256", "U256", "BN to U256", &[("bignumber", Number, true)]),
    tool("chains", "Constants", "Get all chains", &[]),
    tool("udc", "Constants", "Get UDC address", &[]),
    tool("urls", "Constants", "Base urls for all networks", &[]),
];

/// The networks starknet.js knows, and the names the chain ids are made of.
pub const NETWORKS: [&str; 3] = ["SN_MAIN", "SN_SEPOLIA", "SN_GOERLI"];

pub fn hint(kind: Kind) -> &'static str {
    match kind {
        Number => "1 or 0x1",
        Text => "transfer",
        Numbers => "[1, 2]",
        Values => "[1, \"0x2\"]",
        Json => "{ … }",
        Share => "0.5",
        Network => "",
    }
}

/// The values of the form, checked one by one.
struct Inputs<'a> {
    values: &'a Value,
    errors: Vec<(String, String)>,
}

impl Inputs<'_> {
    fn text(&self, name: &str) -> &str {
        ui::text(self.values, name).trim()
    }

    fn get<T: Default>(&mut self, name: &str, read: impl FnOnce(&str) -> Result<T, String>) -> T {
        let result = match self.text(name) {
            "" => Err(format!("{name} is needed")),
            raw => read(raw),
        };
        result.unwrap_or_else(|error| {
            self.errors.push((name.into(), error));
            T::default()
        })
    }

    fn felt(&mut self, name: &str) -> Felt {
        self.get(name, n::number)
    }

    fn felts(&mut self, name: &str) -> Vec<Felt> {
        self.get(name, |raw| Literal::read(raw)?.list().ok_or("Write a list such as [1, 2]")?.iter().map(n::number_in).collect())
    }

    fn json<T: Default>(&mut self, name: &str, read: impl FnOnce(&Literal) -> Result<T, String>) -> T {
        self.get(name, |raw| read(&Literal::read(raw)?))
    }

    fn network(&mut self, name: &str) -> Felt {
        self.get(name, |raw| match NETWORKS.contains(&raw) {
            true => n::felt(&n::encode_text(raw)?),
            false => Err("Choose a network".into()),
        })
    }
}

/// What a tool answers, or the fields to correct.
pub fn run(id: &str, values: &Value) -> Result<String, Vec<(String, String)>> {
    let mut form = Inputs { values, errors: vec![] };
    let hash = |felt: Felt| n::hex(&felt.to_biguint());
    // A problem that belongs to no single field.
    let failed = |message: String| vec![(String::new(), message)];
    let answer = match id {
        "selector" => form.get("funcName", |name| Ok(n::hex(&n::selector(name)))),
        "legacy" => hash(form.json("contract", n::legacy_class)),
        "casm" => hash(form.json("casm", n::compiled_class)),
        "sierra" => hash(form.json("sierra", n::sierra_class)),
        "address" => {
            let (salt, class) = (form.felt("salt"), form.felt("classHash"));
            let calldata = form.json("constructorCalldata", compile);
            let deployer = form.felt("deployerAddress");
            n::hex(&n::contract_address(salt, class, &calldata, deployer).map_err(failed)?)
        }
        "invoke" => {
            let (address, version, calldata) = (form.felt("contractAddress"), form.felt("version"), form.felts("calldata"));
            let (fee, chain, nonce) = (form.felt("maxFee"), form.network("chainId"), form.felt("nonce"));
            hash(n::transaction("invoke", version, address, &calldata, fee, chain, &[nonce]).map_err(failed)?)
        }
        "declare" => {
            let (class, sender, version) = (form.felt("classHash"), form.felt("senderAddress"), form.felt("version"));
            let (fee, chain) = (form.felt("maxFee"), form.network("chainId"));
            let mut more = vec![form.felt("nonce")];
            if !form.text("compiledClassHash").is_empty() {
                more.push(form.felt("compiledClassHash"));
            }
            hash(n::transaction("declare", version, sender, &[class], fee, chain, &more).map_err(failed)?)
        }
        "deploy" => {
            let address = form.felt("contractAddress");
            let mut calldata = vec![form.felt("classHash"), form.felt("salt")];
            calldata.extend(form.felts("constructorCalldata"));
            let (version, fee, chain, nonce) = (form.felt("version"), form.felt("maxFee"), form.network("chainId"), form.felt("nonce"));
            hash(n::transaction("deploy_account", version, address, &calldata, fee, chain, &[nonce]).map_err(failed)?)
        }
        "storage" => {
            let mut address = form.get("input", |name| n::felt(&n::selector(name)));
            if !form.text("args").is_empty() {
                for key in form.felts("args") {
                    address = n::pair(address, key);
                }
            }
            hash(address)
        }
        "random" => n::hex(&n::random_address().map_err(failed)?),
        "fee" => {
            let fee = form.get("estimatedFee", whole);
            let percent = if form.text("overhead").is_empty() { 150 } else { form.get("overhead", percent) };
            n::hex(&(fee * percent / 100u32))
        }
        "from-u256" => form.json("uint256", |value| {
            let half = |name| match value.get(name) {
                Some(Literal::Number(raw) | Literal::Text(raw)) => whole(raw),
                _ => Err("Write {\"low\": 1, \"high\": 0}".into()),
            };
            Ok(n::hex(&((half("high")? << 128u32) + half("low")?)))
        }),
        "to-u256" => form.get("bignumber", |raw| {
            let value = whole(raw)?;
            if value >= n::power(256) {
                return Err("Number is too large".into());
            }
            let (low, high) = n::split(&value);
            Ok(format!("{{\"low\":\"{}\",\"high\":\"{}\"}}", n::hex(&low), n::hex(&high)))
        }),
        "chains" => {
            let ids = NETWORKS.map(|name| Ok(format!("\"{name}\":\"{}\"", n::hex(&n::encode_text(name)?))));
            format!("{{{}}}", ids.into_iter().collect::<Result<Vec<_>, _>>().map_err(failed)?.join(","))
        }
        "udc" => json!({"ADDRESS": "0x041a78e741e5af2fec34b695679bc6891742439f7afb8484ecd7766661ad02bf", "ENTRYPOINT": "deployContract"}).to_string(),
        "urls" => json!({
            "SN_MAIN": "https://alpha-mainnet.starknet.io", "SN_SEPOLIA": "https://alpha-sepolia.starknet.io", "SN_GOERLI": "https://alpha4.starknet.io",
        })
        .to_string(),
        _ => return Err(failed("This tool does not exist".into())),
    };
    if form.errors.is_empty() { Ok(answer) } else { Err(form.errors) }
}

fn whole(raw: &str) -> Result<BigUint, String> {
    n::parse(raw).ok_or_else(|| format!("“{}” is not a number such as 12 or 0x1f", n::short(raw)))
}

/// 0.5 more is 150 percent.
fn percent(raw: &str) -> Result<u64, String> {
    let share: Option<f64> = raw.parse().ok().filter(|share| (0.0..=1_000_000.0).contains(share));
    let percent = share.map(|share| format!("{:.0}", ((1.0 + share) * 100.0).round()));
    percent.and_then(|percent| percent.parse().ok()).ok_or_else(|| "Write the extra share as 0.5 for 50 percent".into())
}

/// The values of a constructor as felts. Lists start with their length, but not the outermost.
fn compile(values: &Literal) -> Result<Vec<Felt>, String> {
    let mut felts = vec![];
    match values {
        Literal::List(items) => items.iter().try_for_each(|item| flatten(item, &mut felts))?,
        Literal::Object(fields) => fields.iter().try_for_each(|(_, value)| flatten(value, &mut felts))?,
        _ => return Err("Write a list such as [1, \"0x2\"]".into()),
    }
    Ok(felts)
}

fn flatten(value: &Literal, felts: &mut Vec<Felt>) -> Result<(), String> {
    match value {
        Literal::List(items) => {
            felts.push(Felt::from(items.len()));
            items.iter().try_for_each(|item| flatten(item, felts))
        }
        Literal::Object(fields) => fields.iter().try_for_each(|(_, value)| flatten(value, felts)),
        Literal::Text(text) if n::parse(text).is_none() && text.chars().count() > 31 => {
            let parts = pieces(text)?;
            felts.push(Felt::from(parts.len()));
            felts.extend(parts);
            Ok(())
        }
        other => {
            felts.push(simple(other)?);
            Ok(())
        }
    }
}

/// A number, `true`, `false` or a short text. “-1” and “1.5” are mistakes, not texts.
pub fn simple(value: &Literal) -> Result<Felt, String> {
    let odd = |text: &str| text.starts_with(|c: char| c == '-' || c.is_ascii_digit()) && text.trim().parse::<f64>().is_ok();
    match value {
        Literal::Bool(value) => Ok(Felt::from(*value)),
        Literal::Text(text) if n::parse(text).is_none() && !odd(text) => n::felt(&n::encode_text(text)?),
        other => n::number_in(other),
    }
}

/// A long text as short strings of 31 characters.
pub fn pieces(text: &str) -> Result<Vec<Felt>, String> {
    if !text.is_ascii() {
        return n::encode_text(text).map(|_| vec![]);
    }
    text.as_bytes().chunks(31).map(|chunk| n::felt(&BigUint::from_bytes_be(chunk))).collect()
}

/// The rows of a tool's form.
pub fn fields(tool: &Tool, screen: &Value) -> Vec<Value> {
    let field = |(name, kind, needed): &(&str, Kind, bool)| {
        let widget = match kind {
            Number | Text | Share => "TextField",
            Numbers | Values | Json => "TextArea",
            Network => "Dropdown",
        };
        let extra = match kind {
            Network => json!({"options": NETWORKS.map(|name| [name, name])}),
            _ => json!({"placeholder": hint(*kind), "required": needed}),
        };
        kit::field(widget, name, name, screen, json!(if *kind == Network { NETWORKS[0] } else { "" }), extra)
    };
    tool.inputs.iter().map(field).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_answers() {
        // Again the answers of starknet.js 5.29.0.
        let cases = [
            ("selector", json!({"funcName": "transfer"}), "0x83afd3f4caedc6eebf44246fe54e38c95e3179a5ec9ea81740eca5b482d12e"),
            ("address", json!({"salt": "0x1", "classHash": "0x2", "constructorCalldata": "[3, '0x4']", "deployerAddress": "0"}), "0x6a9108d7c276dc7a0eef2cd4974a27543fc2807f20c0827ee6563e89cb6d7f6"),
            (
                "address",
                json!({"salt": "1", "classHash": "2", "constructorCalldata": "{ a: 3, b: { low: 4, high: 5 }, c: [6, 7], d: \"hi\" }", "deployerAddress": "0"}),
                "0x1bae3f0d5a942e7bf92c475eaee51af4734e09af68ab93ad9102c245347d8a",
            ),
            ("invoke", json!({"contractAddress": "0x1", "version": "0x1", "calldata": "[1, \"2\"]", "maxFee": "3", "chainId": "SN_GOERLI", "nonce": "4"}), "0x3c773ede07c77b9659e4af65f565f5382f4cbf0ec490c85e85a647c58e3aa22"),
            ("declare", json!({"classHash": "5", "senderAddress": "6", "version": "1", "maxFee": "3", "chainId": "SN_GOERLI", "nonce": "4"}), "0x43b8e767ee7cec6aff81402f18cd0abb0af400c1f70e5d8f7fe20ceb264ad8a"),
            (
                "declare",
                json!({"classHash": "5", "senderAddress": "6", "version": "2", "maxFee": "3", "chainId": "SN_GOERLI", "nonce": "4", "compiledClassHash": "9"}),
                "0x3265eb03c20ab26f88d84888bf54ddc5b88e4f4b763169b67c62c7b75d6351b",
            ),
            (
                "deploy",
                json!({"contractAddress": "1", "classHash": "2", "constructorCalldata": "[3, 4]", "salt": "5", "version": "1", "maxFee": "6", "chainId": "SN_GOERLI", "nonce": "7"}),
                "0x40299a42ffb2fd66bcb73379137e70899fe78a2a73a1c65543500b972f30187",
            ),
            ("storage", json!({"input": "ERC20_balances", "args": "[0x123]"}), "0x709c6298f62a9011c05499b9f5ccce4ecc3e0753e48096edef484c409c25181"),
            ("fee", json!({"estimatedFee": "1000"}), "0x5dc"),
            ("fee", json!({"estimatedFee": "1000", "overhead": "0.7"}), "0x6a4"),
            ("fee", json!({"estimatedFee": "123456789012345678901"}), "0xa09f5ef41c6d1a24f"),
            ("from-u256", json!({"uint256": "{low: '1', high: '0x2'}"}), "0x200000000000000000000000000000001"),
            ("to-u256", json!({"bignumber": "0x200000000000000000000000000000001"}), "{\"low\":\"0x1\",\"high\":\"0x2\"}"),
            ("chains", json!({}), "{\"SN_MAIN\":\"0x534e5f4d41494e\",\"SN_SEPOLIA\":\"0x534e5f5345504f4c4941\",\"SN_GOERLI\":\"0x534e5f474f45524c49\"}"),
        ];
        for (id, values, wanted) in cases {
            assert_eq!(run(id, &values).as_deref(), Ok(wanted), "{id} {values}");
        }
        for tool in &TOOLS {
            // Without values a tool names each field it needs, and nothing else.
            let needed: Vec<&str> = tool.inputs.iter().filter(|(_, _, needed)| *needed).map(|(name, ..)| *name).collect();
            let mut missing: Vec<String> = run(tool.id, &json!({})).err().unwrap_or_default().into_iter().map(|(name, _)| name).collect();
            missing.sort_by_key(|name| needed.iter().position(|needed| needed == name));
            assert_eq!(missing, needed, "{}", tool.id);
        }
    }

    #[test]
    fn mistakes_belong_to_a_field() {
        for (id, values, field) in [
            ("to-u256", json!({"bignumber": n::power(256).to_string()}), "bignumber"),
            ("to-u256", json!({"bignumber": "-1"}), "bignumber"),
            ("from-u256", json!({"uint256": "5"}), "uint256"),
            ("casm", json!({"casm": "{}"}), "casm"),
            ("fee", json!({"estimatedFee": "1", "overhead": "NaN"}), "overhead"),
            ("storage", json!({"input": "a", "args": "7"}), "args"),
        ] {
            let errors = run(id, &values).unwrap_err();
            assert_eq!(errors.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), [field], "{id}");
        }
        assert!(run("nothing", &json!({})).is_err());
    }

    #[test]
    fn constructor_values_are_flattened() {
        let felts = |raw: &str| compile(&Literal::read(raw).unwrap()).map(|felts| felts.iter().map(|felt| felt.to_biguint().to_string()).collect::<Vec<_>>());
        assert_eq!(felts("[[1, [2]], true, {b: 5, a: 6}, []]").unwrap(), ["2", "1", "1", "2", "1", "5", "6", "0"]);
        assert_eq!(felts(&format!("['{}b']", "a".repeat(31))).unwrap()[..1], ["2"]);
        assert!(felts("5").is_err() && felts("[null]").is_err() && felts("['é']").is_err() && felts("[-1]").is_err());
    }
}
