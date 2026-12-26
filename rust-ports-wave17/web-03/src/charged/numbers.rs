//! Exact numbers of Starknet: reading them, converting them and hashing them.
use super::literal::Literal;
use num_bigint::BigUint;
use sha3::{Digest, Keccak256};
use starknet_types_core::{
    curve::AffinePoint,
    felt::Felt,
    hash::{Pedersen, Poseidon, StarkHash},
};

pub fn power(bits: u32) -> BigUint {
    BigUint::from(1u32) << bits
}

/// A whole number in digits or, after `0x`, in hexadecimal digits.
pub fn parse(raw: &str) -> Option<BigUint> {
    let raw = raw.trim();
    let (digits, radix) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")).map_or((raw, 10), |hex| (hex, 16));
    let good = !digits.is_empty() && digits.len() <= 20_000 && digits.chars().all(|c| c.is_digit(radix));
    if good { BigUint::parse_bytes(digits.as_bytes(), radix) } else { None }
}

pub fn hex(number: &BigUint) -> String {
    format!("{number:#x}")
}

/// 2^251 + 17·2^192 + 1: every felt is smaller.
pub fn prime() -> BigUint {
    power(251) + (BigUint::from(17u32) << 192u32) + 1u32
}

pub fn felt(number: &BigUint) -> Result<Felt, String> {
    if *number < prime() { Ok(Felt::from(number)) } else { Err(format!("{} is too large for a felt", short(&hex(number)))) }
}

/// The start of a value, for messages.
pub fn short(value: &str) -> String {
    crate::kit::cut(&tezbar_port_kit::ui::clean_line(value, 400), 40)
}

/// A felt written as a number.
pub fn number(raw: &str) -> Result<Felt, String> {
    felt(&parse(raw).ok_or_else(|| format!("“{}” is not a number such as 12 or 0x1f", short(raw)))?)
}

/// Up to 31 ASCII characters as a felt.
pub fn encode_text(text: &str) -> Result<BigUint, String> {
    if !text.is_ascii() {
        return Err(format!("“{}” has characters that Cairo short strings cannot hold", short(text)));
    }
    if text.len() > 31 {
        return Err(format!("“{}” is longer than the 31 characters of a felt", short(text)));
    }
    Ok(BigUint::from_bytes_be(text.as_bytes()))
}

/// The Keccak hash cut to 250 bits.
pub fn keccak(bytes: &[u8]) -> BigUint {
    BigUint::from_bytes_be(&Keccak256::digest(bytes)) % power(250)
}

pub fn selector(name: &str) -> BigUint {
    keccak(name.as_bytes())
}

/// The converter of the original. Its rules for text work on the UTF-16 units of the text.
pub fn convert(raw: &str) -> Vec<(&'static str, String)> {
    if raw.is_empty() {
        return vec![];
    }
    let units: Vec<u16> = raw.encode_utf16().collect();
    let (hex, value) = (hex_of(&units), value_of(&units));
    let array: Vec<String> = units.chunks(31).map(|chunk| format!("\"{}\"", value_of(chunk))).collect();
    let text = decode(&hex);
    let (low, high) = split(&value);
    let part = power(86);
    let [d0, d1, d2] = [&value % &part, (&value >> 86u32) % &part, &value >> 172u32];
    vec![
        ("Felt", value.to_string()),
        ("Felt*", format!("[{}]", array.join(","))),
        ("Hex", hex),
        ("Selector", if text.is_empty() { String::new() } else { even(&selector(&text)) }),
        ("String", text),
        ("U256", format!("{{\n    \"low\": \"{low}\",\n    \"high\": \"{high}\"\n}}")),
        ("Big3", format!("{{\n    \"D0\": \"{d0}\",\n    \"D1\": \"{d1}\",\n    \"D2\": \"{d2}\"\n}}")),
    ]
}

/// The lower 128 bits and the rest.
pub fn split(value: &BigUint) -> (BigUint, BigUint) {
    (value % power(128), value >> 128u32)
}

/// Hexadecimal with an even number of digits.
fn even(number: &BigUint) -> String {
    let digits = format!("{number:x}");
    format!("0x{}{digits}", if digits.len() % 2 == 1 { "0" } else { "" })
}

/// The text of the units when it is a number, and how it is written.
fn numeric(units: &[u16]) -> Option<(String, bool)> {
    let text = String::from_utf16(units).ok()?;
    let hex = text.strip_prefix("0x").is_some_and(|hex| !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()));
    (hex || text.bytes().all(|b| b.is_ascii_digit())).then_some((text, hex))
}

