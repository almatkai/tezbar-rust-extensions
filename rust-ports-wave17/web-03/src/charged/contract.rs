//! What a contract offers, and how the values of its functions become felts and back.
//! It knows the types of Cairo 0 and of Cairo 1.
use super::{literal::Literal, numbers as n, tools};
use crate::kit;
use num_bigint::BigUint;
use serde_json::{json, Map, Value};
use starknet_types_core::felt::Felt;
use std::cell::Cell;
use tezbar_port_kit::ui::text;

const U256: &str = "core::integer::u256";
const BYTES: &str = "core::byte_array::ByteArray";
/// No sensible call has more values, and types cannot make the program run forever.
const MOST: usize = 50_000;

/// The functions, structs and enums of an ABI, also those of its interfaces.
pub fn compact(abi: &Value) -> Option<Value> {
    let read;
    let abi = match abi {
        Value::String(raw) => {
            read = serde_json::from_str::<Value>(raw).ok()?;
            &read
        }
        abi => abi,
    };
    let list = |entry: &Value, field: &str| -> Value { kit::array(&entry[field]).iter().map(|item| json!({"name": text(item, "name"), "type": text(item, "type")})).collect() };
    let (mut functions, mut structs, mut enums) = (vec![], Map::new(), Map::new());
    let inner = abi.as_array()?.iter().flat_map(|entry| std::iter::once(entry).chain(kit::array(&entry["items"])));
    for entry in inner {
        let name = text(entry, "name");
        match text(entry, "type") {
            "function" if !name.is_empty() && functions.len() < 2000 => {
                let read = entry["stateMutability"] == "view" || entry["state_mutability"] == "view";
                functions.push(json!({"name": name, "read": read, "inputs": list(entry, "inputs"), "outputs": list(entry, "outputs")}));
            }
            "struct" => drop(structs.insert(name.into(), list(entry, "members"))),
            "enum" => drop(enums.insert(name.into(), list(entry, "variants"))),
            _ => {}
        }
    }
    Some(json!({"functions": functions, "structs": structs, "enums": enums}))
}

/// In Cairo 0 a list comes after its length, which nobody has to type.
fn is_length(all: &[Value], index: usize) -> bool {
    let Some(list) = text(&all[index], "name").strip_suffix("_len") else { return false };
    all.get(index + 1).is_some_and(|next| text(next, "name") == list && text(next, "type").ends_with('*'))
}

/// The values a function needs.
pub fn inputs(function: &Value) -> Vec<&Value> {
    let all = kit::array(&function["inputs"]);
    all.iter().enumerate().filter(|(index, _)| !is_length(all, *index)).map(|(_, input)| input).collect()
}

/// Whether one line is enough to write a value of this type.
pub fn is_simple(kind: &str) -> bool {
    kind == "felt" || kind == "core::felt252" || kind == "Uint256" || kind == U256 || bits(kind).is_some() || signed_bits(kind).is_some() || kind == "core::bool"
}

fn bits(kind: &str) -> Option<u32> {
    Some(match kind {
        "core::starknet::contract_address::ContractAddress" | "core::starknet::class_hash::ClassHash" => 251,
        "core::starknet::eth_address::EthAddress" => 160,
        _ => kind.strip_prefix("core::integer::u")?.parse().ok().filter(|bits| [8, 16, 32, 64, 128].contains(bits))?,
    })
}

fn signed_bits(kind: &str) -> Option<u32> {
    kind.strip_prefix("core::integer::i")?.parse().ok().filter(|bits| [8, 16, 32, 64, 128].contains(bits))
}

/// The type of the items of a list.
fn item_of(kind: &str) -> Option<&str> {
    let list = kind.strip_prefix("core::array::Array::<").or_else(|| kind.strip_prefix("core::array::Span::<"));
    list.and_then(|item| item.strip_suffix('>')).or_else(|| kind.strip_suffix('*'))
}

