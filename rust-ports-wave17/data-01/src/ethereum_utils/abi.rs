//! The contract ABI of Ethereum: types, encoding and decoding.
use num_bigint::{BigInt, BigUint, Sign};
use serde_json::Value;
use sha3::{Digest, Keccak256};

pub fn keccak(data: &[u8]) -> [u8; 32] {
    Keccak256::digest(data).into()
}

pub fn hex(data: &[u8]) -> String {
    data.iter().fold(String::from("0x"), |text, byte| text + &format!("{byte:02x}"))
}

/// Bytes written as hexadecimal digits, with or without `0x`.
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    let digits = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")).unwrap_or(text);
    if !digits.len().is_multiple_of(2) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..digits.len()).step_by(2).map(|at| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok()).collect()
}

/// The 20 bytes of an address, written with capitals that work as a checksum (EIP-55).
pub fn checksum(address: &[u8]) -> String {
    let plain = hex(address).split_off(2);
    let hash = keccak(plain.as_bytes());
    let capital = |(at, c): (usize, char)| {
        let nibble = hash.get(at / 2).map_or(0, |byte| if at % 2 == 0 { byte >> 4 } else { byte & 15 });
        if nibble > 7 { c.to_ascii_uppercase() } else { c }
    };
    "0x".chars().chain(plain.chars().enumerate().map(capital)).collect()
}

/// An address someone wrote. Capitals and small letters mixed must fit the checksum.
pub fn address(raw: &str) -> Result<Vec<u8>, String> {
    let bytes = unhex(raw).filter(|bytes| bytes.len() == 20).ok_or("This is not an address: it needs 40 hexadecimal digits")?;
    // `unhex` accepted it, so every character is one byte.
    let raw = raw.trim();
    let digits = raw.get(raw.len().saturating_sub(40)..).unwrap_or_default();
    let mixed = digits.bytes().any(|b| b.is_ascii_uppercase()) && digits.bytes().any(|b| b.is_ascii_lowercase());
    if mixed && !checksum(&bytes).ends_with(digits) {
        return Err("The checksum of this address is wrong. A character may have been mistyped.".into());
    }
    Ok(bytes)
}

// ---------------------------------------------------------------- types

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Uint(usize),
    Int(usize),
    Address,
    Bool,
    Fixed(usize),
    Bytes,
    Text,
    List(Box<Kind>, Option<usize>),
    Tuple(Vec<Field>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub kind: Kind,
    pub indexed: bool,
}

const DEPTH: usize = 12;
/// Values in one answer. Offsets may point to the same bytes again and again.
const VALUES: usize = 10_000;

impl Kind {
    fn parse(raw: &str, parts: &Value, depth: usize) -> Result<Self, String> {
        let unknown = || format!("The ABI has the type \"{}\", which is not supported", raw.chars().take(40).collect::<String>());
        if depth > DEPTH {
            return Err("The types in this ABI are nested too deeply".into());
        }
        if let Some((inner, count)) = raw.strip_suffix(']').and_then(|raw| raw.rsplit_once('[')) {
            let count = if count.is_empty() { None } else { Some(count.parse::<usize>().ok().filter(|count| *count <= VALUES).ok_or_else(unknown)?) };
            return Ok(Self::List(Box::new(Self::parse(inner, parts, depth + 1)?), count));
        }
        let size = |digits: &str, step: usize, most: usize| digits.parse::<usize>().ok().filter(|size| *size > 0 && size % step == 0 && *size <= most).ok_or_else(unknown);
        Ok(match raw {
            "address" => Self::Address,
            "bool" => Self::Bool,
            "string" => Self::Text,
            "bytes" => Self::Bytes,
            "function" => Self::Fixed(24),
            "uint" => Self::Uint(256),
            "int" => Self::Int(256),
            "tuple" => Self::Tuple(fields_at(parts, depth + 1)?),
            _ => {
                if let Some(bits) = raw.strip_prefix("uint") {
                    Self::Uint(size(bits, 8, 256)?)
                } else if let Some(bits) = raw.strip_prefix("int") {
                    Self::Int(size(bits, 8, 256)?)
                } else if let Some(count) = raw.strip_prefix("bytes") {
                    Self::Fixed(size(count, 1, 32)?)
                } else {
                    return Err(unknown());
                }
            }
        })
    }