fn hex_of(units: &[u16]) -> String {
    match numeric(units) {
        Some((text, true)) => text,
        Some((text, false)) => even(&parse(&text).unwrap_or_default()),
        None => units.iter().fold("0x".to_owned(), |hex, unit| hex + &format!("{unit:x}")),
    }
}

fn value_of(units: &[u16]) -> BigUint {
    parse(&hex_of(units)).unwrap_or_default()
}

/// Two hexadecimal digits are one character. A single digit at the end stays a digit.
pub fn decode(hex: &str) -> String {
    let digits = hex.strip_prefix("0x").unwrap_or(hex).as_bytes();
    let character = |pair: &[u8]| match (pair, std::str::from_utf8(pair).ok().and_then(|pair| u8::from_str_radix(pair, 16).ok())) {
        ([_, _], Some(byte)) => char::from(byte),
        ([digit, ..], _) => char::from(*digit),
        _ => ' ',
    };
    digits.chunks(2).map(character).collect()
}

pub fn pair(a: Felt, b: Felt) -> Felt {
    Pedersen::hash(&a, &b)
}

/// Every hash of a list ends with its length.
pub fn chain(felts: &[Felt]) -> Felt {
    Pedersen::hash_array(felts)
}

fn name(text: &str) -> Result<Felt, String> {
    felt(&encode_text(text)?)
}

/// `"0x1f"`, `"31"` or `31`.
pub fn number_in(value: &Literal) -> Result<Felt, String> {
    match value {
        Literal::Number(raw) | Literal::Text(raw) => number(raw),
        _ => Err("A number is missing or has the wrong type".into()),
    }
}

/// The hash of a transaction before version 3.
pub fn transaction(kind: &str, version: Felt, sender: Felt, calldata: &[Felt], fee: Felt, network: Felt, more: &[Felt]) -> Result<Felt, String> {
    let mut parts = vec![name(kind)?, version, sender, Felt::ZERO, chain(calldata), fee, network];
    parts.extend(more);
    Ok(chain(&parts))
}

pub fn contract_address(salt: Felt, class: Felt, calldata: &[Felt], deployer: Felt) -> Result<BigUint, String> {
    let hash = chain(&[name("STARKNET_CONTRACT_ADDRESS")?, deployer, salt, class, chain(calldata)]);
    Ok(hash.to_biguint() % (power(251) - 256u32))
}

/// The entry points of one kind of a compiled contract.
fn entries<'a>(class: &'a Literal, kind: &str) -> Result<&'a [Literal], String> {
    let found = class.get("entry_points_by_type").and_then(|all| all.get(kind)).and_then(Literal::list);
    found.ok_or_else(|| format!("This class has no list entry_points_by_type.{kind}"))
}

fn part(value: &Literal, field: &str) -> Result<Felt, String> {
    number_in(value.get(field).unwrap_or(&Literal::Null)).map_err(|error| format!("{field}: {error}"))
}

fn numbers(value: Option<&Literal>, field: &str) -> Result<Vec<Felt>, String> {
    value.and_then(Literal::list).ok_or_else(|| format!("This class has no list “{field}”"))?.iter().map(number_in).collect()
}

fn names(value: Option<&Literal>) -> Result<Vec<Felt>, String> {
    value.and_then(Literal::list).ok_or("This class has no list of builtins")?.iter().map(|builtin| name(builtin.text())).collect()
}

/// The spaces Python writes after `:` and `,` outside of texts, by the rule of starknet.js.
fn spaced(json: &str) -> String {
    let mut out = String::with_capacity(json.len() + json.len() / 8);
    let mut quoted = false;
    for c in json.chars() {
        if c == '"' && !out.ends_with('\\') {
            quoted = !quoted;
        }
        out.push(c);
        if !quoted && matches!(c, ':' | ',') {
            out.push(' ');
        }
    }
    out
}

/// The class hash of a Cairo 0 contract.
pub fn legacy_class(class: &Literal) -> Result<Felt, String> {
    let points = |kind| -> Result<Felt, String> {
        let mut felts = vec![];
        for entry in entries(class, kind)? {
            felts.extend([part(entry, "selector")?, part(entry, "offset")?]);
        }
        Ok(chain(&felts))
    };
    let program = class.get("program").ok_or("This class has no “program”")?;
    let mut hinted = vec![];
    for field in ["abi", "program"] {
        hinted.extend(class.get(field).map(|value| (field.to_owned(), value.clone())));
    }
    let keep = |name: &str, value: &Literal| match name {
        "attributes" | "accessible_scopes" if value.list().is_some_and(<[_]>::is_empty) => None,
        "debug_info" => Some(Literal::Null),
        _ => (*value != Literal::Null).then(|| value.clone()),
    };
    let hinted = keccak(spaced(&Literal::Object(hinted).json(&keep)).as_bytes());
    Ok(chain(&[
        Felt::ZERO,
        points("EXTERNAL")?,
        points("L1_HANDLER")?,
        points("CONSTRUCTOR")?,
        chain(&names(program.get("builtins"))?),
        felt(&hinted)?,
        chain(&numbers(program.get("data"), "data")?),
    ]))
}

