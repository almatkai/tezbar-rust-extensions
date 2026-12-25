//! Time-based one-time codes (RFC 6238) and the `otpauth://` links that describe them.
use hmac::{digest::KeyInit, Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::Sha1;
use sha2::{Sha256, Sha512};
use url::{form_urlencoded, Url};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Otp {
    /// Base32, capital letters only.
    pub secret: String,
    pub algorithm: String,
    pub digits: u32,
    pub period: u64,
}

/// What a link says besides how to make the code.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub issuer: String,
    pub name: String,
    pub note: String,
    pub tags: Vec<String>,
    pub otp: Otp,
}

/// The bytes of a base32 key. Spaces, dashes, plus signs and padding are how services print it.
fn decode(secret: &str) -> Option<Vec<u8>> {
    let (mut out, mut buffer, mut bits) = (vec![], 0u32, 0u32);
    for c in secret.chars() {
        let digit = match c {
            'A'..='Z' => u32::from(c) - u32::from('A'),
            '2'..='7' => u32::from(c) - u32::from('2') + 26,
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

fn sign<M: Mac + KeyInit>(key: &[u8], counter: u64) -> Option<Vec<u8>> {
    let mut mac = <M as Mac>::new_from_slice(key).ok()?;
    mac.update(&counter.to_be_bytes());
    Some(mac.finalize().into_bytes().to_vec())
}

impl Otp {
    /// The code at a time in seconds since 1970.
    pub fn code(&self, time: i64) -> Option<String> {
        let key = decode(&self.secret)?;
        let counter = u64::try_from(time).ok()?.checked_div(self.period)?;
        let hash = match self.algorithm.as_str() {
            "SHA256" => sign::<Hmac<Sha256>>(&key, counter),
            "SHA512" => sign::<Hmac<Sha512>>(&key, counter),
            _ => sign::<Hmac<Sha1>>(&key, counter),
        }?;
        let start = usize::from(hash.last()? & 15);
        let bytes: [u8; 4] = hash.get(start..start + 4)?.try_into().ok()?;
        let number = u64::from(u32::from_be_bytes(bytes) & 0x7fff_ffff) % 10u64.checked_pow(self.digits)?;
        Some(format!("{number:0width$}", width = usize::try_from(self.digits).ok()?))
    }

    pub fn step(&self) -> i64 {
        i64::try_from(self.period).unwrap_or(30).max(1)
    }

    /// Seconds until the code changes.
    pub fn left(&self, time: i64) -> i64 {
        self.step() - time.rem_euclid(self.step())
    }
}

/// `%25XX` becomes `%XX`: some exports encode a link twice.
fn undo_double_encoding(raw: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(raw.len()), raw);
    while let Some(at) = rest.find("%25") {
        let after = &rest[at + 3..];
        out.push_str(&rest[..=at]);
        let doubled = after.as_bytes().get(..2).is_some_and(|two| two.iter().all(u8::is_ascii_hexdigit));
        if !doubled {
            out.push_str("25");
        }
        rest = after;
    }
    out + rest
}

fn number<T: std::str::FromStr>(value: Option<&str>, usual: T, what: &str) -> Result<T, String> {
    match value.map(str::trim) {
        None | Some("" | "null") => Ok(usual),
        Some(value) => value.parse().map_err(|_| format!("The {what} in this one-time code link is not a number")),
    }
}

/// `None` for links that are no time-based codes, and for entries in the trash of Ente.
pub fn read(raw: &str) -> Result<Option<Entry>, String> {
    const BROKEN: &str = "This is not a valid otpauth:// link";
    if raw.len() > 100_000 {
        return Err(BROKEN.into());
    }
    let url = Url::parse(&undo_double_encoding(raw.trim()).replace("&amp%3B", "&").replace("&amp;", "&")).map_err(|_| BROKEN)?;
    if url.scheme() != "otpauth" {
        return Err(BROKEN.into());
    }
    match url.host_str().map(str::to_ascii_lowercase).as_deref() {
        Some("totp") => {}
        Some("hotp" | "steam") => return Ok(None),
        _ => return Err(BROKEN.into()),
    }
    let pairs: Vec<(String, String)> = url.query_pairs().map(|(key, value)| (key.to_ascii_lowercase(), value.into_owned())).collect();
    let value = |name: &str| pairs.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str());

    let secret: String = value("secret")
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '+' | '='))
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if decode(&secret).is_none() {
        return Err("The secret of this one-time code is not valid".into());
    }
    let digits = number(value("digits"), 6, "number of digits")?;
    let period = number(value("period"), 30, "period")?;
    if !(1..=10).contains(&digits) || !(1..=86_400).contains(&period) {
        return Err("This one-time code has an unusual length or period".into());
    }
    let algorithm = value("algorithm").unwrap_or_default().to_ascii_uppercase().replace('-', "");
    let algorithm = match algorithm.strip_prefix("ALGORITHM.").unwrap_or(&algorithm) {
        "" | "NULL" | "SHA1" => "SHA1",
        "SHA256" => "SHA256",
        "SHA512" => "SHA512",
        _ => return Err("This one-time code uses an algorithm that is not supported".into()),
    };

    let path = url.path().trim_start_matches('/').replace('+', "%2B").replace('&', "%26");
    let label = form_urlencoded::parse(format!("l={path}").as_bytes()).next().map(|(_, label)| label.into_owned()).unwrap_or_default();
    let (before, after) = label.split_once(':').unwrap_or(("", &label));
    let issuer = value("issuer").map(str::trim).filter(|issuer| !issuer.is_empty()).unwrap_or(before.trim()).to_owned();

    let display: Value = match value("codedisplay").map(str::trim) {
        None | Some("" | "null") => Value::Null,
        Some(display) => serde_json::from_str(display).map_err(|_| BROKEN)?,
    };
    if display["trashed"] == true {
        return Ok(None);
    }
    let tags = display["tags"].as_array().into_iter().flatten().filter_map(Value::as_str);
    Ok(Some(Entry {
        issuer,
        name: after.trim().to_owned(),
        note: display["note"].as_str().unwrap_or_default().trim().to_owned(),
        tags: tags.map(str::trim).filter(|tag| !tag.is_empty()).map(str::to_owned).collect(),
        otp: Otp { secret, algorithm: algorithm.into(), digits, period },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(link: &str) -> Entry {
        read(link).unwrap().unwrap()
    }

    #[test]
    fn codes_match_the_published_examples() {
        // RFC 6238, appendix B: the digits 1234567890 repeated, in base32.
        let sha1 = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        let sha256 = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZA";
        let sha512 = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNA";
        for (algorithm, secret, expected) in [
            ("SHA1", sha1, ["94287082", "07081804", "14050471", "65353130"]),
            ("SHA256", sha256, ["46119246", "68084774", "67062674", "77737706"]),
            ("SHA512", sha512, ["90693936", "25091201", "99943326", "47863826"]),
        ] {
            let otp = Otp { secret: secret.into(), algorithm: algorithm.into(), digits: 8, period: 30 };
            assert_eq!([59, 1_111_111_109, 1_111_111_111, 20_000_000_000].map(|time| otp.code(time).unwrap()), expected, "{algorithm}");
        }
    }

    #[test]
    fn the_time_left_counts_down() {
        let otp = entry("otpauth://totp/a?secret=MFRGG&digits=10").otp;
        assert_eq!([otp.left(0), otp.left(29), otp.left(30), otp.left(-1)], [30, 1, 30, 1]);
        assert_eq!((otp.code(-1), otp.code(0).unwrap().len()), (None, 10));
    }

    #[test]
    fn names_come_from_the_label_and_the_issuer() {
        let found = entry("otpauth://totp/ACME%20Co:%20john+x@email.com?secret=mfrg-g%20&issuer=&algorithm=sha-256&digits=8&period=60");
        assert_eq!((found.issuer.as_str(), found.name.as_str(), found.otp.secret.as_str()), ("ACME Co", "john+x@email.com", "MFRGG"));
        assert_eq!((found.otp.algorithm.as_str(), found.otp.digits, found.otp.period), ("SHA256", 8, 60));
        let found = entry("otpauth://totp/%D0%98%D0%BC%D1%8F%20%F0%9F%94%90?secret=MFRGG&issuer=GitHub");
        assert_eq!((found.issuer.as_str(), found.name.as_str()), ("GitHub", "Имя 🔐"));
    }

    #[test]
    fn exports_with_known_mistakes_are_read() {
        let display = "codeDisplay=%7B%22tags%22%3A%5B%22%20work%20%22%5D%2C%22note%22%3A%22https%3A%2F%2Fa.b%22%2C%22trashed%22%3Afalse%7D";
        let found = entry(&format!("otpauth://totp/Shop%2525:me?issuer&secret=MF+RG-G&amp%3Bperiod=null&digits=null&algorithm=Algorithm.sha512&{display}"));
        assert_eq!((found.otp.period, found.otp.digits, found.otp.algorithm.as_str()), (30, 6, "SHA512"));
        assert_eq!((found.issuer.as_str(), found.note.as_str(), found.tags.as_slice()), ("Shop%", "https://a.b", ["work".to_owned()].as_slice()));
        assert_eq!(undo_double_encoding("%2541%25zz%25"), "%41%25zz%25");
    }

    #[test]
    fn other_codes_and_the_trash_are_skipped() {
        for link in ["otpauth://hotp/a?secret=MFRGG&counter=1", "otpauth://steam/a?secret=MFRGG", "otpauth://totp/a?secret=MFRGG&codeDisplay=%7B%22trashed%22%3Atrue%7D"] {
            assert_eq!(read(link), Ok(None), "{link}");
        }
    }

    #[test]
    fn broken_links_are_refused_without_their_secret() {
        for link in [
            "", "https://example.com", "otpauth://totp/a", "otpauth://totp/a?secret=MFRGG1", "otpauth://totp/a?secret=MFRGG&digits=11",
            "otpauth://totp/a?secret=MFRGG&digits=x", "otpauth://totp/a?secret=MFRGG&period=0", "otpauth://totp/a?secret=MFRGG&algorithm=MD5",
            "otpauth://totp/a?secret=MFRGG&codeDisplay=%7B",
        ] {
            assert!(!read(link).unwrap_err().contains("MFRGG"), "{link}");
        }
    }
}
