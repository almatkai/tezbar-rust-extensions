//! Reads an export of Aegis Authenticator and makes its codes.
//!
//! Nothing in here prints or returns a secret, and no error quotes the file.
use aes_gcm::{aead::Aead, Aes256Gcm, KeyInit, Nonce};
use base64::{engine::general_purpose::STANDARD, Engine};
use hmac::{Hmac, Mac};
use serde_json::Value;
use sha1::Sha1;
use sha2::{Sha256, Sha512};
use tezbar_port_kit::ui::{self, text};

const STEAM: &[u8; 26] = b"23456789BCDFGHJKMNPQRTVWXY";
/// Aegis itself uses N = 32768, r = 8, p = 1, which needs 32 MB. The numbers come from the file,
/// so a changed file could otherwise ask for all memory or hours of work.
const MOST_MEMORY: u64 = 256 * 1024 * 1024;
const MOST_WORK: u64 = 1 << 22;
const MOST_SLOTS: usize = 16;
const LARGEST_ICON: usize = 100_000;

#[derive(Debug, PartialEq)]
pub enum Problem {
    NotAegis,
    Password,
    /// The key derivation would cost far more than Aegis ever asks for.
    TooCostly,
    /// Only a fingerprint or another key of the phone opens it.
    NoPassword,
    Damaged,
}

#[derive(Clone, PartialEq)]
pub enum Kind {
    Time { period: u64 },
    Counter { counter: u64 },
    Steam { period: u64 },
}

#[derive(Clone, Copy, PartialEq)]
enum Hash {
    Sha1,
    Sha256,
    Sha512,
}

#[derive(Clone)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub issuer: String,
    /// A data address with the picture.
    pub icon: Option<String>,
    pub kind: Kind,
    secret: Vec<u8>,
    hash: Hash,
    digits: u32,
}

pub struct Vault {
    pub entries: Vec<Entry>,
    /// Entries of other kinds, or with a broken secret.
    pub skipped: usize,
}

fn bytes(value: &Value, key: &str) -> Result<Vec<u8>, Problem> {
    let hex = text(value, key);
    let (pairs, rest) = hex.as_bytes().as_chunks::<2>();
    if pairs.is_empty() || !rest.is_empty() || hex.len() > 4096 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Problem::Damaged);
    }
    let pairs = pairs.iter().map(|pair| std::str::from_utf8(pair).ok().and_then(|pair| u8::from_str_radix(pair, 16).ok()));
    pairs.collect::<Option<_>>().ok_or(Problem::Damaged)
}

/// `None` when the key does not fit.
fn unseal(key: &[u8], params: &Value, mut sealed: Vec<u8>) -> Result<Option<Vec<u8>>, Problem> {
    let (nonce, tag) = (bytes(params, "nonce")?, bytes(params, "tag")?);
    if nonce.len() != 12 || tag.len() != 16 {
        return Err(Problem::Damaged);
    }
    sealed.extend(tag);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| Problem::Damaged)?;
    Ok(cipher.decrypt(Nonce::from_slice(&nonce), sealed.as_slice()).ok())
}

fn cost(slot: &Value) -> Result<scrypt::Params, Problem> {
    let number = |name: &str| slot[name].as_u64().filter(|n| *n > 0).ok_or(Problem::Damaged);
    let (n, r, p) = (number("n")?, number("r")?, number("p")?);
    let block = n.checked_mul(r).ok_or(Problem::TooCostly)?;
    let work = block.checked_mul(p).ok_or(Problem::TooCostly)?;
    if block.saturating_mul(128) > MOST_MEMORY || work > MOST_WORK {
        return Err(Problem::TooCostly);
    }
    if !n.is_power_of_two() || n < 2 {
        return Err(Problem::Damaged);
    }
    let small = |n: u64| u32::try_from(n).map_err(|_| Problem::TooCostly);
    let log = u8::try_from(n.trailing_zeros()).map_err(|_| Problem::TooCostly)?;
    scrypt::Params::new(log, small(r)?, small(p)?, 32).map_err(|_| Problem::Damaged)
}