    /// The name used in signatures.
    pub fn name(&self) -> String {
        match self {
            Self::Uint(bits) => format!("uint{bits}"),
            Self::Int(bits) => format!("int{bits}"),
            Self::Address => "address".into(),
            Self::Bool => "bool".into(),
            Self::Fixed(count) => format!("bytes{count}"),
            Self::Bytes => "bytes".into(),
            Self::Text => "string".into(),
            Self::List(inner, None) => format!("{}[]", inner.name()),
            Self::List(inner, Some(count)) => format!("{}[{count}]", inner.name()),
            Self::Tuple(fields) => format!("({})", names(fields)),
        }
    }

    pub fn dynamic(&self) -> bool {
        match self {
            Self::Bytes | Self::Text | Self::List(_, None) => true,
            Self::List(inner, Some(count)) => *count > 0 && inner.dynamic(),
            Self::Tuple(fields) => fields.iter().any(|field| field.kind.dynamic()),
            _ => false,
        }
    }

    /// Whether an event keeps only a hash of such a value among its topics.
    pub fn hashed(&self) -> bool {
        matches!(self, Self::Bytes | Self::Text | Self::List(..) | Self::Tuple(_))
    }

    /// Bytes in the first part of an encoding.
    fn head(&self) -> usize {
        match self {
            _ if self.dynamic() => 32,
            Self::List(inner, Some(count)) => inner.head().saturating_mul(*count),
            Self::Tuple(fields) => fields.iter().fold(0, |sum, field| sum.saturating_add(field.kind.head())),
            _ => 32,
        }
    }
}

fn names(fields: &[Field]) -> String {
    fields.iter().map(|field| field.kind.name()).collect::<Vec<_>>().join(",")
}

fn fields_at(inputs: &Value, depth: usize) -> Result<Vec<Field>, String> {
    inputs
        .as_array()
        .into_iter()
        .flatten()
        .map(|input| {
            let raw = input["type"].as_str().ok_or("An input of this ABI has no type")?;
            let kind = Kind::parse(raw.trim(), &input["components"], depth)?;
            Ok(Field { name: input["name"].as_str().unwrap_or_default().chars().take(100).collect(), kind, indexed: input["indexed"] == true })
        })
        .collect()
}

/// One entry of a contract's ABI.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub kind: String,
    pub name: String,
    pub inputs: Vec<Field>,
    pub anonymous: bool,
}

impl Entry {
    pub fn signature(&self) -> String {
        format!("{}({})", self.name, names(&self.inputs))
    }
}

/// Reads an ABI, also from the build file of a compiler, which has it under `abi`.
pub fn read(raw: &str) -> Result<Vec<Entry>, String> {
    const KINDS: [&str; 6] = ["function", "constructor", "event", "error", "fallback", "receive"];
    let json: Value = serde_json::from_str(raw).map_err(|_| "This is not valid JSON")?;
    let list = json.as_array().or_else(|| json["abi"].as_array()).ok_or("An ABI is a list in square brackets")?;
    list.iter()
        .map(|item| {
            // Old compilers leave the type of a function out.
            let kind = item["type"].as_str().unwrap_or("function");
            if !item.is_object() || !KINDS.contains(&kind) {
                return Err("This JSON is not an ABI".to_owned());
            }
            Ok(Entry { kind: kind.into(), name: item["name"].as_str().unwrap_or_default().chars().take(200).collect(), inputs: fields_at(&item["inputs"], 0)?, anonymous: item["anonymous"] == true })
        })
        .collect()
}

// ---------------------------------------------------------------- encoding

pub fn word(number: usize) -> [u8; 32] {
    let mut word = [0; 32];
    word[24..].copy_from_slice(&(number as u64).to_be_bytes());
    word
}

fn padded(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    out.resize(bytes.len().next_multiple_of(32), 0);
    out
}

/// A whole number, decimal or hexadecimal.
fn integer(raw: &str) -> Option<BigInt> {
    let raw = raw.trim().replace('_', "");
    let (minus, digits) = raw.strip_prefix('-').map_or((false, raw.as_str()), |digits| (true, digits));
    // 256 bits have 78 decimal digits.
    if digits.is_empty() || digits.len() > 80 || !digits.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let number = match digits.strip_prefix("0x") {
        Some(digits) => BigInt::parse_bytes(digits.as_bytes(), 16)?,
        None => BigInt::parse_bytes(digits.as_bytes(), 10)?,
    };
    Some(if minus { -number } else { number })
}

fn scalar(value: &Value) -> Result<String, String> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Bool(yes) => Ok(yes.to_string()),
        Value::Number(number) if number.is_u64() || number.is_i64() => Ok(number.to_string()),
        Value::Number(_) => Err("put large numbers in quotes, and use whole numbers only".into()),
        _ => Err("one value is expected here".into()),
    }
}

