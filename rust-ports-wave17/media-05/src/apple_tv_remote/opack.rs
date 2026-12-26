//! OPACK, the binary form of every message between a remote and an Apple TV. One leading byte says
//! what follows; a value that was already written may be replaced by its number.
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Null,
    Bool(bool),
    Int(u64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
    List(Vec<Op>),
    Map(Vec<(String, Op)>),
}

/// Limits for what a device sends: values in all, bytes in all (repeats included), nesting.
const VALUES: usize = 50_000;
const BYTES: usize = 8 * 1024 * 1024;
const DEPTH: usize = 24;
const BAD: &str = "The Apple TV sent something that is not understood";

impl From<&str> for Op {
    fn from(text: &str) -> Self {
        Op::Text(text.into())
    }
}

impl From<u64> for Op {
    fn from(number: u64) -> Self {
        Op::Int(number)
    }
}

impl From<f64> for Op {
    fn from(number: f64) -> Self {
        Op::Float(number)
    }
}

impl From<Vec<u8>> for Op {
    fn from(bytes: Vec<u8>) -> Self {
        Op::Bytes(bytes)
    }
}

impl Op {
    pub fn map<const N: usize>(entries: [(&str, Op); N]) -> Op {
        Op::Map(entries.into_iter().map(|(key, value)| (key.to_owned(), value)).collect())
    }

    pub fn entries(&self) -> &[(String, Op)] {
        if let Op::Map(entries) = self { entries } else { &[] }
    }

    pub fn get(&self, key: &str) -> &Op {
        self.entries().iter().find(|(name, _)| name == key).map_or(&Op::Null, |(_, value)| value)
    }

    pub fn text(&self) -> Option<&str> {
        if let Op::Text(text) = self { Some(text) } else { None }
    }

    pub fn bytes(&self) -> Option<&[u8]> {
        if let Op::Bytes(bytes) = self { Some(bytes) } else { None }
    }

    pub fn int(&self) -> Option<u64> {
        if let Op::Int(number) = self { Some(*number) } else { None }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![];
        self.put(&mut out, &mut HashMap::new());
        out
    }

    fn put(&self, out: &mut Vec<u8>, seen: &mut HashMap<Vec<u8>, usize>) {
        let short = |count: usize| u8::try_from(count).unwrap_or(15).min(15);
        match self {
            Op::List(items) => {
                out.push(0xd0 + short(items.len()));
                items.iter().for_each(|item| item.put(out, seen));
                if items.len() >= 15 {
                    out.push(3);
                }
            }
            Op::Map(entries) => {
                out.push(0xe0 + short(entries.len()));
                for (key, value) in entries {
                    Op::Text(key.clone()).put(out, seen);
                    value.put(out, seen);
                }
                if entries.len() >= 15 {
                    out.push(3);
                }
            }
            _ => {
                let bytes = self.scalar();
                // An empty text is one byte as well, but `Reader` gives it a number.
                if bytes.len() == 1 && !matches!(self, Op::Text(_) | Op::Bytes(_)) {
                    return out.extend(bytes);
                }
                let next = seen.len();
                match seen.get(&bytes).map(|index| u8::try_from(*index)) {
                    Some(Ok(index)) if index < 0x21 => out.push(0xa0 + index),
                    Some(Ok(index)) => out.extend([0xc1, index]),
                    // Repeating a value in full is always allowed.
                    Some(Err(_)) => out.extend(bytes),
                    None => {
                        out.extend(&bytes);
                        seen.insert(bytes, next);
                    }
                }
            }
        }
    }

