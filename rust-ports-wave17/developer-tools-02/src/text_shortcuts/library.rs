//! The shortcuts: those that come with the extension and those the person made.
use super::steps::{Step, CASE, CODER, DELETE, REPLACE, TEMPLATE, TRANSFORM};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};

const STORE: &str = "shortcuts";
pub const TAGS: &[&str] = &["Annotation", "Case", "Coder", "Deletion", "Format", "Markdown", "Replacement", "Time", "Other"];

/// The preference that shows a tag's built-in shortcuts.
pub fn preference(tag: &str) -> &'static str {
    match tag {
        "Annotation" => "annotation",
        "Case" => "caser",
        "Coder" => "coder",
        "Deletion" => "deletion",
        "Format" => "format",
        "Markdown" => "markdown",
        "Replacement" => "replacement",
        "Time" => "time",
        _ => "other",
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Shortcut {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub color: String,
    pub tags: Vec<String>,
    pub steps: Vec<Step>,
    #[serde(skip)]
    pub builtin: bool,
}

const INK: &str = "raycast-secondary-text";

type Row = (&'static str, &'static str, &'static [&'static str], &'static [(&'static str, &'static [&'static str])]);

/// Name, icon, tags and steps.
const BUILTIN: &[Row] = &[
    ("File Head Annotation", "BlankDocument", &["Annotation"], &[(TEMPLATE, &["/**\n *\n * @author\n * @email\n * @date $YEAR$-$MONTH$-$DAY$ $HOUR$:$MINUTE$:$SECOND$\n *\n **/"])]),
    ("Text Statistics", "LineChart", &["Annotation"], &[(TEMPLATE, &["$STATISTICS$"])]),
    ("UPPER CASE", "Uppercase", &["Case"], &[(CASE, &["UPPER CASE"])]),
    ("lower case", "Lowercase", &["Case"], &[(CASE, &["lower case"])]),
    ("camelCase", "Text", &["Case"], &[(CASE, &["camelCase"])]),
    ("PascalCase", "Text", &["Case"], &[(CASE, &["PascalCase"])]),
    ("snake_case", "Text", &["Case"], &[(CASE, &["snake_case"])]),
    ("kebab-case", "Text", &["Case"], &[(CASE, &["kebab-case"])]),
    ("Title case", "Text", &["Case"], &[(CASE, &["Title case"])]),
    ("camelCase to snake_case", "Text", &["Case"], &[(CASE, &["camelCase to snake_case"])]),
    ("camelCase to kebab-case", "Text", &["Case"], &[(CASE, &["camelCase to kebab-case"])]),
    ("snake_case to camelCase", "Text", &["Case"], &[(REPLACE, &["_", " "]), (CASE, &["camelCase"])]),
    ("kebab-case to camelCase", "Text", &["Case"], &[(REPLACE, &["-", " "]), (CASE, &["camelCase"])]),
    ("Base64 Encode", "Terminal", &["Coder"], &[(CODER, &["Encoder Base64"])]),
    ("Base64 Decode", "Terminal", &["Coder"], &[(CODER, &["Decoder Base64"])]),
    ("URL Encode", "Link", &["Coder"], &[(CODER, &["Encoder URL"])]),
    ("URL Decode", "Link", &["Coder"], &[(CODER, &["Decoder URL"])]),
    ("URL Encode Component", "Link", &["Coder"], &[(CODER, &["Encoder URL Component"])]),
    ("URL Decode Component", "Link", &["Coder"], &[(CODER, &["Decoder URL Component"])]),
    ("MD5", "Hashtag", &["Coder"], &[(CODER, &["Encoder MD5"])]),
    ("Delete Number", "Trash", &["Deletion"], &[(DELETE, &["/\\d/g"])]),
    ("Delete Space", "Trash", &["Deletion"], &[(DELETE, &["/\\s/g"])]),
    ("Format JSON", "AppWindowGrid3x3", &["Format"], &[(TRANSFORM, &["Format JSON"])]),
    ("Heading 1", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["# $TEXT$"])]),
    ("Heading 2", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["## $TEXT$"])]),
    ("Heading 3", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["### $TEXT$"])]),
    ("Horizontal Line", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["------"])]),
    ("Strong", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["**$TEXT$**"])]),
    ("Emphasis", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["*$TEXT$*"])]),
    ("Strong&Emphasis", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["***$TEXT$***"])]),
    ("Highlight", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["==$TEXT$=="])]),
    ("Strike", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["~~$TEXT$~~"])]),
    ("Underline", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["<u>$TEXT$</u>"])]),
    ("List Ordered", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["1. $LINE$"])]),
    ("List Unordered", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["- $LINE$"])]),
    ("Task List", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["- [ ] $LINE$"])]),
    ("Image", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["![$TEXT$]()"])]),
    ("Code", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["`$TEXT$`"])]),
    ("Code Fences", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["```\n$TEXT$\n```"])]),
    ("Hyperlink", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["[$TEXT$]()"])]),
    ("Table", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["|     |     |     |\n| --- | --- | --- |\n|     |     |     |\n|     |     |     |\n"])]),
    ("Comment", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["<!--$TEXT$-->"])]),
    ("Inline Math", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["$$TEXT$$"])]),
    ("Superscript", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["^$TEXT$^"])]),
    ("Subscript", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["~$TEXT$~"])]),
    ("Math Block", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["$$\n$TEXT$\n$$"])]),
    ("Quote", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["> $LINE$"])]),
    ("Footnotes", "QuoteBlock", &["Markdown"], &[(TEMPLATE, &["[^1]: $TEXT$"])]),
    ("TimeStamp", "Clock", &["Time"], &[(TEMPLATE, &["$TIMESTAMP$"])]),
    ("TimeNow", "Clock", &["Time"], &[(TEMPLATE, &["$YEAR$-$MONTH$-$DAY$ $HOUR$:$MINUTE$:$SECOND$"])]),
    ("Stamp->Time", "Clock", &["Format", "Time"], &[(TRANSFORM, &["Stamp to time"])]),
];

