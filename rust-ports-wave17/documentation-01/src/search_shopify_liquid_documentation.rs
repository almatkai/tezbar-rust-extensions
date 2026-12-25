//! Shopify Liquid Documentation: tags, filters and objects of the Liquid language with a preview.
//! Shopify publishes this reference as data; only the few basics below are written here.
use crate::kit::{self, Listing, Next, Panel, Shelf, Source};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Mutex};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const SITE: &str = "https://shopify.dev/docs/api/liquid";

const fn source(url: &'static str, file: &'static str) -> Source {
    Source { url, file, hours: 24, limit: 8 * 1024 * 1024 }
}

const TAGS: Source = source("https://raw.githubusercontent.com/Shopify/theme-liquid-docs/main/data/tags.json", "tags.json");
const FILTERS: Source = source("https://raw.githubusercontent.com/Shopify/theme-liquid-docs/main/data/filters.json", "filters.json");
const OBJECTS: Source = source("https://raw.githubusercontent.com/Shopify/theme-liquid-docs/main/data/objects.json", "objects.json");

/// Name, anchor and a short explanation.
const BASICS: [(&str, &str, &str); 5] = [
    ("handles", "handles", "A handle is the name of a product, collection, page or similar thing in its web address. Use it to reach that thing from Liquid.\n\n```liquid\n{{ pages['contact'].title }}\n```"),
    ("operators", "operators", "Compare with `==`, `!=`, `>`, `<`, `>=` and `<=`. Join conditions with `and` and `or`. `contains` looks for a text inside a text or an array of texts."),
    ("types", "types", "A value is a string, a number, a boolean, `nil`, an array or an empty object."),
    ("truthy and falsy", "truthy-and-falsy", "Only `false` and `nil` count as false in a condition. Everything else counts as true, also `0` and an empty text. Compare with `blank` to find empty values."),
    ("whitespace control", "whitespace-control", "A tag leaves an empty line in the page. A hyphen inside the delimiters removes the space on that side.\n\n```liquid\n{%- if true -%}\n```"),
];

static DOCS: Shelf<Vec<Doc>> = Mutex::new(BTreeMap::new());

#[derive(Debug, Default, Clone)]
struct Doc {
    title: String,
    category: &'static str,
    subcategory: String,
    address: String,
    markdown: String,
    deprecated: bool,
    /// Name and type, first those in use and then the deprecated ones.
    properties: [Vec<(String, String)>; 2],
}

impl Doc {
    fn section(&self) -> String {
        if self.subcategory.is_empty() { self.category.to_owned() } else { format!("{}: {}", self.category, self.subcategory) }
    }
}

/// `hosted_file` as `Hosted File`.
fn heading(name: &str) -> String {
    if name == "html" {
        return "HTML".into();
    }
    let word = |word: &str| {
        let mut letters = word.chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect::<String>()).unwrap_or_default()
    };
    ui::clean_line(name, 60).split(['_', ' ']).map(word).collect::<Vec<_>>().join(" ")
}

/// Text of the reference is Markdown with escaped signs and short links.
fn prose(text: &str) -> String {
    kit::decode_entities(&kit::clip(text.trim(), 6000)).replace("](/", "](https://shopify.dev/")
}

fn liquid(code: &str) -> String {
    let longest = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}liquid\n{}\n{fence}", kit::clip(code.trim_matches('\n'), 3000))
}

fn kind_of(entry: &Value) -> String {
    let first = &entry["return_type"][0];
    let (kind, inner) = (ui::clean_line(ui::text(first, "type"), 60), ui::clean_line(ui::text(first, "array_value"), 60));
    if kind == "array" && !inner.is_empty() { format!("array of {inner}") } else { kind }
}