/// The names and types in a tuple. Names are empty unless the ABI has some.
fn tuple(kind: &str) -> Option<Vec<(&str, &str)>> {
    let inner = kind.strip_prefix('(')?.strip_suffix(')')?;
    let (mut parts, mut depth, mut start, mut colon) = (vec![], 0usize, 0, None);
    let bytes = inner.as_bytes();
    for at in 0..=bytes.len() {
        match bytes.get(at) {
            Some(b'(' | b'<' | b'[') => depth += 1,
            Some(b')' | b'>' | b']') => depth = depth.checked_sub(1)?,
            Some(b':') if depth == 0 && bytes.get(at + 1) != Some(&b':') && (at == 0 || bytes[at - 1] != b':') => colon = colon.or(Some(at)),
            Some(b',') | None if depth == 0 => {
                let (name, kind) = colon.map_or(("", &inner[start..at]), |colon| (&inner[start..colon], &inner[colon + 1..at]));
                if !kind.trim().is_empty() {
                    parts.push((name.trim(), kind.trim()));
                }
                (start, colon) = (at + 1, None);
            }
            _ => {}
        }
    }
    Some(parts)
}

/// What was typed for a value of a type: JSON where it helps, otherwise the text itself.
fn typed(kind: &str, raw: &str) -> Literal {
    let as_text = matches!(kind, "felt" | "core::felt252" | "core::bytes_31::bytes31") || kind == BYTES && !raw.starts_with('{');
    let plain = || Literal::Text(raw.to_owned());
    if as_text { plain() } else { Literal::read(raw).unwrap_or_else(|_| plain()) }
}

pub struct Types<'a> {
    abi: &'a Value,
    left: Cell<usize>,
}

impl<'a> Types<'a> {
    pub fn new(abi: &'a Value) -> Self {
        Self { abi, left: Cell::new(MOST) }
    }

    fn step(&self, depth: usize) -> Result<(), String> {
        let left = self.left.get().checked_sub(1).filter(|_| depth < 40).ok_or("This value is too large")?;
        self.left.set(left);
        Ok(())
    }

