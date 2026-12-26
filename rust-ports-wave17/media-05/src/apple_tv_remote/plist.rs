//! Binary property lists, as far as text entry and "now playing" need them: an archive is a table
//! of objects that point at each other by number.

enum Out<'a> {
    Text(&'a str),
    Data(&'a [u8]),
    Int(u32),
    Uid(u8),
    List(Vec<Out<'a>>),
    Map(Vec<(&'a str, Out<'a>)>),
}

impl Out<'_> {
    /// Adds this object and the ones inside it, and returns its number.
    fn put(&self, objects: &mut Vec<Vec<u8>>) -> u16 {
        fn head(kind: u8, count: usize) -> Vec<u8> {
            match u8::try_from(count) {
                Ok(count) if count < 15 => vec![kind | count],
                _ => [&[kind | 15, 0x12][..], &u32::try_from(count).unwrap_or(u32::MAX).to_be_bytes()].concat(),
            }
        }
        let place = objects.len();
        objects.push(vec![]);
        let bytes = match self {
            Out::Text(text) if text.is_ascii() => [head(0x50, text.len()), text.as_bytes().to_vec()].concat(),
            Out::Text(text) => {
                let units: Vec<u16> = text.encode_utf16().collect();
                [head(0x60, units.len()), units.iter().flat_map(|unit| unit.to_be_bytes()).collect()].concat()
            }
            Out::Data(data) => [head(0x40, data.len()), data.to_vec()].concat(),
            Out::Int(number) => [&[0x12][..], &number.to_be_bytes()].concat(),
            Out::Uid(number) => vec![0x80, *number],
            Out::List(items) => {
                let mut bytes = head(0xa0, items.len());
                bytes.extend(items.iter().flat_map(|item| item.put(objects).to_be_bytes()));
                bytes
            }
            Out::Map(entries) => {
                let mut bytes = head(0xd0, entries.len());
                bytes.extend(entries.iter().flat_map(|(key, _)| Out::Text(key).put(objects).to_be_bytes()));
                bytes.extend(entries.iter().flat_map(|(_, value)| value.put(objects).to_be_bytes()));
                bytes
            }
        };
        objects[place] = bytes;
        // An archive for text entry has a few dozen objects.
        u16::try_from(place).unwrap_or(u16::MAX)
    }

    fn file(&self) -> Vec<u8> {
        let mut objects = vec![];
        self.put(&mut objects);
        let mut file = b"bplist00".to_vec();
        let mut offsets = vec![];
        for object in &objects {
            offsets.extend(u32::try_from(file.len()).unwrap_or(u32::MAX).to_be_bytes());
            file.extend(object);
        }
        let table = file.len() as u64;
        file.extend(offsets);
        // Six unused bytes, the width of an offset and of a reference, the number of objects, the first one.
        file.extend([0, 0, 0, 0, 0, 0, 4, 2]);
        for number in [objects.len() as u64, 0, table] {
            file.extend(number.to_be_bytes());
        }
        file
    }
}

/// The edit of a text field on the television: its text is cleared, or something is added to it.
pub fn edit(session: &[u8], add: Option<&str>) -> Vec<u8> {
    let class = |name| Out::Map(vec![("$classname", Out::Text(name)), ("$classes", Out::List(vec![Out::Text(name), Out::Text("NSObject")]))]);
    let mut change = vec![("$class", Out::Uid(7)), ("targetSessionUUID", Out::Uid(5)), ("keyboardOutput", Out::Uid(2))];
    let mut keys = vec![("$class", Out::Uid(3))];
    if add.is_some() {
        keys.push(("insertionText", Out::Uid(4)));
    } else {
        change.push(("textToAssert", Out::Uid(4)));
    }
    let objects = vec![
        Out::Text("$null"),
        Out::Map(change),
        Out::Map(keys),
        class("TIKeyboardOutput"),
        Out::Text(add.unwrap_or_default()),
        Out::Map(vec![("NS.uuidbytes", Out::Data(session)), ("$class", Out::Uid(6))]),
        class("NSUUID"),
        class("RTITextOperations"),
    ];
    Out::Map(vec![
        ("$version", Out::Int(100_000)),
        ("$archiver", Out::Text("RTIKeyedArchiver")),
        ("$top", Out::Map(vec![("textOperations", Out::Uid(1))])),
        ("$objects", Out::List(objects)),
    ])
    .file()
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Number(f64),
    Text(String),
    Data(Vec<u8>),
    Uid(usize),
    List(Vec<usize>),
    Map(Vec<(usize, usize)>),
    Other,
}

/// A property list from the Apple TV. Objects are read when they are asked for, so nesting in the
/// file cannot use up anything.
pub struct Archive<'a> {
    bytes: &'a [u8],
    offset_width: usize,
    ref_width: usize,
    count: usize,
    root: usize,
    table: usize,
}

fn number(bytes: &[u8]) -> Option<usize> {
    if bytes.is_empty() || bytes.len() > 8 {
        return None;
    }
    usize::try_from(bytes.iter().fold(0u64, |sum, byte| (sum << 8) | u64::from(*byte))).ok()
}

impl<'a> Archive<'a> {
    pub fn open(bytes: &'a [u8]) -> Option<Self> {
        let end = bytes.len().checked_sub(32).filter(|_| bytes.starts_with(b"bplist0"))?;
        let part = |from: usize, length: usize| number(bytes.get(end + from..end + from + length)?);
        Some(Self { bytes, offset_width: part(6, 1)?, ref_width: part(7, 1)?, count: part(8, 8)?, root: part(16, 8)?, table: part(24, 8)? })
    }