pub fn builtin() -> Vec<Shortcut> {
    let owned = |list: &[&str]| list.iter().map(|text| (*text).to_owned()).collect();
    let rows = BUILTIN.iter().enumerate().map(|(at, (name, icon, tags, steps))| Shortcut {
        id: format!("builtin-{at}"),
        name: (*name).to_owned(),
        icon: (*icon).to_owned(),
        color: INK.into(),
        tags: owned(tags),
        steps: steps.iter().map(|(kind, content)| Step::new(kind, content)).collect(),
        builtin: true,
    });
    rows.collect()
}

pub struct Library {
    pub own: Vec<Shortcut>,
    store: Value,
}

impl Library {
    pub async fn open(ctx: &ExtensionContext) -> Result<Self, String> {
        let store = sdk::read_store(ctx, STORE).await?;
        let own = store["own"].as_array().into_iter().flatten().filter_map(|row| serde_json::from_value(row.clone()).ok()).collect();
        Ok(Self { own, store })
    }

    pub fn uses(&self, id: &str) -> u64 {
        self.store["uses"][id].as_u64().unwrap_or_default()
    }

    pub fn tag(&self) -> &str {
        self.store["tag"].as_str().unwrap_or_default()
    }

    /// Own shortcuts and the wanted built-in ones, the most used first.
    pub fn sorted(&self, preferences: &Value) -> (Vec<Shortcut>, Vec<Shortcut>) {
        let shown = |shortcut: &Shortcut| {
            let first = shortcut.tags.first().map(String::as_str).unwrap_or_default();
            // "Stamp->Time" belongs to the time shortcuts.
            let group = if shortcut.name == "Stamp->Time" { "Time" } else { first };
            preferences[preference(group)] != false
        };
        let mut own = self.own.clone();
        let mut ready: Vec<Shortcut> = builtin().into_iter().filter(shown).collect();
        own.sort_by_key(|shortcut| std::cmp::Reverse(self.uses(&shortcut.id)));
        ready.sort_by_key(|shortcut| std::cmp::Reverse(self.uses(&shortcut.id)));
        (own, ready)
    }