    fn scalar(&self) -> Vec<u8> {
        /// A leading byte, a length and the data. `kinds` are the leading bytes for longer and longer lengths.
        fn block(short: u8, kinds: [u8; 3], data: &[u8]) -> Vec<u8> {
            let mut out = match (u8::try_from(data.len()), u16::try_from(data.len())) {
                (Ok(length), _) if length <= 0x20 => vec![short + length],
                (Ok(length), _) => vec![kinds[0], length],
                (_, Ok(length)) => [&[kinds[1]][..], &length.to_le_bytes()].concat(),
                _ => [&[kinds[2]][..], &u32::try_from(data.len()).unwrap_or(u32::MAX).to_le_bytes()].concat(),
            };
            out.extend(data);
            out
        }
        match self {
            Op::Bool(true) => vec![1],
            Op::Bool(false) => vec![2],
            Op::Int(number) => match (u8::try_from(*number), u16::try_from(*number), u32::try_from(*number)) {
                (Ok(small), _, _) if small < 0x28 => vec![small + 8],
                (Ok(byte), _, _) => vec![0x30, byte],
                (_, Ok(short), _) => [&[0x31][..], &short.to_le_bytes()].concat(),
                (_, _, Ok(int)) => [&[0x32][..], &int.to_le_bytes()].concat(),
                _ => [&[0x33][..], &number.to_le_bytes()].concat(),
            },
            Op::Float(number) => [&[0x36][..], &number.to_le_bytes()].concat(),
            Op::Text(text) => block(0x40, [0x61, 0x62, 0x64], text.as_bytes()),
            Op::Bytes(bytes) => block(0x70, [0x91, 0x92, 0x93], bytes),
            _ => vec![4],
        }
    }

    pub fn decode(bytes: &[u8]) -> Result<Op, String> {
        let mut reader = Reader { bytes, at: 0, seen: vec![], known: HashSet::new(), values: VALUES, left: BYTES };
        reader.value(DEPTH).ok_or_else(|| BAD.into())
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    seen: Vec<Op>,
    known: HashSet<&'a [u8]>,
    values: usize,
    left: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(count)?;
        let part = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(part)
    }

    /// A little-endian number.
    fn number(&mut self, width: usize) -> Option<u64> {
        let mut bytes = [0; 8];
        bytes.get_mut(..width)?.copy_from_slice(self.take(width)?);
        Some(u64::from_le_bytes(bytes))
    }

