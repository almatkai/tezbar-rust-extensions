//! A reader for the few forms of DER that a certificate is made of. The bytes come from anywhere, so
//! every length is checked, every step moves forward and nothing here can panic.
use std::fmt::Write;

/// Larger certificates than this do not exist outside of attacks.
pub const LARGEST: usize = 256 * 1024;
/// Of a list inside a certificate, for example of its names.
const MOST: usize = 2000;

pub type Result<T> = std::result::Result<T, String>;

pub const INTEGER: u8 = 0x02;
pub const BITS: u8 = 0x03;
pub const BYTES: u8 = 0x04;
pub const OID: u8 = 0x06;
pub const SEQUENCE: u8 = 0x30;

/// One element: its tag and its content.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Item<'a> {
    pub tag: u8,
    pub body: &'a [u8],
    /// With the tag and the length.
    pub whole: &'a [u8],
}

/// Elements one after the other.
#[derive(Clone, Copy)]
pub struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn next(&mut self) -> Result<Option<Item<'a>>> {
        let all = self.0;
        let Some((&tag, rest)) = all.split_first() else { return Ok(None) };
        if tag & 0x1f == 0x1f {
            return Err("it uses a form of DER that certificates do not have".into());
        }
        let (&first, mut rest) = rest.split_first().ok_or("it ends too early")?;
        let mut length = usize::from(first);
        if first & 0x80 != 0 {
            let count = usize::from(first & 0x7f);
            if count == 0 || count > 4 || rest.len() < count {
                return Err("it holds an impossible length".into());
            }
            length = rest[..count].iter().fold(0, |sum, byte| (sum << 8) | usize::from(*byte));
            rest = &rest[count..];
        }
        if length > rest.len() {
            return Err("it ends too early".into());
        }
        let whole = &all[..all.len() - rest.len() + length];
        self.0 = &rest[length..];
        Ok(Some(Item { tag, body: &rest[..length], whole }))
    }

    /// The next element, which has to be of this kind.
    pub fn take(&mut self, tag: u8) -> Result<Item<'a>> {
        self.next()?.filter(|item| item.tag == tag).ok_or_else(|| "a part of it is missing".into())
    }

    /// The next element if it is of this kind.
    pub fn maybe(&mut self, tag: u8) -> Result<Option<Item<'a>>> {
        if self.0.first() == Some(&tag) { self.next() } else { Ok(None) }
    }

    pub fn all(mut self) -> Result<Vec<Item<'a>>> {
        let mut items = vec![];
        while let Some(item) = self.next()? {
            items.push(item);
            if items.len() > MOST {
                return Err("it holds too many entries".into());
            }
        }
        Ok(items)
    }
}

impl<'a> Item<'a> {
    pub fn inside(&self) -> Reader<'a> {
        Reader(self.body)
    }

    /// The bytes of a bit string and how many bits of the last one do not count.
    pub fn bits(&self) -> Result<(&'a [u8], u8)> {
        match self.body.split_first() {
            Some((&unused, bytes)) if self.tag & 0x1f == BITS && unused < 8 => Ok((bytes, unused)),
            _ => Err("a bit string in it is damaged".into()),
        }
    }

    /// A number without the zero that DER puts before large ones.
    pub fn number(&self) -> &'a [u8] {
        match self.body {
            [0, rest @ ..] if !rest.is_empty() => rest,
            body => body,
        }
    }

    pub fn small(&self) -> Option<u64> {
        let number = self.number();
        (!number.is_empty() && number.len() <= 8).then(|| number.iter().fold(0, |sum, byte| (sum << 8) | u64::from(*byte)))
    }

    /// `1.2.840.113549`
    pub fn oid(&self) -> Result<String> {
        let (mut out, mut value, mut open) = (String::new(), 0u64, false);
        if self.body.is_empty() || self.body.len() > 128 {
            return Err("an object identifier in it is damaged".into());
        }
        for byte in self.body {
            value = value.checked_mul(128).ok_or("an object identifier in it is too large")? | u64::from(byte & 0x7f);
            open = byte & 0x80 != 0;
            if open {
                continue;
            }
            if out.is_empty() {
                let first = (value / 40).min(2);
                let _ = write!(out, "{first}.{}", value - first * 40);
            } else {
                let _ = write!(out, ".{value}");
            }
            value = 0;
        }
        if open { Err("an object identifier in it is damaged".into()) } else { Ok(out) }
    }

    /// Text in any of the encodings that names use.
    pub fn text(&self) -> String {
        match self.tag {
            // BMPString: two bytes for each character.
            0x1e => {
                let units: Vec<u16> = self.body.as_chunks::<2>().0.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
                String::from_utf16_lossy(&units)
            }
            // TeletexString, in practice Latin-1.
            0x14 if std::str::from_utf8(self.body).is_err() => self.body.iter().map(|byte| char::from(*byte)).collect(),
            _ => String::from_utf8_lossy(self.body).into_owned(),
        }
    }

    /// UTCTime or GeneralizedTime, in milliseconds.
    pub fn time(&self) -> Result<i64> {
        let raw = std::str::from_utf8(self.body).unwrap_or_default();
        let full = match self.tag {
            // Years from 50 are of the last century.
            0x17 => format!("{}{raw}", if raw.get(..2).is_some_and(|year| year >= "50") { "19" } else { "20" }),
            0x18 => raw.to_owned(),
            _ => String::new(),
        };
        let digits = full.trim_end_matches('Z');
        let read = |format: &str| chrono::NaiveDateTime::parse_from_str(digits, format).ok();
        let without_seconds = || chrono::NaiveDateTime::parse_from_str(&format!("{digits}00"), "%Y%m%d%H%M%S").ok();
        let time = if digits.len() == 12 { without_seconds() } else { read("%Y%m%d%H%M%S") };
        time.map(|time| time.and_utc().timestamp_millis()).ok_or_else(|| "a date in it cannot be read".into())
    }
}