fn number_word(raw: &str, bits: usize, signed: bool) -> Result<Vec<u8>, String> {
    let number = integer(raw).ok_or("enter a whole number")?;
    let limit = BigInt::from(1) << if signed { bits - 1 } else { bits };
    let least = if signed { -limit.clone() } else { BigInt::from(0) };
    if number >= limit || number < least {
        return Err(format!("this number does not fit into {bits} bits"));
    }
    let fill = if number.sign() == Sign::Minus { 0xff } else { 0 };
    let bytes = number.to_signed_bytes_be();
    // An unsigned number of 256 bits has one more byte in front.
    let bytes = &bytes[bytes.len().saturating_sub(32)..];
    let mut out = vec![fill; 32 - bytes.len()];
    out.extend(bytes);
    Ok(out)
}

/// `value` is the text of a form field, or a value inside a JSON list.
fn encode(kind: &Kind, value: &Value) -> Result<Vec<u8>, String> {
    let bytes = |count: Option<usize>| -> Result<Vec<u8>, String> {
        let raw = scalar(value)?;
        let bytes = unhex(&raw).ok_or("enter bytes as hexadecimal digits, such as 0x01ff")?;
        match count {
            Some(count) if bytes.len() != count => Err(format!("{count} bytes are expected here, not {}", bytes.len())),
            _ => Ok(bytes),
        }
    };
    let nested = || -> Result<Value, String> {
        match value {
            Value::String(raw) => serde_json::from_str(raw).map_err(|_| "enter the values as JSON, such as [\"1\", \"2\"]".into()),
            other => Ok(other.clone()),
        }
    };
    Ok(match kind {
        Kind::Uint(bits) => number_word(&scalar(value)?, *bits, false)?,
        Kind::Int(bits) => number_word(&scalar(value)?, *bits, true)?,
        Kind::Address => [vec![0; 12], address(&scalar(value)?)?].concat(),
        Kind::Bool => match scalar(value)?.trim().to_lowercase().as_str() {
            "true" | "1" => word(1).to_vec(),
            "false" | "0" => word(0).to_vec(),
            _ => return Err("enter true or false".into()),
        },
        Kind::Fixed(count) => padded(&bytes(Some(*count))?),
        Kind::Bytes | Kind::Text => {
            let raw = if *kind == Kind::Text { scalar(value)?.into_bytes() } else { bytes(None)? };
            [word(raw.len()).to_vec(), padded(&raw)].concat()
        }
        Kind::List(inner, count) => {
            let json = nested()?;
            let items = json.as_array().ok_or("a list in square brackets is expected here")?;
            if let Some(count) = count.filter(|count| *count != items.len()) {
                return Err(format!("{count} values are expected here, not {}", items.len()));
            }
            let body = encode_all(&items.iter().map(|item| (inner.as_ref(), item)).collect::<Vec<_>>())?;
            if count.is_none() { [word(items.len()).to_vec(), body].concat() } else { body }
        }
        Kind::Tuple(fields) => {
            let json = nested()?;
            let values = fields.iter().enumerate().map(|(index, field)| match &json {
                Value::Array(items) if items.len() == fields.len() => items.get(index).map(|item| (&field.kind, item)),
                Value::Object(map) => map.get(&field.name).map(|item| (&field.kind, item)),
                _ => None,
            });
            let values = values.collect::<Option<Vec<_>>>().ok_or("the group needs all of its values, as a JSON list or object")?;
            encode_all(&values)?
        }
    })
}

pub fn encode_all(values: &[(&Kind, &Value)]) -> Result<Vec<u8>, String> {
    let start = values.iter().fold(0usize, |sum, (kind, _)| sum.saturating_add(kind.head()));
    let (mut head, mut tail) = (vec![], vec![]);
    for (kind, value) in values {
        let bytes = encode(kind, value)?;
        if kind.dynamic() {
            head.extend(word(start + tail.len()));
            tail.extend(bytes);
        } else {
            head.extend(bytes);
        }
    }
    head.extend(tail);
    Ok(head)
}

// ---------------------------------------------------------------- decoding

struct Reader<'a> {
    data: &'a [u8],
    left: usize,
    /// Characters that may still be shown.
    room: usize,
}

const SHORT: &str = "The data does not fit these types: it is too short or damaged";
const MANY: &str = "The data has too many values to show";