/// The hash of a class compiled to Casm.
pub fn compiled_class(class: &Literal) -> Result<Felt, String> {
    let points = |kind| -> Result<Felt, String> {
        let mut felts = vec![];
        for entry in entries(class, kind)? {
            felts.extend([part(entry, "selector")?, part(entry, "offset")?, Poseidon::hash_array(&names(entry.get("builtins"))?)]);
        }
        Ok(Poseidon::hash_array(&felts))
    };
    let code = numbers(class.get("bytecode"), "bytecode")?;
    let code = match class.get("bytecode_segment_lengths") {
        Some(lengths @ Literal::List(_)) => segments(lengths, &mut code.as_slice(), 0)?,
        _ => Poseidon::hash_array(&code),
    };
    Ok(Poseidon::hash_array(&[name("COMPILED_CLASS_V1")?, points("EXTERNAL")?, points("L1_HANDLER")?, points("CONSTRUCTOR")?, code]))
}

/// Newer compilers cut the code into segments, and a segment may have segments again.
fn segments(lengths: &Literal, code: &mut &[Felt], depth: usize) -> Result<Felt, String> {
    let bad = || "The segment lengths do not fit the bytecode".to_owned();
    let Some(inner) = lengths.list().filter(|_| depth < 50) else {
        let length = number_in(lengths)?.to_biguint();
        let length = usize::try_from(length).ok().filter(|length| *length <= code.len()).ok_or_else(bad)?;
        let (segment, rest) = code.split_at(length);
        *code = rest;
        return Ok(Poseidon::hash_array(segment));
    };
    let mut felts = vec![];
    for length in inner {
        let before = code.len();
        let hash = segments(length, code, depth + 1)?;
        felts.extend([Felt::from(before - code.len()), hash]);
    }
    if depth == 0 && !code.is_empty() {
        return Err(bad());
    }
    Ok(Poseidon::hash_array(&felts) + Felt::ONE)
}

/// The class hash of a Sierra contract.
pub fn sierra_class(class: &Literal) -> Result<Felt, String> {
    let points = |kind| -> Result<Felt, String> {
        let mut felts = vec![];
        for entry in entries(class, kind)? {
            felts.extend([part(entry, "selector")?, part(entry, "function_idx")?]);
        }
        Ok(Poseidon::hash_array(&felts))
    };
    let abi = class.get("abi").ok_or("This class has no “abi”")?;
    // The file of the compiler has the ABI as a list. A node answers the text that was hashed.
    let abi = match abi {
        Literal::Text(text) => keccak(text.as_bytes()),
        abi => keccak(spaced(&abi.json(&|_, value| Some(value.clone()))).as_bytes()),
    };
    Ok(Poseidon::hash_array(&[
        name("CONTRACT_CLASS_V0.1.0")?,
        points("EXTERNAL")?,
        points("L1_HANDLER")?,
        points("CONSTRUCTOR")?,
        felt(&abi)?,
        Poseidon::hash_array(&numbers(class.get("sierra_program"), "sierra_program")?),
    ]))
}