/// `AB:CD:EF`
pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for (index, byte) in bytes.iter().enumerate() {
        let _ = write!(out, "{}{byte:02X}", if index == 0 { "" } else { ":" });
    }
    out
}

/// A large number in decimal digits. Only short ones, because the work grows with the square.
pub fn decimal(bytes: &[u8]) -> Option<String> {
    if bytes.len() > 64 {
        return None;
    }
    let mut digits = vec![0u8];
    for byte in bytes {
        let mut carry = u32::from(*byte);
        for digit in &mut digits {
            carry += u32::from(*digit) * 256;
            *digit = (carry % 10) as u8;
            carry /= 10;
        }
        while carry > 0 {
            digits.push((carry % 10) as u8);
            carry /= 10;
        }
    }
    Some(digits.iter().rev().map(|digit| char::from(b'0' + digit)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_are_checked() {
        let mut reader = Reader(&[0x02, 1, 5, 0x04, 0x81, 2, 7, 8]);
        assert_eq!(reader.next().unwrap().unwrap().small(), Some(5));
        assert_eq!(reader.take(BYTES).unwrap().body, [7, 8]);
        assert_eq!(reader.next().unwrap(), None);
        for bad in [&[0x30u8][..], &[0x30, 5, 1], &[0x30, 0x80], &[0x30, 0x84, 0xff, 0xff, 0xff, 0xff], &[0x30, 0x85, 1, 1, 1, 1, 1], &[0x1f, 1, 1]] {
            assert!(Reader(bad).next().is_err(), "{bad:?}");
        }
        assert!(Reader(&[5, 0].repeat(MOST + 1)).all().is_err());
    }

    #[test]
    fn values_are_read() {
        let item = |tag: u8, body: &'static [u8]| Item { tag, body, whole: body };
        assert_eq!(item(OID, &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 0x0b]).oid().unwrap(), "1.2.840.113549.1.1.11");
        assert_eq!(item(OID, &[0x55, 0x1d, 0x11]).oid().unwrap(), "2.5.29.17");
        assert_eq!(item(OID, &[0x88, 0x37, 3]).oid().unwrap(), "2.999.3");
        assert!(item(OID, &[0x2a, 0x86]).oid().is_err() && item(OID, &[0xff; 20]).oid().is_err() && item(OID, &[]).oid().is_err());
        assert_eq!(item(0x17, b"260305120000Z").time().unwrap(), 1_772_712_000_000);
        assert_eq!(item(0x18, b"20260305120000Z").time().unwrap(), 1_772_712_000_000);
        assert!(item(0x17, "ы".as_bytes()).time().is_err() && item(0x17, b"").time().is_err());
        assert_eq!(item(0x1e, &[0x04, 0x16, 0, 0x41]).text(), "ЖA");
        assert_eq!((hex(&[1, 0xab]), hex(&[])), ("01:AB".into(), String::new()));
        assert_eq!(decimal(&[1, 0, 1]).unwrap(), "65537");
        assert_eq!(decimal(&[0xff; 9]).unwrap(), "4722366482869645213695");
        assert_eq!((decimal(&[]).unwrap(), decimal(&[1; 65])), ("0".into(), None));
        assert!(item(BITS, &[]).bits().is_err() && item(BITS, &[9, 1]).bits().is_err());
    }
}