impl Reader<'_> {
    fn word(&self, at: usize) -> Result<&[u8], String> {
        self.data.get(at..at.checked_add(32).ok_or(SHORT)?).ok_or_else(|| SHORT.into())
    }

    fn size(&self, at: usize) -> Result<usize, String> {
        let (zeros, number) = self.word(at)?.split_at(24);
        let number = number.iter().fold(0u64, |sum, byte| (sum << 8) | u64::from(*byte));
        usize::try_from(number).ok().filter(|size| zeros.iter().all(|b| *b == 0) && *size <= self.data.len()).ok_or_else(|| SHORT.into())
    }

    fn one(&mut self, kind: &Kind, at: usize) -> Result<String, String> {
        self.left = self.left.checked_sub(1).ok_or(MANY)?;
        let text = match kind {
            Kind::Uint(_) => BigUint::from_bytes_be(self.word(at)?).to_string(),
            Kind::Int(_) => BigInt::from_signed_bytes_be(self.word(at)?).to_string(),
            Kind::Address => checksum(self.word(at)?.get(12..).unwrap_or_default()),
            Kind::Bool => self.word(at)?.iter().any(|b| *b != 0).to_string(),
            Kind::Fixed(count) => hex(self.word(at)?.get(..*count).unwrap_or_default()),
            Kind::Bytes | Kind::Text => {
                let count = self.size(at)?;
                let start = at + 32;
                let bytes = self.data.get(start..start + count).ok_or(SHORT)?;
                if *kind == Kind::Text { String::from_utf8_lossy(bytes).into_owned() } else { hex(bytes) }
            }
            Kind::List(inner, count) => {
                let (count, start) = match count {
                    Some(count) => (*count, at),
                    None => (self.size(at)?, at + 32),
                };
                if count > self.left {
                    return Err(if count > self.data.len() / 32 { SHORT } else { MANY }.into());
                }
                format!("[{}]", self.all(&vec![inner.as_ref(); count], start)?.join(", "))
            }
            Kind::Tuple(fields) => {
                let values = self.all(&fields.iter().map(|field| &field.kind).collect::<Vec<_>>(), at)?;
                let named = fields.iter().zip(values).map(|(field, value)| if field.name.is_empty() { value } else { format!("{}: {value}", field.name) });
                format!("({})", named.collect::<Vec<_>>().join(", "))
            }
        };
        self.room = self.room.checked_sub(text.len()).ok_or(MANY)?;
        Ok(text)
    }

    fn all(&mut self, kinds: &[&Kind], base: usize) -> Result<Vec<String>, String> {
        let mut at = base;
        kinds
            .iter()
            .map(|kind| {
                let here = if kind.dynamic() { base.checked_add(self.size(at)?).ok_or(SHORT)? } else { at };
                at = at.checked_add(kind.head()).ok_or(SHORT)?;
                self.one(kind, here)
            })
            .collect()
    }
}

