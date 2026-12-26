//! JSON, YAML, JavaScript literals, PHP's serialized data and the glossary.
use super::{
    json::{compact, parse, parse_object, pretty, Entries, Val},
    table::php,
    words::trimmed,
    yaml, Script,
};
use crate::kit::js_number;

pub fn format(text: &str) -> Script {
    Ok(pretty(&parse(text)?).into())
}

pub fn minify(text: &str) -> Script {
    Ok(compact(&parse(text)?).into())
}

pub fn to_yaml(text: &str) -> Script {
    Ok(yaml::to_yaml(&parse(text)?).into())
}

pub fn from_yaml(text: &str) -> Script {
    Ok(pretty(&yaml::parse(text)?).into())
}

/// Puts keys in order, whole numbers first, and lists by their JSON text.
fn sorted(value: Val) -> Val {
    match value {
        Val::List(rows) => {
            let mut rows: Vec<(Vec<u16>, Val)> = rows.into_iter().map(sorted).map(|row| (compact(&row).encode_utf16().collect(), row)).collect();
            rows.sort_by(|a, b| a.0.cmp(&b.0));
            Val::List(rows.into_iter().map(|(_, row)| row).collect())
        }
        Val::Map(rows) => {
            let mut rows: Vec<(String, Val)> = rows.into_iter().map(|(key, value)| (key, sorted(value))).collect();
            let place = |key: &str| {
                let index = key.parse::<u32>().ok().filter(|index| index.to_string() == key && *index < u32::MAX);
                (index.is_none(), index, key.encode_utf16().collect::<Vec<u16>>())
            };
            rows.sort_by_cached_key(|(key, _)| place(key));
            Val::Map(rows)
        }
        value => value,
    }
}

pub fn sort(text: &str) -> Script {
    Ok(pretty(&sorted(parse(text)?)).into())
}

/// Only literals: code in the text is refused, never run.
pub fn js_to_json(text: &str) -> Script {
    Ok(compact(&parse_object(text)?).into())
}

pub fn js_to_php(text: &str) -> Script {
    // A result of an earlier run below the object goes first.
    let source = text.split_once("\n\n// Result:").map_or(text, |(source, _)| source);
    let value = parse_object(source)?;
    if !matches!(value, Val::List(_) | Val::Map(_)) {
        return Err("This needs a JavaScript object or array".into());
    }
    Ok(format!("{source}\n\n// Result:\n\n{};", php(&value, 0)).into())
}

const DEPTH: usize = 100;

struct Php<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Php<'a> {
    fn wrong(&self, what: &str) -> String {
        format!("The PHP data cannot be read at character {}: {what}", self.text.get(..self.at).unwrap_or(self.text).chars().count() + 1)
    }

    fn take(&mut self, wanted: &str) -> Result<(), String> {
        if !self.text[self.at..].starts_with(wanted) {
            return Err(self.wrong(&format!("{wanted:?} is missing")));
        }
        self.at += wanted.len();
        Ok(())
    }

    fn until(&mut self, end: char) -> Result<&'a str, String> {
        let part = self.text[self.at..].split_once(end).ok_or_else(|| self.wrong(&format!("{end:?} is missing")))?.0;
        self.at += part.len() + end.len_utf8();
        Ok(part)
    }

    fn count(&mut self) -> Result<usize, String> {
        let count = self.until(':')?;
        count.parse().map_err(|_| self.wrong("a length is no number"))
    }

    /// Lengths count bytes.
    fn string(&mut self) -> Result<&'a str, String> {
        let length = self.count()?;
        self.take("\"")?;
        let text = self.at.checked_add(length).and_then(|end| self.text.get(self.at..end)).ok_or_else(|| self.wrong("a text does not have the length it claims"))?;
        self.at += length;
        self.take("\"")?;
        Ok(text)
    }

    fn array(&mut self, depth: usize) -> Result<Val, String> {
        let count = self.count()?;
        self.take("{")?;
        let mut entries = Entries::default();
        let mut list = true;
        for at in 0..count {
            let key = match self.value(depth + 1)? {
                Val::Num(key) => {
                    list &= key == at.to_string();
                    key
                }
                Val::Str(key) => {
                    list = false;
                    key
                }
                _ => return Err(self.wrong("this cannot be a key")),
            };
            let value = self.value(depth + 1)?;
            entries.set(key, value);
        }
        self.take("}")?;
        Ok(if list { Val::List(entries.rows.into_iter().map(|(_, value)| value).collect()) } else { Val::Map(entries.rows) })
    }

    fn value(&mut self, depth: usize) -> Result<Val, String> {
        if depth > DEPTH {
            return Err(self.wrong("it is nested too deeply"));
        }
        let kind = self.text[self.at..].chars().next().ok_or_else(|| self.wrong("it ends too early"))?;
        self.at += kind.len_utf8();
        self.take(if kind == 'N' { ";" } else { ":" })?;
        Ok(match kind {
            'N' => Val::Null,
            'b' => match self.until(';')? {
                "0" => Val::Bool(false),
                "1" => Val::Bool(true),
                _ => return Err(self.wrong("a yes or no is neither 0 nor 1")),
            },
            'i' => {
                let digits = self.until(';')?;
                Val::Num(digits.parse::<i64>().map_err(|_| self.wrong("a whole number is none"))?.to_string())
            }
            'd' => match self.until(';')? {
                // JSON has no way to write these.
                "INF" | "-INF" | "NAN" => Val::Null,
                digits => Val::Num(js_number(digits.parse().map_err(|_| self.wrong("a number is none"))?)),
            },
            's' => {
                let text = self.string()?;
                self.take(";")?;
                Val::Str(text.into())
            }
            'a' => self.array(depth)?,
            'O' => {
                if self.string()? != "stdClass" {
                    return Err(self.wrong("only plain objects can be converted"));
                }
                self.take(":")?;
                self.array(depth)?
            }
            _ => return Err(self.wrong("this kind of value is not known")),
        })
    }
}

