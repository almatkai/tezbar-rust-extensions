//! Reading the binary format of Minecraft's `servers.dat`, and the target of a Windows shortcut.
use serde_json::{json, Map, Value};

struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.rest.split_at_checked(count)?;
        self.rest = rest;
        Some(taken)
    }

    fn number(&mut self, bytes: usize) -> Option<u64> {
        Some(self.take(bytes)?.iter().fold(0, |sum, byte| (sum << 8) | u64::from(*byte)))
    }

    fn count(&mut self, bytes: usize) -> Option<usize> {
        usize::try_from(self.number(bytes)?).ok()
    }

    fn text(&mut self) -> Option<String> {
        let length = self.count(2)?;
        self.take(length).map(java_text)
    }

    /// The value of a tag. Only texts, lists and compounds matter here; the others become `null`.
    fn value(&mut self, kind: u8, depth: usize) -> Option<Value> {
        let width = match kind {
            1 => 1,
            2 => 2,
            3 | 5 => 4,
            4 | 6 => 8,
            7 => self.count(4)?,
            11 => self.count(4)?.checked_mul(4)?,
            12 => self.count(4)?.checked_mul(8)?,
            8 => return self.text().map(Value::String),
            9 if depth > 0 => return self.list(depth - 1),
            10 if depth > 0 => return self.compound(depth - 1),
            _ => return None,
        };
        self.take(width).map(|_| Value::Null)
    }

    fn list(&mut self, depth: usize) -> Option<Value> {
        let (kind, count) = (*self.take(1)?.first()?, self.count(4)?);
        // A list of nothing takes no room, whatever it says about its length.
        if kind == 0 {
            return Some(json!([]));
        }
        (0..count).map(|_| self.value(kind, depth)).collect::<Option<Vec<_>>>().map(Value::Array)
    }

    fn compound(&mut self, depth: usize) -> Option<Value> {
        let mut found = Map::new();
        loop {
            let kind = *self.take(1)?.first()?;
            if kind == 0 {
                return Some(Value::Object(found));
            }
            let name = self.text()?;
            found.insert(name, self.value(kind, depth)?);
        }
    }
}

/// Java writes characters beyond the basic plane as two surrogates of three bytes each.
fn java_text(bytes: &[u8]) -> String {
    if let Ok(plain) = std::str::from_utf8(bytes) {
        return plain.to_owned();
    }
    let mut units = vec![];
    let mut rest = bytes;
    while let [first, tail @ ..] = rest {
        let low = |index: usize| tail.get(index).map_or(0, |byte| u16::from(byte & 0x3f));
        let (unit, used) = match first {
            0..=0x7f => (u16::from(*first), 1),
            0xc0..=0xdf => (u16::from(first & 0x1f) << 6 | low(0), 2),
            0xe0..=0xef => (u16::from(first & 0x0f) << 12 | low(0) << 6 | low(1), 3),
            _ => (0xfffd, 1),
        };
        units.push(unit);
        rest = rest.get(used..).unwrap_or_default();
    }
    String::from_utf16_lossy(&units)
}

/// The root compound of a file, or `None` when it is damaged.
pub fn read(bytes: &[u8]) -> Option<Value> {
    let mut reader = Reader { rest: bytes };
    if reader.take(1)? != [10] {
        return None;
    }
    reader.text()?;
    reader.compound(16)
}

/// The program that a Windows shortcut (`.lnk`) starts.
pub fn shortcut(bytes: &[u8]) -> Option<String> {
    let word = |at: usize| bytes.get(at..at.checked_add(4)?).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
    let place = |at: usize| usize::try_from(word(at)?).ok();
    if word(0)? != 0x4c {
        return None;
    }
    let (flags, mut info) = (word(20)?, 0x4c);
    if flags & 1 != 0 {
        info += 2 + usize::from(u16::from_le_bytes(bytes.get(info..info + 2)?.try_into().ok()?));
    }
    // Without a local path there is nothing to start.
    if flags & 2 == 0 || word(info + 8)? & 1 == 0 {
        return None;
    }
    let found = if place(info + 4)? >= 0x24 {
        let start = info.checked_add(place(info + 28)?)?;
        let units = bytes.get(start..)?.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair));
        String::from_utf16_lossy(&units.take_while(|unit| *unit != 0).collect::<Vec<_>>())
    } else {
        let start = info.checked_add(place(info + 16)?)?;
        let path: Vec<u8> = bytes.get(start..)?.iter().copied().take_while(|byte| *byte != 0).collect();
        // The old form uses the code page of the system; only plain letters are certain.
        String::from_utf8(path).ok().filter(|path| path.is_ascii())?
    };
    Some(found).filter(|path| !path.is_empty() && path.len() < 2000)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Vec<u8> {
        let mut out = u16::try_from(value.len()).unwrap().to_be_bytes().to_vec();
        out.extend(value.as_bytes());
        out
    }

    #[test]
    fn servers_are_found_between_other_tags() {
        let mut file = vec![10, 0, 0, 1];
        file.extend(text("odd"));
        file.push(7);
        file.push(9);
        file.extend(text("servers"));
        file.extend([10, 0, 0, 0, 1, 8]);
        file.extend(text("name"));
        file.extend(text("Мой сервер"));
        file.push(3);
        file.extend(text("n"));
        file.extend([0, 0, 0, 1, 11]);
        file.extend(text("numbers"));
        file.extend([0, 0, 0, 1, 1, 2, 3, 4, 0, 0]);
        assert_eq!(read(&file).unwrap()["servers"][0]["name"], "Мой сервер");
        for cut in 0..file.len() {
            assert!(read(&file[..cut]).is_none(), "{cut}");
        }
    }

    #[test]
    fn hostile_files_end_quickly() {
        let mut deep = vec![10, 0, 0];
        for _ in 0..5000 {
            deep.extend([10, 0, 0]);
        }
        assert!(read(&deep).is_none());
        assert!(read(&[10, 0, 0, 9, 0, 0, 1, 255, 255, 255, 255]).is_none());
        assert_eq!(read(&[10, 0, 0, 9, 0, 0, 0, 255, 255, 255, 255, 0]).unwrap()[""], json!([]));
    }

    #[test]
    fn java_writes_emoji_as_two_halves() {
        assert_eq!(java_text(&[0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x80, b'!', 0xc0, 0x80]), "😀!\0");
        java_text(&[0xe0]);
    }

    #[test]
    fn a_shortcut_names_its_program() {
        let mut link = vec![0; 0x4c];
        link[0] = 0x4c;
        link[20] = 3;
        link.extend([4, 0, 9, 9, 9, 9]);
        let path: Vec<u8> = "C:\\Игры\\prismlauncher.exe\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        for word in [0x24 + 200, 0x24, 1, 0, 0, 0, 0, 0x24, 0] {
            link.extend(u32::to_le_bytes(word));
        }
        link.extend(path);
        assert_eq!(shortcut(&link).as_deref(), Some("C:\\Игры\\prismlauncher.exe"));
        for cut in 0..100 {
            shortcut(&link[..cut]);
        }
        assert_eq!(shortcut(b"no shortcut at all"), None);
    }
}
