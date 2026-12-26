//! Reads YAML written by strangers. Aliases can make a small file huge, so every part that is
//! built costs something from a budget; what is nested too deeply is refused.
use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{json, Map, Value};
use std::{cell::Cell, fmt};

const BUDGET: usize = 4 * 1024 * 1024;
const DEEPEST: usize = 12;

/// The document as JSON, or `None` when it is broken or goes beyond the limits.
pub fn read(text: &str) -> Option<Value> {
    let budget = Cell::new(BUDGET);
    Part { budget: &budget, depth: 0 }.deserialize(serde_yaml::Deserializer::from_str(text)).ok()
}

#[derive(Clone, Copy)]
struct Part<'a> {
    budget: &'a Cell<usize>,
    depth: usize,
}

impl Part<'_> {
    fn pay<E: Error>(&self, bytes: usize) -> Result<(), E> {
        let left = self.budget.get().checked_sub(bytes + 32).ok_or_else(|| E::custom("too large"))?;
        self.budget.set(left);
        Ok(())
    }

    fn inner<E: Error>(&self) -> Result<Self, E> {
        if self.depth >= DEEPEST {
            return Err(E::custom("nested too deeply"));
        }
        Ok(Self { budget: self.budget, depth: self.depth + 1 })
    }
}

impl<'de> DeserializeSeed<'de> for Part<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<Value, D::Error> {
        from.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Part<'_> {
    type Value = Value;

    fn expecting(&self, out: &mut fmt::Formatter) -> fmt::Result {
        out.write_str("plain data")
    }

    fn visit_bool<E: Error>(self, value: bool) -> Result<Value, E> {
        self.pay(0).map(|()| json!(value))
    }

    fn visit_i64<E: Error>(self, value: i64) -> Result<Value, E> {
        self.pay(0).map(|()| json!(value))
    }

    fn visit_u64<E: Error>(self, value: u64) -> Result<Value, E> {
        self.pay(0).map(|()| json!(value))
    }

    fn visit_f64<E: Error>(self, value: f64) -> Result<Value, E> {
        self.pay(0).map(|()| json!(value))
    }

    fn visit_str<E: Error>(self, value: &str) -> Result<Value, E> {
        self.pay(value.len()).map(|()| json!(value))
    }

    fn visit_unit<E: Error>(self) -> Result<Value, E> {
        self.pay(0).map(|()| Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut parts: A) -> Result<Value, A::Error> {
        self.pay(0)?;
        let mut all = vec![];
        while let Some(part) = parts.next_element_seed(self.inner()?)? {
            all.push(part);
        }
        Ok(all.into())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut parts: A) -> Result<Value, A::Error> {
        self.pay(0)?;
        let mut all = Map::new();
        let mut merged = vec![];
        while let Some(key) = parts.next_key_seed(self.inner()?)? {
            let value = parts.next_value_seed(self.inner()?)?;
            match key {
                Value::String(key) if key == "<<" => merged.push(value),
                Value::String(key) => _ = all.insert(key, value),
                Value::Array(_) | Value::Object(_) => return Err(A::Error::custom("a key has to be a word")),
                key => _ = all.insert(key.to_string(), value),
            }
        }
        for value in merged {
            for (key, value) in value.as_object().into_iter().flatten() {
                if !all.contains_key(key) {
                    all.insert(key.clone(), value.clone());
                }
            }
        }
        Ok(all.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_files_are_read() {
        let text = "foo 1:\n  url: https://a.example/<q>\n  tags: [a, 'b']\nbar 0: https://b.example\n1: true\nno: 5.5\n";
        assert_eq!(read(text).unwrap(), json!({"foo 1": {"url": "https://a.example/<q>", "tags": ["a", "b"]}, "bar 0": "https://b.example", "1": true, "no": 5.5}));
        assert_eq!(read("a: &x {b: 1, c: 2}\nd: {<<: *x, c: 3}").unwrap()["d"], json!({"c": 3, "b": 1}));
        assert_eq!(read("Привет: 👋").unwrap()["Привет"], "👋");
    }

    #[test]
    fn hostile_files_are_refused() {
        // Each line holds ten times the one before.
        let mut bomb = String::from("a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n");
        for level in 1..9 {
            let line = [format!("*a{}", level - 1)].iter().cycle().take(10).cloned().collect::<Vec<_>>().join(", ");
            bomb.push_str(&format!("a{level}: &a{level} [{line}]\n"));
        }
        assert_eq!(read(&bomb), None);
        assert_eq!(read(&"[".repeat(100_000)), None);
        assert_eq!(read(&"- ".repeat(50_000)), None);
        assert_eq!(read(&format!("a: {}1{}", "[".repeat(40), "]".repeat(40))), None);
        // A tag changes nothing: the value stays a text.
        assert_eq!(read("a: !!python/object:os.system x"), Some(json!({"a": "x"})));
        for bad in ["a: [", "? [a]\n: b", "a: *gone", "\u{0}"] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }
}