fn doc(entry: &Value, category: &'static str, folder: &str) -> Option<Doc> {
    let title = Some(ui::clean_line(ui::text(entry, "name"), 120)).filter(|name| !name.is_empty())?;
    let deprecated = entry["deprecated"] == true;
    let mut parts = vec![format!("## {}", ui::escape_markdown(&title))];
    if deprecated {
        parts.push(format!("**Deprecated.** {}", prose(ui::text(entry, "deprecation_reason"))));
    }
    parts.extend(["summary", "description"].into_iter().map(|key| prose(ui::text(entry, key))).filter(|text| !text.is_empty()));
    let code = [&entry["syntax"], &entry["examples"][0]["raw_liquid"]];
    for code in code.into_iter().filter_map(Value::as_str).filter(|code| !code.trim().is_empty()) {
        parts.push(liquid(&kit::decode_entities(code)));
    }
    let mut properties: [Vec<(String, String)>; 2] = Default::default();
    for property in kit::list(&entry["properties"]).iter().take(300) {
        let name = ui::clean_line(ui::text(property, "name"), 120);
        if !name.is_empty() {
            properties[usize::from(property["deprecated"] == true)].push((name, kind_of(property)));
        }
    }
    Some(Doc {
        address: format!("{SITE}/{folder}/{}", kit::encoded(&title)),
        subcategory: heading(ui::text(entry, "category")),
        markdown: parts.join("\n\n"),
        title, category, deprecated, properties,
    })
}

fn docs(bytes: &[u8], category: &'static str, folder: &str) -> Result<Vec<Doc>, String> {
    let odd = "The Liquid reference of Shopify cannot be read";
    let all: Value = serde_json::from_slice(bytes).map_err(|_| odd)?;
    let mut found: Vec<Doc> = kit::list(&all).iter().filter_map(|entry| doc(entry, category, folder)).collect();
    found.sort_by_key(|doc| doc.subcategory.to_lowercase());
    if found.is_empty() { Err(odd.into()) } else { Ok(found) }
}

fn basics() -> Vec<Doc> {
    let doc = |(title, anchor, text): (&str, &str, &str)| Doc {
        title: title.to_owned(),
        category: "Basics",
        address: format!("{SITE}/basics#{anchor}"),
        markdown: format!("## {title}\n\n{text}"),
        ..Default::default()
    };
    BASICS.into_iter().map(doc).collect()
}

/// Everything that fits, in the order of the sections; exact names come first in theirs.
fn find(all: Vec<Doc>, search: &str) -> Vec<Doc> {
    let wanted = search.trim().to_lowercase();
    let mut found: Vec<Doc> = all.into_iter().filter(|doc| kit::matches(search, &format!("{} {} {}", doc.title, doc.category, doc.subcategory))).collect();
    let mut order: Vec<String> = vec![];
    for doc in &found {
        if !order.contains(&doc.section()) {
            order.push(doc.section());
        }
    }
    let place = |doc: &Doc| {
        let title = doc.title.to_lowercase();
        let fit = if title == wanted { 0 } else if title.starts_with(&wanted) { 1 } else { 2 };
        (order.iter().position(|name| *name == doc.section()), fit)
    };
    found.sort_by_cached_key(place);
    found
}

fn row(view: &mut View, index: usize, doc: &Doc) -> Value {
    let color = match doc.category {
        "Basics" => "blue",
        "Tags" => "orange",
        "Filters" => "red",
        _ => "magenta",
    };
    let mut lines = vec![kit::tag("Category", doc.category, color)];
    if !doc.subcategory.is_empty() {
        lines.push(kit::tag("Subcategory", &doc.subcategory, "primary"));
    }
    for ((name, color), properties) in [("Supported", "green"), ("Deprecated", "yellow")].into_iter().zip(&doc.properties) {
        if !properties.is_empty() {
            lines.extend([kit::separator(), kit::tag("Properties", name, color)]);
            lines.extend(properties.iter().map(|(name, kind)| kit::label(name, kind)));
        }
    }
    let actions = vec![view.act("Open in Browser", "open", doc.address.clone())];
    let mut row = kit::with_icon(ui::list_item(&format!("{index}"), &doc.title, "", None, actions), "raycast-document");
    if doc.deprecated {
        row["props"]["accessories"] = json!([{"tag": {"value": "Deprecated", "color": "yellow"}}]);
    }
    row["children"] = json!([kit::beside(&doc.markdown, lines)]);
    row
}