    fn at(&self, from: usize, length: usize) -> Option<&'a [u8]> {
        self.bytes.get(from..from.checked_add(length)?)
    }

    fn node(&self, index: usize) -> Option<Node> {
        if index >= self.count {
            return None;
        }
        let place = number(self.at(self.table.checked_add(index.checked_mul(self.offset_width)?)?, self.offset_width)?)?;
        let head = *self.at(place, 1)?.first()?;
        let (kind, low) = (head >> 4, usize::from(head & 15));
        let mut start = place + 1;
        let mut count = low;
        if low == 15 && matches!(kind, 4..=6 | 10 | 13) {
            // The count did not fit: a number follows.
            let width = 1usize << (self.at(start, 1)?.first()? & 7).min(3);
            count = number(self.at(start + 1, width)?)?;
            start += 1 + width;
        }
        let refs = |from: usize| -> Option<Vec<usize>> {
            let all = self.at(from, count.checked_mul(self.ref_width)?)?;
            all.chunks(self.ref_width.max(1)).map(number).collect()
        };
        Some(match kind {
            1 if low <= 3 => {
                let bytes = self.at(start, 1 << low)?;
                let mut wide = [if low == 3 && bytes.first()? & 0x80 != 0 { 0xff } else { 0 }; 8];
                wide[8 - bytes.len()..].copy_from_slice(bytes);
                Node::Number(i64::from_be_bytes(wide) as f64)
            }
            2 if low == 2 => Node::Number(f32::from_be_bytes(self.at(start, 4)?.try_into().ok()?).into()),
            2 if low == 3 => Node::Number(f64::from_be_bytes(self.at(start, 8)?.try_into().ok()?)),
            4 => Node::Data(self.at(start, count)?.to_vec()),
            5 => Node::Text(String::from_utf8_lossy(self.at(start, count)?).into_owned()),
            6 => {
                let units: Vec<u16> = self.at(start, count.checked_mul(2)?)?.chunks(2).map(|pair| pair.iter().fold(0, |sum, byte| (sum << 8) | u16::from(*byte))).collect();
                Node::Text(String::from_utf16_lossy(&units))
            }
            8 => Node::Uid(number(self.at(start, low + 1)?)?),
            10 => Node::List(refs(start)?),
            13 => Node::Map(refs(start)?.into_iter().zip(refs(start + count * self.ref_width)?).collect()),
            _ => Node::Other,
        })
    }

    fn member(&self, map: &Node, name: &str) -> Option<Node> {
        let Node::Map(entries) = map else { return None };
        let (_, value) = entries.iter().find(|(key, _)| matches!(self.node(*key), Some(Node::Text(key)) if key == name))?;
        self.node(*value)
    }

    /// Follows names from the top of the archive. The archive's own "nothing" counts as nothing.
    pub fn find(&self, path: &[&str]) -> Option<Node> {
        let root = self.node(self.root)?;
        let objects = self.member(&root, "$objects")?;
        let mut here = self.member(&root, "$top")?;
        for name in path {
            here = self.member(&here, name)?;
            if let (Node::Uid(index), Node::List(objects)) = (&here, &objects) {
                here = self.node(*objects.get(*index)?)?;
            }
        }
        (here != Node::Text("$null".into())).then_some(here)
    }

    pub fn text(&self, path: &[&str]) -> Option<String> {
        if let Some(Node::Text(text)) = self.find(path) { Some(text) } else { None }
    }

    pub fn number(&self, path: &[&str]) -> Option<f64> {
        if let Some(Node::Number(number)) = self.find(path) { Some(number) } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_can_be_read_back() {
        let long = "Мастер и Маргарита 🙂 ".repeat(20);
        for text in ["rick", "", &long] {
            let bytes = edit(&[9; 16], Some(text));
            let archive = Archive::open(&bytes).unwrap();
            assert_eq!(archive.text(&["textOperations", "keyboardOutput", "insertionText"]).as_deref(), Some(text));
            assert_eq!(archive.find(&["textOperations", "targetSessionUUID", "NS.uuidbytes"]), Some(Node::Data(vec![9; 16])));
            assert_eq!(archive.text(&["textOperations", "$class", "$classname"]).as_deref(), Some("RTITextOperations"));
            assert_eq!(archive.find(&["textOperations", "textToAssert"]), None);
        }
        let bytes = edit(&[9; 16], None);
        let archive = Archive::open(&bytes).unwrap();
        assert_eq!(archive.text(&["textOperations", "textToAssert"]).as_deref(), Some(""));
        assert_eq!(archive.find(&["textOperations", "keyboardOutput", "insertionText"]), None);
    }

    #[test]
    fn numbers_and_nothing() {
        let entries = vec![("rate", Out::Uid(1)), ("none", Out::Uid(0))];
        let whole = Out::Map(vec![("$top", Out::Map(entries)), ("$objects", Out::List(vec![Out::Text("$null"), Out::Int(3)]))]).file();
        let archive = Archive::open(&whole).unwrap();
        assert_eq!((archive.number(&["rate"]), archive.find(&["none"]), archive.find(&["other"])), (Some(3.0), None, None));
    }

    #[test]
    fn damage_is_no_crash() {
        let good = edit(&[1; 16], Some("текст"));
        assert!(Archive::open(b"").is_none() && Archive::open(&[0; 64]).is_none());
        for at in 0..good.len() {
            for value in [0, 0x7f, 0xff] {
                let mut bad = good.clone();
                bad[at] = value;
                if let Some(archive) = Archive::open(&bad) {
                    let _ = archive.find(&["textOperations", "keyboardOutput", "insertionText"]);
                }
            }
        }
    }
}