/// The public part of a new random key. The key itself is forgotten at once.
pub fn random_address() -> Result<BigUint, String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| "This computer has no random numbers at the moment")?;
    let key = BigUint::from_bytes_be(&bytes) % (power(251) - 1u32) + 1u32;
    Ok((&AffinePoint::generator() * felt(&key)?).x().to_biguint())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is(got: Result<Felt, String>, wanted: &str) {
        assert_eq!(hex(&got.unwrap().to_biguint()), wanted);
    }

    fn all(raw: &str) -> Vec<Felt> {
        raw.split(' ').filter(|raw| !raw.is_empty()).map(|raw| number(raw).unwrap()).collect()
    }

    // The expected values in this file are the answers of starknet.js 5.29.0, which the original uses.
    #[test]
    fn selectors() {
        for (name, wanted) in [
            ("transfer", "0x83afd3f4caedc6eebf44246fe54e38c95e3179a5ec9ea81740eca5b482d12e"),
            ("__default__", "0x2e4c01ac72b840834c6c3146a782496a90a442ac831e5188090c1d33a7c0f50"),
            ("", "0x1d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470"),
            ("0x68656c6c6f", "0x3e4886c04c4563d8da337f177f98d3b7b8c9f78e70ece7566829146fd4fb54d"),
            ("привет", "0x16dcbc6deb6d3cd5b09bd6f2c551cbb22f1fbca1adec5b0ba585ca08639525d"),
        ] {
            assert_eq!(hex(&selector(name)), wanted, "{name}");
        }
    }

    #[test]
    fn the_three_ways_to_write_hello() {
        let rows = convert("hello");
        let row = |name: &str| rows.iter().find(|(row, _)| *row == name).unwrap().1.clone();
        assert_eq!((row("Felt"), row("Hex"), row("String"), row("Felt*")), ("448378203247".into(), "0x68656c6c6f".into(), "hello".into(), "[\"448378203247\"]".into()));
        assert_eq!(row("U256"), "{\n    \"low\": \"448378203247\",\n    \"high\": \"0\"\n}");
        assert_eq!(parse(&row("Selector")), Some(selector("hello")));
        for other in ["0x68656c6c6f", "448378203247"] {
            assert_eq!(convert(other), rows, "{other}");
        }
    }

    #[test]
    fn conversions_have_no_rounding() {
        let rows = convert("0x7ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff");
        assert_eq!(rows[0].1, "3618502788666131106986593281521497120414687020801267626233049500247285301247");
        // A long number is cut into groups of 31 characters.
        assert_eq!(convert(&"9".repeat(40))[1].1, format!("[\"{}\",\"{}\"]", "9".repeat(31), "9".repeat(9)));
        let big3 = convert(&(power(86) * 5u32 + power(172) * 7u32 + 3u32).to_string()).pop().unwrap().1;
        assert_eq!(big3, "{\n    \"D0\": \"3\",\n    \"D1\": \"5\",\n    \"D2\": \"7\"\n}");
        assert_eq!(convert("1")[2].1, "0x01");
        assert_eq!(convert("0x")[2].1, "0x3078", "not a number, so it is text");
        assert_eq!(convert(""), []);
        assert_eq!(convert("я 👋").len(), 7);
    }

    #[test]
    fn short_strings() {
        assert_eq!([decode("0x68656c6c6f"), decode("0x0a"), decode("0xff"), decode("0x123"), decode("")], ["hello", "\n", "ÿ", "\u{12}3", ""]);
        assert_eq!(hex(&encode_text("SN_MAIN").unwrap()), "0x534e5f4d41494e");
        assert!(encode_text(&"a".repeat(32)).is_err() && encode_text("é").is_err());
    }

    #[test]
    fn numbers_are_read_strictly() {
        for bad in ["", " ", "0x", "-1", "1.5", "1_000", "0b1", "1e3", "٣", "+5", "0xg"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        let prime = prime();
        assert!(felt(&prime).is_err() && felt(&(&prime - 1u32)).is_ok());
        assert_eq!(felt(&(&prime - 1u32)).unwrap().to_biguint() + 1u32, prime);
    }

    #[test]
    fn hashes_of_transactions() {
        let [goerli, main] = ["SN_GOERLI", "SN_MAIN"].map(|chain| name(chain).unwrap());
        let one = |raw: &str| number(raw).unwrap();
        is(Ok(Pedersen::hash(&Felt::ONE, &Felt::TWO)), "0x5bb9440e27889a364bcb678b1f679ecd1347acdedcbf36e83494f857cc58026");
        is(transaction("invoke", Felt::ONE, one("1"), &all("1 2"), one("3"), goerli, &all("4")), "0x3c773ede07c77b9659e4af65f565f5382f4cbf0ec490c85e85a647c58e3aa22");
        is(transaction("invoke", Felt::ZERO, one("1"), &all("1 2"), one("3"), main, &all("4")), "0x123bcc8dad62e6352e3d6c39ffe505554fd9f2d572a76f0af823c6709214899");
        is(transaction("declare", Felt::ONE, one("6"), &all("5"), one("3"), goerli, &all("4")), "0x43b8e767ee7cec6aff81402f18cd0abb0af400c1f70e5d8f7fe20ceb264ad8a");
        is(transaction("declare", Felt::TWO, one("6"), &all("5"), one("3"), goerli, &all("4 9")), "0x3265eb03c20ab26f88d84888bf54ddc5b88e4f4b763169b67c62c7b75d6351b");
        is(transaction("deploy_account", Felt::ONE, one("1"), &all("2 5 3 4"), one("6"), goerli, &all("7")), "0x40299a42ffb2fd66bcb73379137e70899fe78a2a73a1c65543500b972f30187");
        let address = contract_address(one("1"), one("2"), &all("3 4"), Felt::ZERO).unwrap();
        assert_eq!(hex(&address), "0x6a9108d7c276dc7a0eef2cd4974a27543fc2807f20c0827ee6563e89cb6d7f6");
    }

    const ENTRIES: &str = r#""entry_points_by_type": {"EXTERNAL": [{"selector": "0x10", "offset": "0x20", "function_idx": 1, "builtins": ["range_check", "pedersen"]},
        {"selector": "0x11", "offset": 7, "function_idx": 2, "builtins": []}], "L1_HANDLER": [], "CONSTRUCTOR": [{"selector": "0x12", "offset": "0x1", "function_idx": 0, "builtins": ["ecdsa"]}]}"#;

    #[test]
    fn hashes_of_classes() {
        let read = |raw: String| Literal::read(&raw).unwrap();
        is(compiled_class(&read(format!("{{bytecode: [1, 2, '0x3', 4, 5], {ENTRIES}}}"))), "0x12a911f3abe6880bded483b0d69334f6e8c90acd1dcd242d4fbb68820aa09e");
        // Version 5 of starknet.js does not know segments yet; this is the answer of 7.6.4.
        is(compiled_class(&read(format!("{{bytecode: [1, 2, 3, 4, 5], bytecode_segment_lengths: [2, 3], {ENTRIES}}}"))), "0x68d92011ab2e75b5afabec09b4852f70cf0716f30635d38fa0e7c959ee54cbe");
        let sierra = |abi: &str| read(format!("{{sierra_program: [1, 2, 3], abi: {abi}, {ENTRIES}}}"));
        let abi = r#"[{"type":"function","name":"a:b, \"é","inputs":[{"name":"x","type":"core::felt252"}],"outputs":[],"state_mutability":"view"}]"#;
        is(sierra_class(&sierra(abi)), "0x243091d790b0a4c5468ab2592f9c9fece682fd1dff1ebf0a3004a382421dd3");
        // A node answers the same ABI as one text, with the spaces that are hashed.
        let text = spaced(abi).replace('\\', "\\\\").replace('"', "\\\"");
        is(sierra_class(&sierra(&format!("\"{text}\""))), "0x243091d790b0a4c5468ab2592f9c9fece682fd1dff1ebf0a3004a382421dd3");
        let legacy = format!(
            r#"{{"abi": [{{"name": "f", "type": "function", "inputs": [], "outputs": [{{"name": "r", "type": "felt"}}], "stateMutability": "view"}}], {ENTRIES},
            "program": {{"attributes": [], "builtins": ["pedersen", "range_check"], "data": ["0x1", "0x2"], "debug_info": {{"a": 1}}, "hints": {{
            "10": [{{"accessible_scopes": ["m"], "code": "x = 1, y: 2"}}],
            "2": [{{"accessible_scopes": [], "code": "\\", "flow_tracking_data": {{"ap_tracking": {{"group": 0, "offset": 1.5}}, "nothing": null}}}}]}},
            "identifiers": {{}}, "main_scope": "__main__", "prime": "0x800000000000011000000000000000000000000000000000000000000000001", "reference_manager": {{"references": []}}}}}}"#
        );
        is(legacy_class(&read(legacy)), "0x1b5f9b09a5f1ac52b04b5d1608fa977f92b0ee49fa53e05be89153181894621");
    }

    #[test]
    fn incomplete_classes_are_explained() {
        for raw in ["{}", "[]", "5", "{entry_points_by_type: {EXTERNAL: [{}], L1_HANDLER: [], CONSTRUCTOR: []}, bytecode: [], program: {}, abi: [], sierra_program: []}"] {
            let class = Literal::read(raw).unwrap();
            assert!(legacy_class(&class).is_err() && compiled_class(&class).is_err() && sierra_class(&class).is_err(), "{raw}");
        }
        let class = |lengths: &str| compiled_class(&Literal::read(&format!("{{bytecode: [1, 2, 3], bytecode_segment_lengths: {lengths}, {ENTRIES}}}")).unwrap());
        assert!(class("[1, [1, 1]]").is_ok());
        for bad in ["[1]", "[4]", "[-1]", "['x']", "[1, [5]]", "[99999999999999999999999]"] {
            assert!(class(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn random_addresses_differ() {
        let [a, b] = [random_address(), random_address()].map(Result::unwrap);
        assert!(a != b && a < prime() && b < prime());
    }
}