    fn members(&self, group: &str, kind: &str) -> Option<&'a [Value]> {
        self.abi[group].get(kind).map(kit::array)
    }

    /// The calldata for the values of a form, or what is wrong with each of them.
    pub fn calldata(&self, function: &Value, value: impl Fn(usize) -> String) -> Result<Vec<Felt>, Vec<(usize, String)>> {
        let (mut felts, mut errors) = (vec![], vec![]);
        for (index, input) in inputs(function).into_iter().enumerate() {
            let (name, kind, raw) = (text(input, "name"), text(input, "type").trim(), value(index));
            let result = match raw.trim() {
                "" => Err("A value is needed".into()),
                raw => self.encode(kind, &typed(kind, raw), 0, &mut felts),
            };
            errors.extend(result.err().map(|error| (index, format!("{}: {error}", n::short(name)))));
        }
        if errors.is_empty() { Ok(felts) } else { Err(errors) }
    }

    fn encode(&self, kind: &str, value: &Literal, depth: usize, out: &mut Vec<Felt>) -> Result<(), String> {
        self.step(depth)?;
        let kind = kind.trim().trim_start_matches('@');
        let digits = match value {
            Literal::Number(raw) | Literal::Text(raw) => Some(raw.trim()),
            _ => None,
        };
        let number = || digits.and_then(n::parse).ok_or_else(|| "Write a whole number such as 12 or 0x1f".to_owned());
        if let Some(item) = item_of(kind) {
            return match value {
                Literal::List(items) => {
                    out.push(Felt::from(items.len()));
                    items.iter().try_for_each(|value| self.encode(item, value, depth + 1, out))
                }
                Literal::Text(long) if matches!(item, "felt" | "core::felt252" | "core::bytes_31::bytes31") => {
                    let parts = tools::pieces(long)?;
                    out.push(Felt::from(parts.len()));
                    out.extend(parts);
                    Ok(())
                }
                _ => Err("Write a list such as [1, 2]".into()),
            };
        }
        if let Some(parts) = tuple(kind) {
            let values: Vec<&Literal> = match value {
                Literal::List(items) => items.iter().collect(),
                Literal::Object(fields) => fields.iter().map(|(_, value)| value).collect(),
                _ => vec![],
            };
            if values.len() != parts.len() {
                return Err(format!("Write a list of {} values", parts.len()));
            }
            return parts.iter().zip(values).try_for_each(|((_, kind), value)| self.encode(kind, value, depth + 1, out));
        }
        if let (U256 | "Uint256", Some(_)) = (kind, digits) {
            let value = number()?;
            if value >= n::power(256) {
                return Err("This number needs more than 256 bits".into());
            }
            let (low, high) = n::split(&value);
            out.extend([n::felt(&low)?, n::felt(&high)?]);
            return Ok(());
        }
        if let Some(bits) = bits(kind) {
            let value = number()?;
            if value >= n::power(bits) {
                return Err(format!("This number needs more than {bits} bits"));
            }
            out.push(n::felt(&value)?);
            return Ok(());
        }
        if let Some(bits) = signed_bits(kind) {
            let below = digits.and_then(|raw| raw.strip_prefix('-'));
            let value = below.map_or_else(number, |raw| n::parse(raw).ok_or_else(|| "Write a whole number such as -12".to_owned()))?;
            let limit = n::power(bits - 1);
            if value > limit || (value == limit && below.is_none()) {
                return Err(format!("This number needs more than {bits} bits"));
            }
            out.push(if below.is_some() { -n::felt(&value)? } else { n::felt(&value)? });
            return Ok(());
        }
        if kind == "core::bool" {
            let value = match value {
                Literal::Bool(value) => *value,
                _ => match digits {
                    Some("0") => false,
                    Some("1") => true,
                    _ => return Err("Write true or false".into()),
                },
            };
            out.push(Felt::from(value));
            return Ok(());
        }
        if let (BYTES, Literal::Text(long)) = (kind, value) {
            let (words, rest) = long.as_bytes().as_chunks::<31>();
            out.push(Felt::from(words.len()));
            for word in words {
                out.push(n::felt(&BigUint::from_bytes_be(word))?);
            }
            out.extend([n::felt(&BigUint::from_bytes_be(rest))?, Felt::from(rest.len())]);
            return Ok(());
        }
        if let Some(members) = self.members("structs", kind) {
            for member in members {
                let name = text(member, "name");
                let value = value.get(name).ok_or_else(|| format!("Write an object with a value for “{}”", n::short(name)))?;
                self.encode(text(member, "type"), value, depth + 1, out)?;
            }
            return Ok(());
        }
        if let Some(variants) = self.members("enums", kind) {
            let (name, inner) = match value {
                Literal::Text(name) => (name.as_str(), &Literal::Null),
                Literal::Object(fields) if fields.len() == 1 => (fields[0].0.as_str(), &fields[0].1),
                _ => ("", &Literal::Null),
            };
            let Some((index, variant)) = variants.iter().enumerate().find(|(_, variant)| text(variant, "name") == name) else {
                let names: Vec<&str> = variants.iter().take(12).map(|variant| text(variant, "name")).collect();
                return Err(format!("Write one of {}, with its value as {{\"{}\": 1}}", names.join(", "), names.first().unwrap_or(&"Name")));
            };
            out.push(Felt::from(index));
            return if text(variant, "type") == "()" { Ok(()) } else { self.encode(text(variant, "type"), inner, depth + 1, out) };
        }
        out.push(tools::simple(value)?);
        Ok(())
    }

    /// The answer of a function as JSON. Numbers are texts, so that no digit gets lost.
    pub fn answer(&self, function: &Value, felts: &[BigUint]) -> Result<Value, String> {
        let outputs = kit::array(&function["outputs"]);
        let mut felts = felts.iter();
        let mut found = Map::new();
        for (index, output) in outputs.iter().enumerate() {
            if is_length(outputs, index) {
                continue;
            }
            let (name, kind) = (text(output, "name"), text(output, "type"));
            let name = if name.is_empty() { index.to_string() } else { name.to_owned() };
            found.insert(name, self.decode(kind, &mut felts, 0)?);
        }
        if found.len() == 1 {
            return Ok(found.into_iter().next().map(|(_, value)| value).unwrap_or_default());
        }
        Ok(found.into())
    }

    fn decode<'f>(&self, kind: &str, felts: &mut impl Iterator<Item = &'f BigUint>, depth: usize) -> Result<Value, String> {
        self.step(depth)?;
        let kind = kind.trim().trim_start_matches('@');
        // A tuple without values takes nothing.
        if let Some(parts) = tuple(kind) {
            let named = parts.iter().all(|(name, _)| !name.is_empty()) && !parts.is_empty();
            let mut values = vec![];
            for (name, kind) in parts {
                values.push((name, self.decode(kind, felts, depth + 1)?));
            }
            return Ok(match named {
                true => values.into_iter().map(|(name, value)| (name.to_owned(), value)).collect::<Map<_, _>>().into(),
                false => values.into_iter().map(|(_, value)| value).collect(),
            });
        }
        if let Some(variants) = self.members("enums", kind).filter(|_| kind != "core::bool") {
            let index = usize::try_from(next(felts)?).ok();
            let variant = index.and_then(|index| variants.get(index)).ok_or("The answer does not fit the types of the contract")?;
            let name = text(variant, "name");
            return Ok(match text(variant, "type") {
                "()" => json!(name),
                kind => json!({name: self.decode(kind, felts, depth + 1)?}),
            });
        }
        if let (Some(members), None) = (self.members("structs", kind), bits(kind).or((kind == U256).then_some(256))) {
            let mut fields = Map::new();
            for member in members {
                fields.insert(text(member, "name").into(), self.decode(text(member, "type"), felts, depth + 1)?);
            }
            let fields = Value::Object(fields);
            return Ok(if kind == BYTES { bytes(&fields).map_or(fields, Value::String) } else { fields });
        }
        let first = next(felts)?;
        if let Some(item) = item_of(kind) {
            let length = usize::try_from(first).ok().filter(|length| *length <= MOST).ok_or("The answer is too large")?;
            return (0..length).map(|_| self.decode(item, felts, depth + 1)).collect();
        }
        if kind == U256 {
            let high = next(felts)?;
            return Ok(json!(((high << 128u32) + first).to_string()));
        }
        if kind == "core::bool" {
            return Ok(json!(first != BigUint::ZERO));
        }
        // Numbers below zero are at the end of the range of a felt.
        let below = signed_bits(kind).filter(|bits| first > n::power(*bits)).and_then(|_| (first <= n::prime()).then(|| n::prime() - &first));
        Ok(json!(below.map_or_else(|| first.to_string(), |value| format!("-{value}"))))
    }
}