/// The values as text, in the order of `kinds`.
pub fn decode_all(kinds: &[&Kind], data: &[u8]) -> Result<Vec<String>, String> {
    Reader { data, left: VALUES, room: 2_000_000 }.all(kinds, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn kind(raw: &str) -> Kind {
        Kind::parse(raw, &Value::Null, 0).unwrap()
    }

    #[test]
    fn hashes_and_addresses() {
        assert_eq!(hex(&keccak(b"")), "0xc5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470");
        // From EIP-55.
        let good = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed";
        for raw in [good, &good.to_lowercase(), &format!(" {} ", &good[2..])] {
            assert_eq!(checksum(&address(raw).unwrap()), good);
        }
        assert!(address("0x5aAeb6053F3E94C9b9A09f33669435E7Ef1Beaed").unwrap_err().contains("checksum"));
        for bad in ["", "0x", "привет", "0x12", &"é".repeat(20), &"f".repeat(41)] {
            assert!(address(bad).unwrap_err().contains("not an address"), "{bad}");
        }
    }

    #[test]
    fn the_example_of_the_specification() {
        // "Use of Dynamic Types" in the Solidity ABI specification.
        let entry = &read(r#"[{"type":"function","name":"f","inputs":[{"type":"uint256"},{"type":"uint32[]"},{"type":"bytes10"},{"type":"bytes"}]}]"#).unwrap()[0];
        assert_eq!(entry.signature(), "f(uint256,uint32[],bytes10,bytes)");
        assert_eq!(hex(&keccak(entry.signature().as_bytes())[..4]), "0x8be65246");
        let given = [json!("0x123"), json!("[\"0x456\", \"0x789\"]"), json!("0x31323334353637383930"), json!("0x48656c6c6f2c20776f726c6421")];
        let values: Vec<_> = entry.inputs.iter().map(|field| &field.kind).zip(&given).collect();
        let data = encode_all(&values).unwrap();
        let expected = concat!(
            "0x0000000000000000000000000000000000000000000000000000000000000123", "0000000000000000000000000000000000000000000000000000000000000080",
            "3132333435363738393000000000000000000000000000000000000000000000", "00000000000000000000000000000000000000000000000000000000000000e0",
            "0000000000000000000000000000000000000000000000000000000000000002", "0000000000000000000000000000000000000000000000000000000000000456",
            "0000000000000000000000000000000000000000000000000000000000000789", "000000000000000000000000000000000000000000000000000000000000000d",
            "48656c6c6f2c20776f726c642100000000000000000000000000000000000000"
        );
        assert_eq!(hex(&data), expected);
        let kinds: Vec<_> = entry.inputs.iter().map(|field| &field.kind).collect();
        assert_eq!(decode_all(&kinds, &data).unwrap(), ["291", "[1110, 1929]", "0x31323334353637383930", "0x48656c6c6f2c20776f726c6421"]);
    }

    #[test]
    fn numbers_keep_their_limits() {
        let round = |name: &str, raw: &str| encode_all(&[(&kind(name), &json!(raw))]).and_then(|data| decode_all(&[&kind(name)], &data)).map(|values| values.concat());
        let most: BigInt = (BigInt::from(1) << 256) - 1;
        assert_eq!(round("uint", &most.to_string()).unwrap(), most.to_string());
        assert_eq!((round("int8", "-128").unwrap(), round("int256", "-1").unwrap(), round("uint8", "255").unwrap()), ("-128".into(), "-1".into(), "255".into()));
        for (name, raw) in [("uint8", "256"), ("int8", "-129"), ("int8", "128"), ("uint8", "-1"), ("uint", "1.5"), ("uint", ""), ("uint", "ю"), ("bool", "yes"), ("bytes2", "0x01")] {
            assert!(round(name, raw).is_err(), "{name} {raw}");
        }
        assert_eq!(round("string", "Привет 👋").unwrap(), "Привет 👋");
    }

    #[test]
    fn groups_and_lists() {
        let entry = &read(r#"{"abi":[{"name":"g","inputs":[{"name":"p","type":"tuple[]","components":[{"name":"who","type":"string"},{"name":"n","type":"uint8[2]"}]}]}]}"#).unwrap()[0];
        assert_eq!(entry.signature(), "g((string,uint8[2])[])");
        let kind = &entry.inputs[0].kind;
        let data = encode_all(&[(kind, &json!(r#"[["я",[1,2]],{"who":"b","n":["3","4"]}]"#))]).unwrap();
        assert_eq!(decode_all(&[kind], &data).unwrap(), ["[(who: я, n: [1, 2]), (who: b, n: [3, 4])]"]);
        for bad in ["", "5", "[[1]]", "[{\"who\":\"b\"}]", "[[\"a\",[1]]]", "[[\"a\",[1.5,2]]]"] {
            assert!(encode_all(&[(kind, &json!(bad))]).is_err(), "{bad}");
        }
    }

    #[test]
    fn damaged_data_and_types_are_refused() {
        for bad in ["", "{}", "[1]", "[{\"type\":\"x\"}]", "[{\"type\":\"function\",\"inputs\":[{}]}]", "[{\"type\":\"event\",\"inputs\":[{\"type\":\"uint7\"}]}]"] {
            assert!(read(bad).is_err(), "{bad}");
        }
        assert!(Kind::parse(&format!("uint8{}", "[]".repeat(50)), &Value::Null, 0).is_err());
        let list = kind("uint256[]");
        for data in [vec![], vec![0xff; 32], vec![0xff; 64], [word(32), word(3)].concat()] {
            assert!(decode_all(&[&list], &data).is_err());
        }
        // Every word is 32: lists of 32 lists, six levels deep, are a thousand million values in 3 KB.
        let bomb = word(32).repeat(100);
        assert_eq!(decode_all(&[&kind("uint8[][][][][][]")], &bomb).unwrap_err(), MANY);
        // Many offsets may point to the same empty list.
        let empty = [word(32), word(2), word(0), word(0)].concat();
        assert_eq!(decode_all(&[&kind("uint8[][]")], &empty).unwrap(), ["[[], []]"]);
        assert_eq!(decode_all(&[&kind("uint8[0][]")], &[word(32), word(2)].concat()).unwrap(), ["[[], []]"]);
    }
}