pub fn php_to_json(text: &str) -> Script {
    let mut php = Php { text, at: 0 };
    let value = php.value(0)?;
    if php.at < text.len() {
        return Err(php.wrong("something follows after the end"));
    }
    Ok(match value {
        Val::Str(text) => text,
        value => pretty(&value),
    }
    .into())
}

/// `1:30:15` as a number of seconds below the text.
pub fn seconds(text: &str) -> Script {
    let mut total = 0.0;
    if trimmed(text).is_empty() {
        return Err("Write a time such as 1:30:15".into());
    }
    for (part, unit) in text.split(':').zip([3600.0, 60.0, 1.0]) {
        total += unit * super::codes::number(part).ok_or("This is no time such as 1:30:15")?;
    }
    Ok(format!("{text}\n\n{}", js_number(total)).into())
}

const GLOSSARY_HELP: &str = "This script makes an empty glossary for a project: a Markdown file with an index and a section for every letter.

1. Run it without any text. It gives you the JSON it needs.
2. Write the name of your project into \"projectName\". Set \"includeSamples\" to true if you want to see two sample entries.
3. Run it again on that JSON.
";

const GLOSSARY_SAMPLES: &str = "
### Estimate
What we think a task will cost, before anybody has started on it.

### Epic
A large task that is split into smaller ones. See also [Estimate](#estimate).
";

pub fn glossary(text: &str) -> Script {
    let asked = trimmed(text);
    if asked.eq_ignore_ascii_case("help") {
        return Ok(GLOSSARY_HELP.into());
    }
    if asked.is_empty() {
        return Ok("{\"projectName\":\"Project Name\",\"includeSamples\":false}".into());
    }
    let Val::Map(options) = parse(text)? else { return Err("Run this script on the text \"help\" to see what it needs".into()) };
    let option = |name: &str| options.iter().find(|(key, _)| key == name).map(|(_, value)| value);
    let name = match option("projectName") {
        Some(Val::Str(name)) => name.clone(),
        None => "Project Name".into(),
        Some(other) => compact(other),
    };
    let samples = option("includeSamples") == Some(&Val::Bool(true));
    let mut index = String::from("\r\n");
    let mut sections = String::new();
    for letter in ('0'..='0').chain('A'..='Z') {
        index.push_str(&format!("[{letter}](#{}) ", letter.to_ascii_lowercase()));
        if matches!(letter, 'H' | 'Q' | 'Z') {
            index.push_str("\r\n");
        }
        let entries = if samples && letter == 'E' { GLOSSARY_SAMPLES } else { "" };
        sections.push_str(&format!("\n## {letter}\n{entries}\n[Back to Top](#glossary-of-terms) \n\n---\n"));
    }
    Ok(format!("# {name}\n## Glossary Of Terms{index}{sections}").into())
}