fn next<'f>(felts: &mut impl Iterator<Item = &'f BigUint>) -> Result<BigUint, String> {
    felts.next().cloned().ok_or_else(|| "The answer is shorter than the contract says".into())
}

/// The text in a ByteArray.
fn bytes(fields: &Value) -> Option<String> {
    let word = |value: &Value, length: usize| -> Option<Vec<u8>> {
        let bytes = n::parse(value.as_str()?)?.to_bytes_be();
        let bytes = if bytes == [0] { vec![] } else { bytes };
        let missing = length.checked_sub(bytes.len())?;
        Some([vec![0; missing], bytes].concat())
    };
    let mut all = vec![];
    for part in kit::array(&fields["data"]) {
        all.extend(word(part, 31)?);
    }
    let rest = text(fields, "pending_word_len").parse().ok().filter(|length| *length < 31)?;
    all.extend(word(&fields["pending_word"], rest)?);
    String::from_utf8(all).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn abi() -> Value {
        let u256 = json!([{"name": "low", "type": "core::integer::u128"}, {"name": "high", "type": "core::integer::u128"}]);
        let raw = json!([
            {"type": "impl", "name": "I", "interface_name": "m::I"},
            {"type": "interface", "name": "m::I", "items": [{"type": "function", "name": "get", "inputs": [], "outputs": [{"type": "core::integer::u256"}], "state_mutability": "view"}]},
            {"type": "struct", "name": "m::P", "members": [{"name": "x", "type": "core::felt252"}, {"name": "y", "type": "core::integer::u256"}]},
            {"type": "struct", "name": "core::integer::u256", "members": u256},
            {"type": "struct", "name": BYTES, "members": [{"name": "data", "type": "core::array::Array::<core::bytes_31::bytes31>"},
                {"name": "pending_word", "type": "core::felt252"}, {"name": "pending_word_len", "type": "core::internal::bounded_int::BoundedInt::<0, 30>"}]},
            {"type": "enum", "name": "core::bool", "variants": [{"name": "False", "type": "()"}, {"name": "True", "type": "()"}]},
            {"type": "enum", "name": "core::option::Option::<core::integer::u8>", "variants": [{"name": "Some", "type": "core::integer::u8"}, {"name": "None", "type": "()"}]},
            {"type": "struct", "name": "m::Loop", "members": [{"name": "a", "type": "m::Loop"}, {"name": "b", "type": "m::Loop"}]},
            {"type": "function", "name": "put", "inputs": [{"name": "a", "type": "core::integer::u256"}, {"name": "l", "type": "core::array::Array::<m::P>"},
                {"name": "b", "type": "core::bool"}, {"name": "t", "type": "(core::felt252, core::integer::u8)"}, {"name": "s", "type": "core::felt252"}], "outputs": [], "state_mutability": "external"},
        ]);
        compact(&json!(raw.to_string())).unwrap()
    }

    fn old() -> Value {
        compact(&json!([
            {"name": "Uint256", "type": "struct", "size": 2, "members": [{"name": "low", "offset": 0, "type": "felt"}, {"name": "high", "offset": 1, "type": "felt"}]},
            {"type": "function", "name": "transfer", "inputs": [{"name": "to", "type": "felt"}, {"name": "amount", "type": "Uint256"}], "outputs": [{"name": "ok", "type": "felt"}]},
            {"type": "function", "name": "many", "inputs": [{"name": "data_len", "type": "felt"}, {"name": "data", "type": "felt*"}], "outputs": [{"name": "r_len", "type": "felt"}, {"name": "r", "type": "felt*"}, {"name": "u", "type": "Uint256"}]},
        ]))
        .unwrap()
    }

    fn call(abi: &Value, function: usize, values: &[&str]) -> Result<Vec<String>, Vec<(usize, String)>> {
        let felts = Types::new(abi).calldata(&abi["functions"][function], |index| values[index].to_owned())?;
        Ok(felts.iter().map(|felt| felt.to_biguint().to_string()).collect())
    }

    fn one(abi: &Value, kind: &str, raw: &str) -> Result<Vec<String>, String> {
        let mut out = vec![];
        Types::new(abi).encode(kind, &typed(kind, raw), 0, &mut out)?;
        Ok(out.iter().map(|felt| felt.to_biguint().to_string()).collect())
    }

    // The first three are the answers of starknet.js 5.29.0 for the same calls.
    #[test]
    fn calldata_is_the_same_as_in_the_original() {
        let values = ["340282366920938463463374607431768211457", "[{\"x\":1,\"y\":2}]", "true", "[3, 4]", "hi"];
        assert_eq!(call(&abi(), 1, &values).unwrap(), ["1", "1", "1", "1", "2", "0", "1", "3", "4", "26729"]);
        assert_eq!(call(&old(), 0, &["0x5", "7"]).unwrap(), ["5", "7", "0"]);
        assert_eq!(call(&old(), 1, &["[1, 2, 3]"]).unwrap(), ["3", "1", "2", "3"]);
    }

    #[test]
    fn only_values_in_range_are_sent() {
        let abi = abi();
        for (kind, raw, wanted) in [
            ("core::integer::u8", "255", &["255"][..]),
            ("core::integer::u128", "0xffffffffffffffffffffffffffffffff", &["340282366920938463463374607431768211455"]),
            ("core::integer::i8", "-1", &["3618502788666131213697322783095070105623107215331596699973092056135872020480"]),
            ("core::integer::i8", "127", &["127"]),
            ("core::bool", "0", &["0"]),
            ("core::felt252", "007", &["7"]),
            ("Uint256", "{\"low\": 1, \"high\": 2}", &["1", "2"]),
            ("core::option::Option::<core::integer::u8>", "{\"Some\": 5}", &["0", "5"]),
            ("core::option::Option::<core::integer::u8>", "None", &["1"]),
            (BYTES, "hello", &["0", "448378203247", "5"]),
            (BYTES, "5", &["0", "53", "1"]),
            ("core::array::Span::<core::array::Array::<core::integer::u8>>", "[[1], []]", &["2", "1", "1", "0"]),
            ("(a : felt, b : (felt, felt))", "{a: 1, b: [2, 3]}", &["1", "2", "3"]),
            ("()", "[]", &[]),
        ] {
            let kind_is_struct = if kind == "Uint256" { &old() } else { &abi };
            assert_eq!(one(kind_is_struct, kind, raw).as_deref(), Ok(&wanted.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()[..]), "{kind} {raw}");
        }
        let large = n::power(256).to_string();
        for (kind, raw) in [
            ("core::integer::u8", "256"),
            ("core::integer::u8", "-1"),
            ("core::integer::u8", "hi"),
            ("core::integer::i8", "128"),
            ("core::integer::i8", "-129"),
            (U256, large.as_str()),
            ("core::felt252", large.as_str()),
            ("core::felt252", "-1"),
            ("core::felt252", "1.5"),
            ("core::starknet::contract_address::ContractAddress", "alice"),
            ("core::bool", "yes"),
            ("core::array::Array::<core::integer::u8>", "[1, 300]"),
            ("core::array::Array::<core::integer::u8>", "5"),
            ("(felt, felt)", "[1]"),
            ("m::P", "{\"x\": 1}"),
            ("m::Loop", "{}"),
            ("core::option::Option::<core::integer::u8>", "Other"),
        ] {
            assert!(one(&abi, kind, raw).is_err(), "{kind} {raw}");
        }
        assert_eq!(call(&old(), 0, &["", "x"]).unwrap_err().iter().map(|(index, _)| *index).collect::<Vec<_>>(), [0, 1]);
    }

    fn answer(abi: &Value, outputs: Value, felts: &[u64]) -> Result<Value, String> {
        let felts: Vec<BigUint> = felts.iter().map(|felt| BigUint::from(*felt)).collect();
        Types::new(abi).answer(&json!({"outputs": outputs}), &felts)
    }

    #[test]
    fn answers_are_read_by_their_types() {
        let abi = abi();
        let one = |kind: &str, felts: &[u64]| answer(&abi, json!([{"type": kind}]), felts);
        assert_eq!(one(U256, &[1, 1]).unwrap(), "340282366920938463463374607431768211457");
        assert_eq!(one("core::array::Array::<m::P>", &[1, 7, 2, 0]).unwrap(), json!([{"x": "7", "y": "2"}]));
        assert_eq!(one("core::bool", &[1]).unwrap(), true);
        assert_eq!(one(BYTES, &[0, 0x0045_7468_6572, 5]).unwrap(), "Ether");
        assert_eq!(one("core::option::Option::<core::integer::u8>", &[0, 9]).unwrap(), json!({"Some": "9"}));
        assert_eq!(one("core::option::Option::<core::integer::u8>", &[1]).unwrap(), "None");
        assert_eq!(one("(core::felt252, core::bool)", &[3, 0]).unwrap(), json!(["3", false]));
        let below = Types::new(&abi).answer(&json!({"outputs": [{"type": "core::integer::i8"}]}), &[n::prime() - 5u32]).unwrap();
        assert_eq!(below, "-5");
        assert_eq!(Types::new(&old()).answer(&old()["functions"][1], &[2u32, 8, 9, 1, 0].map(BigUint::from)).unwrap(), json!({"r": ["8", "9"], "u": {"low": "1", "high": "0"}}));
    }

    #[test]
    fn wrong_answers_end_in_a_message() {
        let abi = abi();
        for (kind, felts) in [
            (U256, &[1][..]),
            ("core::array::Array::<()>", &[u64::MAX]),
            ("core::array::Array::<core::felt252>", &[5, 1]),
            ("core::option::Option::<core::integer::u8>", &[7]),
            ("m::Loop", &[1; 10]),
            ("core::felt252", &[]),
        ] {
            assert!(answer(&abi, json!([{"type": kind}]), felts).is_err(), "{kind}");
        }
        for strange in [json!("x"), json!({}), json!("{}"), json!(5)] {
            assert_eq!(compact(&strange), None);
        }
        assert_eq!(compact(&json!([1, {"type": "function"}, {"type": "function", "name": "f", "inputs": 5}])).unwrap()["functions"][0]["inputs"], json!([]));
        assert!(tuple("(a))").is_none() && tuple("(").is_none() && tuple("(a, b))").is_none());
    }
}