    fn block(&mut self, width: usize) -> Option<&'a [u8]> {
        let length = usize::try_from(self.number(width)?).ok()?;
        self.take(length)
    }

    fn value(&mut self, depth: usize) -> Option<Op> {
        self.values = self.values.checked_sub(1)?;
        let depth = depth.checked_sub(1)?;
        let start = self.at;
        let kind = *self.take(1)?.first()?;
        let text = |bytes: &[u8]| Op::Text(String::from_utf8_lossy(bytes).into_owned());
        let value = match kind {
            1 => return Some(Op::Bool(true)),
            2 => return Some(Op::Bool(false)),
            4 => return Some(Op::Null),
            5 => Op::Bytes(self.take(16)?.to_vec()),
            6 => Op::Int(self.number(8)?),
            0x08..=0x2f => return Some(Op::Int(u64::from(kind) - 8)),
            0x30..=0x33 => Op::Int(self.number(1 << (kind & 3))?),
            0x35 => Op::Float(f32::from_le_bytes(self.take(4)?.try_into().ok()?).into()),
            0x36 => Op::Float(f64::from_le_bytes(self.take(8)?.try_into().ok()?)),
            0x40..=0x60 => text(self.take(usize::from(kind - 0x40))?),
            0x61..=0x64 => text(self.block(usize::from(kind & 15))?),
            0x70..=0x90 => Op::Bytes(self.take(usize::from(kind - 0x70))?.to_vec()),
            0x91..=0x94 => Op::Bytes(self.block(1 << ((kind & 15) - 1))?.to_vec()),
            0xa0..=0xc4 => {
                let index = if kind <= 0xc0 { usize::from(kind - 0xa0) } else { usize::try_from(self.number(usize::from(kind - 0xc0))?).ok()? };
                let value = self.seen.get(index)?.clone();
                self.spend(&value)?;
                return Some(value);
            }
            0xd0..=0xdf => {
                let mut items = vec![];
                while self.another(kind & 15, items.len())? {
                    items.push(self.value(depth)?);
                }
                return Some(Op::List(items));
            }
            0xe0..=0xef => {
                let mut entries = vec![];
                while self.another(kind & 15, entries.len())? {
                    let key = match self.value(depth)? {
                        Op::Text(key) => key,
                        Op::Int(key) => key.to_string(),
                        _ => String::new(),
                    };
                    entries.push((key, self.value(depth)?));
                }
                return Some(Op::Map(entries));
            }
            _ => return None,
        };
        self.spend(&value)?;
        if self.known.insert(self.bytes.get(start..self.at)?) {
            self.seen.push(value.clone());
        }
        Some(value)
    }

    /// Whether a collection has one more entry. Fifteen or more end with a mark instead of a count.
    fn another(&mut self, count: u8, have: usize) -> Option<bool> {
        if count < 15 {
            return Some(have < usize::from(count));
        }
        let end = *self.bytes.get(self.at)? == 3;
        self.at += usize::from(end);
        Some(!end)
    }

    fn spend(&mut self, value: &Op) -> Option<()> {
        let size = match value {
            Op::Text(text) => text.len(),
            Op::Bytes(bytes) => bytes.len(),
            _ => 8,
        };
        self.left = self.left.checked_sub(size)?;
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_button_press_has_the_known_bytes() {
        let press = Op::map([("_i", "_hidC".into()), ("_t", 2.into()), ("_c", Op::map([("_hBtS", 1.into()), ("_hidC", 6.into())])), ("_x", 300.into())]);
        let mut expected = vec![0xe4, 0x42];
        expected.extend(b"_i\x45_hidC\x42_t\x0a\x42_c\xe2\x45_hBtS\x09");
        // The second "_hidC" is the number of the first one.
        expected.extend([0xa1, 0x0e]);
        expected.extend(b"\x42_x\x31\x2c\x01");
        assert_eq!(press.encode(), expected);
        assert_eq!(Op::decode(&expected).unwrap(), press);
    }

    #[test]
    fn everything_comes_back() {
        let long = "Привет 🙂 ".repeat(40);
        let sizes = [0, 0x27, 0x28, 0xff, 0x100, 0xffff, 0x10000, u64::from(u32::MAX) + 1].map(Op::Int).to_vec();
        let many: Vec<_> = (0..300).map(|n| Op::Text(format!("text {n}"))).collect();
        let whole = Op::map([
            ("a", Op::Null), ("b", Op::Bool(true)), ("c", Op::Bool(false)), ("d", 1.5.into()), ("e", "".into()), ("f", long.as_str().into()),
            ("g", vec![7; 33].into()), ("h", vec![7; 70_000].into()), ("i", Op::List(sizes)), ("j", Op::List([many.clone(), many].concat())), ("k", 1.5.into()),
        ]);
        assert_eq!(Op::decode(&whole.encode()).unwrap(), whole);
        assert_eq!((whole.get("e").text(), whole.get("nope"), whole.get("h").bytes().map(<[u8]>::len)), (Some(""), &Op::Null, Some(70_000)));
    }

    #[test]
    fn damaged_messages_are_refused() {
        let good = Op::map([("a", "long enough".into()), ("b", Op::List(vec![1.into(), 2.5.into()]))]).encode();
        for end in 0..good.len() {
            assert!(Op::decode(&good[..end]).is_err(), "{end}");
        }
        for bad in [&[0xff][..], &[0xa0], &[0x34, 1], &[0xc4, 255, 255, 255, 255], &[0x94, 255, 255, 255, 255, 255, 255, 255, 255], &[0xdf, 8], &[0xd1; 100]] {
            assert!(Op::decode(bad).is_err(), "{bad:?}");
        }
        // A long text repeated by number does not fill the memory.
        let mut bomb = vec![0xdf, 0x62, 0xff, 0xff];
        bomb.extend(vec![b'x'; 0xffff]);
        bomb.extend(vec![0xa0; 40_000]);
        bomb.push(3);
        assert!(Op::decode(&bomb).is_err());
    }
}