    pub fn find(&self, id: &str) -> Option<Shortcut> {
        self.own.iter().find(|shortcut| shortcut.id == id).cloned().or_else(|| builtin().into_iter().find(|shortcut| shortcut.id == id))
    }
}

/// Changes the list of own shortcuts.
async fn change(ctx: &ExtensionContext, work: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), String> {
    let update = |store: &mut Value| {
        let mut rows = match store["own"].take() {
            Value::Array(rows) => rows,
            _ => vec![],
        };
        work(&mut rows);
        store["own"] = Value::Array(rows);
        Ok(())
    };
    sdk::update_store(ctx, STORE, update).await.map(|_| ())
}

/// Adds a shortcut at the top, or replaces the one with the same id.
pub async fn save(ctx: &ExtensionContext, mut shortcut: Shortcut) -> Result<(), String> {
    if shortcut.id.is_empty() {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).map_err(|_| "The shortcut could not be saved")?;
        shortcut.id = format!("user-{:016x}", u64::from_le_bytes(random));
    }
    let row = serde_json::to_value(&shortcut).map_err(|_| "The shortcut could not be saved")?;
    change(ctx, move |rows| match rows.iter_mut().find(|known| known["id"] == row["id"]) {
        Some(known) => *known = row,
        None => rows.insert(0, row),
    })
    .await
}

pub async fn remove(ctx: &ExtensionContext, id: Option<String>) -> Result<(), String> {
    change(ctx, move |rows| rows.retain(|row| id.as_ref().is_some_and(|id| row["id"] != *id))).await
}

pub async fn used(ctx: &ExtensionContext, id: &str) -> Result<(), String> {
    let id = id.to_owned();
    let count = move |store: &mut Value| {
        let known = store["uses"][&id].as_u64().unwrap_or_default();
        if !store["uses"].is_object() {
            store["uses"] = json!({});
        }
        store["uses"][&id] = json!(known.saturating_add(1));
        Ok(())
    };
    sdk::update_store(ctx, STORE, count).await.map(|_| ())
}

pub async fn set(ctx: &ExtensionContext, name: &'static str, value: Value) -> Result<(), String> {
    let write = move |store: &mut Value| {
        store[name] = value;
        Ok(())
    };
    sdk::update_store(ctx, STORE, write).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_shortcuts::steps;

    #[test]
    fn every_built_in_shortcut_works() {
        let all = builtin();
        assert_eq!(all.len(), 51);
        let run = |name: &str, input: &str| {
            let shortcut = all.iter().find(|shortcut| shortcut.name == name).unwrap();
            steps::run(input, &shortcut.steps, chrono::Local::now()).unwrap()
        };
        for shortcut in &all {
            assert!(shortcut.tags.iter().all(|tag| TAGS.contains(&tag.as_str())), "{}", shortcut.name);
            for step in &shortcut.steps {
                assert_eq!(step.problem(), None, "{}", shortcut.name);
            }
            let input = match shortcut.name.as_str() {
                "Format JSON" => "{}",
                "Stamp->Time" => "0",
                "Base64 Decode" => "YQ==",
                _ => "привет мир",
            };
            assert!(!run(&shortcut.name, input).is_empty(), "{}", shortcut.name);
        }
        for (name, input, output) in [
            ("snake_case to camelCase", "order_item_id", "orderItemId"),
            ("kebab-case to camelCase", "order-item-id", "orderItemId"),
            ("URL Encode Component", "a/b", "a%2Fb"),
            ("URL Decode Component", "a%2Fb", "a/b"),
            ("Inline Math", "x^2", "$x^2$"),
            ("Delete Space", "a b\nc", "abc"),
            ("Task List", "a\nb", "- [ ] a\n- [ ] b"),
        ] {
            assert_eq!(run(name, input), output, "{name}");
        }
    }
}