fn master(slots: &[Value], password: &str) -> Result<Vec<u8>, Problem> {
    let mut slots = slots.iter().filter(|slot| slot["type"] == 1).peekable();
    if slots.peek().is_none() {
        return Err(Problem::NoPassword);
    }
    for slot in slots.take(MOST_SLOTS) {
        let mut key = [0u8; 32];
        scrypt::scrypt(password.as_bytes(), &bytes(slot, "salt")?, &cost(slot)?, &mut key).map_err(|_| Problem::Damaged)?;
        if let Some(master) = unseal(&key, &slot["key_params"], bytes(slot, "key")?)? {
            return Ok(master);
        }
    }
    Err(Problem::Password)
}

/// Opens an export. One without encryption needs no password.
pub fn open(file: &[u8], password: &str) -> Result<Vault, Problem> {
    let file: Value = serde_json::from_slice(file).map_err(|_| Problem::NotAegis)?;
    let header = &file["header"];
    if !header.is_object() {
        return Err(Problem::NotAegis);
    }
    let opened;
    let content = match (&file["db"], header["slots"].as_array()) {
        (db @ Value::Object(_), _) => db,
        (Value::String(sealed), Some(slots)) => {
            let sealed = STANDARD.decode(sealed).map_err(|_| Problem::Damaged)?;
            let key = master(slots, password)?;
            let plain = unseal(&key, &header["params"], sealed)?.ok_or(Problem::Damaged)?;
            opened = serde_json::from_slice::<Value>(&plain).map_err(|_| Problem::Damaged)?;
            &opened
        }
        _ => return Err(Problem::NotAegis),
    };
    let all = content["entries"].as_array().ok_or(Problem::Damaged)?;
    let entries: Vec<Entry> = all.iter().enumerate().filter_map(|(place, value)| Entry::read(place, value)).collect();
    Ok(Vault { skipped: all.len() - entries.len(), entries })
}