/// Basics, tags, filters and objects, and a remark when a part is not up to date.
async fn everything(ctx: &ExtensionContext, again: bool) -> Result<(Vec<Doc>, Option<String>), String> {
    let (tags, filters, objects) = tokio::try_join!(
        kit::load(ctx, &DOCS, TAGS, again, |bytes| docs(bytes, "Tags", "tags")),
        kit::load(ctx, &DOCS, FILTERS, again, |bytes| docs(bytes, "Filters", "filters")),
        kit::load(ctx, &DOCS, OBJECTS, again, |bytes| docs(bytes, "Objects", "objects")),
    )?;
    let note = tags.1.or(filters.1).or(objects.1);
    let loaded = [tags.0, filters.0, objects.0];
    Ok((basics().into_iter().chain(loaded.iter().flat_map(|part| part.iter().cloned())).collect(), note))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let again = match kit::begin(ctx, op, payload, state).await {
        Next::Done(result) => return result,
        Next::Draw(again) => again,
        Next::Act(..) => false,
    };
    let (found, trouble, note) = match everything(ctx, again).await {
        Ok((all, note)) => (find(all, kit::search(state)), None, note),
        Err(reason) => (vec![], Some(reason), None),
    };
    let (mut view, limit) = (View::default(), kit::limit(state));
    let rows = found.iter().take(limit).enumerate().map(|(index, doc)| (doc.section(), row(&mut view, index, doc))).collect();
    let ways = vec![view.act("Open Documentation", "open", SITE)];
    let listing = Listing {
        title: "Shopify Liquid",
        hint: "Search tags, filters and objects",
        rows: kit::sections(rows),
        empty: match &trouble {
            Some(reason) => ("The Reference Cannot Be Loaded", reason),
            None => ("Nothing Found", "No tag, filter or object has a name like this."),
        },
        ways,
        detail: !found.is_empty(),
        more: found.len() > limit,
        ..Default::default()
    };
    let reply = kit::finish(view, state, listing);
    Ok(note.into_iter().fold(reply, |reply, note| kit::with_notice(reply, &note, false)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, category: &str) -> Value {
        json!({"name": name, "category": category, "summary": "Makes an `&lt;a&gt;` tag, see [x](/docs/y).", "description": "", "syntax": "string | link", "examples": [], "deprecated": false})
    }

    #[test]
    fn entries_become_previews() {
        let mut one = entry("a_b", "hosted_file");
        one.as_object_mut().unwrap().extend(json!({"deprecated": true, "deprecation_reason": "Старое.", "examples": [{"raw_liquid": "{{ '```' }}"}],
            "properties": [{"name": "id", "return_type": [{"type": "number"}]}, {"name": "tags", "deprecated": true, "return_type": [{"type": "array", "array_value": "string"}]}, {}, 3]}).as_object().unwrap().clone());
        let found = docs(json!([one, {}, null]).to_string().as_bytes(), "Filters", "filters").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].section().as_str(), found[0].address.as_str()), ("Filters: Hosted File", "https://shopify.dev/docs/api/liquid/filters/a_b"));
        assert_eq!(found[0].markdown, "## a\\_b\n\n**Deprecated.** Старое.\n\nMakes an `<a>` tag, see [x](https://shopify.dev/docs/y).\n\n```liquid\nstring | link\n```\n\n````liquid\n{{ '```' }}\n````");
        assert_eq!(found[0].properties, [vec![("id".into(), "number".into())], vec![("tags".to_owned(), "array of string".to_owned())]]);
        for bad in ["", "[]", "{}", "[1]"] {
            assert!(docs(bad.as_bytes(), "Tags", "tags").is_err(), "{bad}");
        }
    }

    #[test]
    fn sections_keep_their_order() {
        let mut all = basics();
        all.extend(docs(json!([entry("if", "conditional"), entry("elsif", "conditional")]).to_string().as_bytes(), "Tags", "tags").unwrap());
        all.extend(docs(json!([entry("strip", "string"), entry("image_tag", "html"), entry("if_x", "html")]).to_string().as_bytes(), "Filters", "filters").unwrap());
        let names = |search: &str| find(all.clone(), search).iter().map(|doc| doc.title.clone()).collect::<Vec<_>>();
        assert_eq!(names("if"), ["if", "elsif", "if_x"]);
        assert_eq!(names("filters html"), ["image_tag", "if_x"]);
        assert_eq!(names("").len(), 10);
        assert_eq!(names("").first().map(String::as_str), Some("handles"));
        assert!(names("Привет").is_empty());
    }
}