/// The bytes of a base32 key.
fn decode(secret: &str) -> Option<Vec<u8>> {
    let (mut out, mut buffer, mut bits) = (vec![], 0u32, 0u32);
    for c in secret.chars().filter(|c| !c.is_whitespace() && *c != '=') {
        let digit = match c.to_ascii_uppercase() {
            c @ 'A'..='Z' => u32::from(c) - u32::from('A'),
            c @ '2'..='7' => u32::from(c) - u32::from('2') + 26,
            _ => return None,
        };
        buffer = (buffer << 5 | digit) & 0xfff;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from(buffer >> bits & 0xff).ok()?);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn icon(value: &Value) -> Option<String> {
    let data = value["icon"].as_str().filter(|data| (1..=LARGEST_ICON).contains(&data.len()))?;
    // Files from before Aegis named the type have JPEG pictures.
    let kind = Some(text(value, "icon_mime")).filter(|kind| !kind.is_empty()).unwrap_or("image/jpeg");
    let known = matches!(kind, "image/png" | "image/jpeg" | "image/svg+xml" | "image/webp" | "image/gif");
    let clean = data.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='));
    (known && clean).then(|| format!("data:{kind};base64,{data}"))
}

fn sign<M: Mac + KeyInit>(key: &[u8], counter: u64) -> Option<Vec<u8>> {
    let mut mac = <M as Mac>::new_from_slice(key).ok()?;
    mac.update(&counter.to_be_bytes());
    Some(mac.finalize().into_bytes().to_vec())
}

impl Entry {
    fn read(place: usize, value: &Value) -> Option<Self> {
        let info = &value["info"];
        let period = || info["period"].as_u64().filter(|period| (1..=86_400).contains(period));
        let kind = match text(value, "type") {
            "totp" => Kind::Time { period: period()? },
            "hotp" => Kind::Counter { counter: info["counter"].as_u64()? },
            "steam" => Kind::Steam { period: period()? },
            _ => return None,
        };
        let hash = match text(info, "algo").to_ascii_uppercase().as_str() {
            "SHA1" => Hash::Sha1,
            "SHA256" => Hash::Sha256,
            "SHA512" => Hash::Sha512,
            _ => return None,
        };
        let id = ui::clean_line(text(value, "uuid"), 100);
        Some(Self {
            id: if id.is_empty() { format!("entry-{place}") } else { id },
            name: ui::clean_line(text(value, "name"), 300),
            issuer: ui::clean_line(text(value, "issuer"), 300),
            icon: icon(value),
            kind,
            secret: decode(text(info, "secret"))?,
            hash,
            digits: info["digits"].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| (1..=10).contains(n))?,
        })
    }

    /// The code at a time in seconds since 1970.
    pub fn code(&self, time: i64) -> Option<String> {
        let counter = match self.kind {
            Kind::Counter { counter } => counter,
            Kind::Time { period } | Kind::Steam { period } => u64::try_from(time).ok()?.checked_div(period)?,
        };
        let hash = match self.hash {
            Hash::Sha1 => sign::<Hmac<Sha1>>(&self.secret, counter),
            Hash::Sha256 => sign::<Hmac<Sha256>>(&self.secret, counter),
            Hash::Sha512 => sign::<Hmac<Sha512>>(&self.secret, counter),
        }?;
        let start = usize::from(hash.last()? & 15);
        let four: [u8; 4] = hash.get(start..start + 4)?.try_into().ok()?;
        let mut number = u32::from_be_bytes(four) & 0x7fff_ffff;
        if !matches!(self.kind, Kind::Steam { .. }) {
            let number = u64::from(number) % 10u64.checked_pow(self.digits)?;
            return Some(format!("{number:0width$}", width = usize::try_from(self.digits).ok()?));
        }
        let mut code = String::new();
        for _ in 0..self.digits {
            code.push(char::from(*STEAM.get(usize::try_from(number % 26).ok()?)?));
            number /= 26;
        }
        Some(code)
    }

    /// Seconds until the code changes; `None` for codes that do not follow the clock.
    pub fn left(&self, time: i64) -> Option<i64> {
        let (Kind::Time { period } | Kind::Steam { period }) = self.kind else { return None };
        let period = i64::try_from(period).ok()?;
        Some(period - time.rem_euclid(period))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The encrypted vault that Aegis publishes with its tests; its password is "test".
    const PUBLISHED: &[u8] = include_bytes!("../../tests/aegis_encrypted.json");

    fn entry(kind: &str, algo: &str, secret: &str, digits: u32, last: (&str, u64)) -> Entry {
        let mut info = json!({"secret": secret, "algo": algo, "digits": digits});
        info[last.0] = json!(last.1);
        Entry::read(0, &json!({"type": kind, "uuid": "u", "name": "n", "issuer": "i", "info": info})).unwrap()
    }

    #[test]
    fn the_published_vault_opens_with_its_password_only() {
        let vault = open(PUBLISHED, "test").ok().unwrap();
        let names: Vec<String> = vault.entries.iter().map(|e| format!("{} {}", e.issuer, e.name)).collect();
        assert_eq!(names, ["Deno Mason", "SPDX James", "Airbnb Elijah", "Issuu James", "Air Canada Benjamin", "WWE Mason", "Boeing Sophia"]);
        assert_eq!(vault.skipped, 0);
        // The same secret typed by hand gives the same codes.
        let deno = entry("totp", "SHA1", "4SJHB4GSD43FZBAI7C2HLRJGPQ", 6, ("period", 30));
        assert_eq!(vault.entries[0].code(1_700_000_000), deno.code(1_700_000_000));
        assert_eq!(open(PUBLISHED, "Test").err(), Some(Problem::Password));
        assert_eq!(open(PUBLISHED, "").err(), Some(Problem::Password));
    }

    #[test]
    fn a_changed_file_is_refused() {
        let good: Value = serde_json::from_slice(PUBLISHED).unwrap();
        let with = |change: &dyn Fn(&mut Value)| {
            let mut file = good.clone();
            change(&mut file);
            open(file.to_string().as_bytes(), "test").err()
        };
        assert_eq!(with(&|f| f["header"]["slots"][0]["n"] = json!(1u64 << 40)), Some(Problem::TooCostly));
        assert_eq!(with(&|f| f["header"]["slots"][0]["p"] = json!(100_000)), Some(Problem::TooCostly));
        assert_eq!(with(&|f| f["header"]["slots"][0]["n"] = json!(u64::MAX)), Some(Problem::TooCostly));
        assert_eq!(with(&|f| f["header"]["slots"][0]["n"] = json!(1000)), Some(Problem::Damaged));
        assert_eq!(with(&|f| f["header"]["slots"][0]["n"] = json!(0)), Some(Problem::Damaged));
        assert_eq!(with(&|f| f["header"]["slots"][0]["salt"] = json!("жж")), Some(Problem::Damaged));
        assert_eq!(with(&|f| f["header"]["slots"][0]["type"] = json!(2)), Some(Problem::NoPassword));
        assert_eq!(with(&|f| f["header"]["params"]["tag"] = json!("00".repeat(16))), Some(Problem::Damaged));
        assert_eq!(with(&|f| f["header"] = Value::Null), Some(Problem::NotAegis));
        assert_eq!(open(b"otpauth://", "").err(), Some(Problem::NotAegis));
        assert_eq!(open("[".repeat(100_000).as_bytes(), "").err(), Some(Problem::NotAegis));
    }

    #[test]
    fn codes_match_the_published_examples() {
        // RFC 6238, appendix B: the digits 1234567890 repeated, in base32.
        let sha1 = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        let sha256 = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZA";
        let sha512 = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNA";
        for (algo, secret, expected) in [
            ("SHA1", sha1, ["94287082", "07081804", "14050471", "65353130"]),
            ("SHA256", sha256, ["46119246", "68084774", "67062674", "77737706"]),
            ("SHA512", sha512, ["90693936", "25091201", "99943326", "47863826"]),
        ] {
            let entry = entry("totp", algo, secret, 8, ("period", 30));
            assert_eq!([59, 1_111_111_109, 1_111_111_111, 20_000_000_000].map(|time| entry.code(time).unwrap()), expected, "{algo}");
        }
        // RFC 4226, appendix D.
        let counters = [0, 1, 9].map(|counter| entry("hotp", "SHA1", sha1, 6, ("counter", counter)).code(0).unwrap());
        assert_eq!(counters, ["755224", "287082", "520489"]);
    }

    /// The truncated number for counter 1 of RFC 4226 is 1094287082; its digits to the base 26 give
    /// the letters.
    #[test]
    fn steam_codes_use_letters() {
        let entry = entry("steam", "SHA1", "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 5, ("period", 30));
        let mut number = 1_094_287_082usize;
        let expected: String = (0..5).map(|_| {
            let letter = char::from(STEAM[number % 26]);
            number /= 26;
            letter
        }).collect();
        assert_eq!(entry.code(59).unwrap(), expected);
        assert_eq!((entry.left(59), entry.left(60)), (Some(1), Some(30)));
    }

    #[test]
    fn a_plain_export_needs_no_password() {
        let good = json!({"type": "totp", "uuid": "a", "name": "Имя\n", "issuer": "", "icon": "AQ==", "icon_mime": "image/png", "info": {"secret": "mfrg g===", "algo": "SHA1", "digits": 6, "period": 30}});
        let mut other = [good.clone(), good.clone(), good.clone(), good.clone()];
        other[0]["type"] = json!("motp");
        other[1]["info"]["secret"] = json!("1");
        other[2]["info"]["digits"] = json!(99);
        other[3]["info"]["period"] = json!(0);
        let mut entries = vec![good];
        entries.extend(other);
        let file = json!({"version": 1, "header": {"slots": null, "params": null}, "db": {"version": 2, "entries": entries}});
        let vault = open(file.to_string().as_bytes(), "x").ok().unwrap();
        assert_eq!((vault.entries.len(), vault.skipped), (1, 4));
        assert_eq!((vault.entries[0].name.as_str(), vault.entries[0].icon.as_deref()), ("Имя", Some("data:image/png;base64,AQ==")));
        assert_eq!(icon(&json!({"icon": "x\"y", "icon_mime": "image/png"})), None);
        assert_eq!(icon(&json!({"icon": "AQ==", "icon_mime": "text/html"})), None);
    }
}
