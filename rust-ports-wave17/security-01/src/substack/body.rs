//! The body of a Substack draft: a tree of blocks as Substack's editor stores it, made from
//! Markdown and turned back into Markdown.
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag};
use serde_json::{json, Value};

use crate::shared::list;

const PLAIN_ONLY: &str = "Code blocks, tables, HTML, strikethrough and task lists cannot be used in a draft yet";
const ALONE: &str = "Put every image in a paragraph of its own, outside of lists and links";

fn kind(node: &Value) -> &str {
    node["type"].as_str().unwrap_or_default()
}

// ---- Markdown to blocks ----

/// A block that is still being filled. An `implied` paragraph is one that Markdown does not
/// report: the text of an item in a list without empty lines.
struct Open {
    node: Value,
    inside: Vec<Value>,
    implied: bool,
}

struct Builder {
    open: Vec<Open>,
    /// Outermost first.
    marks: Vec<Value>,
    /// The words of an image are its description.
    image: Option<(String, String, String)>,
}

impl Builder {
    fn start(&mut self, node: Value, implied: bool) {
        self.open.push(Open { node, inside: vec![], implied });
    }

    fn put(&mut self, node: Value) {
        if let Some(open) = self.open.last_mut() {
            open.inside.push(node);
        }
    }

    fn end(&mut self) -> Result<(), String> {
        // The document itself stays.
        if self.open.len() < 2 {
            return Ok(());
        }
        let Some(Open { mut node, inside, .. }) = self.open.pop() else { return Ok(()) };
        if kind(&node) != "blockquote" && inside.iter().any(|n| kind(n) == "captionedImage") {
            let around = self.open.last().map(|open| kind(&open.node)).unwrap_or_default();
            let mut images = inside;
            images.retain(|n| n["text"].as_str().is_none_or(|text| !text.trim().is_empty()));
            if kind(&node) != "paragraph" || !matches!(around, "doc" | "blockquote") || images.iter().any(|n| kind(n) != "captionedImage") {
                return Err(ALONE.into());
            }
            images.into_iter().for_each(|image| self.put(image));
            return Ok(());
        }
        if !inside.is_empty() {
            node["content"] = json!(inside);
        }
        self.put(node);
        Ok(())
    }

    /// A new block or the end of its item closes a paragraph that Markdown did not report.
    fn close_implied(&mut self) -> Result<(), String> {
        if self.open.last().is_some_and(|open| open.implied) { self.end() } else { Ok(()) }
    }

    fn words(&mut self, words: &str, code: bool) {
        if let Some((_, _, about)) = &mut self.image {
            about.push_str(words);
            return;
        }
        if self.open.last().is_some_and(|open| !matches!(kind(&open.node), "paragraph" | "heading")) {
            self.start(paragraph(), true);
        }
        let mut marks: Vec<Value> = self.marks.iter().rev().cloned().collect();
        if code {
            marks.insert(0, json!({"type": "code"}));
        }
        let Some(open) = self.open.last_mut() else { return };
        // The parser splits text at escaped characters.
        if let Some(last) = open.inside.last_mut().filter(|last| kind(last) == "text" && list(&last["marks"]) == marks) {
            last["text"] = json!(format!("{}{words}", last["text"].as_str().unwrap_or_default()));
            return;
        }
        let mut node = json!({"type": "text", "text": words});
        if !marks.is_empty() {
            node["marks"] = json!(marks);
        }
        open.inside.push(node);
    }

    fn event(&mut self, event: Event) -> Result<(), String> {
        match event {
            Event::Start(tag) => {
                if !matches!(tag, Tag::Emphasis | Tag::Strong | Tag::Link { .. } | Tag::Image { .. }) {
                    self.close_implied()?;
                }
                match tag {
                    Tag::Paragraph => self.start(paragraph(), false),
                    Tag::Heading { level, .. } => self.start(json!({"type": "heading", "attrs": {"level": number(level), "textAlign": null}}), false),
                    Tag::BlockQuote(_) => self.start(json!({"type": "blockquote"}), false),
                    Tag::List(None) => self.start(json!({"type": "bullet_list"}), false),
                    Tag::List(Some(first)) => self.start(json!({"type": "ordered_list", "attrs": {"start": first}}), false),
                    Tag::Item => self.start(json!({"type": "list_item"}), false),
                    Tag::Emphasis => self.marks.push(json!({"type": "em"})),
                    Tag::Strong => self.marks.push(json!({"type": "strong"})),
                    Tag::Link { dest_url, .. } => {
                        let known = ["https://", "http://", "mailto:"].iter().any(|start| dest_url.to_lowercase().starts_with(start));
                        if !known {
                            return Err("Links must start with https://, http:// or mailto:".into());
                        }
                        self.marks.push(json!({"type": "link", "attrs": {"href": dest_url.as_ref()}}));
                    }
                    Tag::Image { dest_url, title, .. } => {
                        if !dest_url.to_lowercase().starts_with("https://") {
                            return Err("Images need a public https:// address. Files from this computer cannot be uploaded.".into());
                        }
                        if !self.marks.is_empty() || self.image.is_some() {
                            return Err(ALONE.into());
                        }
                        self.image = Some((dest_url.to_string(), title.to_string(), String::new()));
                    }
                    _ => return Err(PLAIN_ONLY.into()),
                }
            }
            Event::End(tag) => match tag {
                pulldown_cmark::TagEnd::Emphasis | pulldown_cmark::TagEnd::Strong | pulldown_cmark::TagEnd::Link => {
                    self.marks.pop();
                }
                pulldown_cmark::TagEnd::Image => {
                    if let Some((source, title, about)) = self.image.take() {
                        if self.open.last().is_some_and(|open| kind(&open.node) != "paragraph") {
                            return Err(ALONE.into());
                        }
                        self.put(image(&source, &title, &about));
                    }
                }
                _ => {
                    self.close_implied()?;
                    self.end()?;
                }
            },
            Event::Text(text) => self.words(&text, false),
            Event::Code(text) => self.words(&text, true),
            Event::SoftBreak => self.words(" ", false),
            Event::HardBreak => self.put(json!({"type": "hardBreak"})),
            Event::Rule => {
                self.close_implied()?;
                self.put(json!({"type": "horizontal_rule"}));
            }
            _ => return Err(PLAIN_ONLY.into()),
        }
        Ok(())
    }
}

fn paragraph() -> Value {
    json!({"type": "paragraph", "attrs": {"textAlign": null}})
}

fn number(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// Every key that Substack's editor expects on a picture.
fn image(source: &str, title: &str, about: &str) -> Value {
    let or_null = |text: &str| if text.is_empty() { Value::Null } else { json!(text) };
    json!({"type": "captionedImage", "attrs": {
        "src": source, "title": or_null(title), "alt": or_null(about), "caption": null, "fullscreen": false, "imageSize": "normal",
        "height": null, "width": null, "resizeWidth": null, "bytes": null, "href": null, "belowTheFold": false, "topImage": false,
        "internalRedirect": null, "isEditorRecent": false,
    }})
}

pub fn from_markdown(markdown: &str) -> Result<Value, String> {
    let mut builder = Builder { open: vec![], marks: vec![], image: None };
    builder.start(json!({"type": "doc"}), false);
    // These are switched on so that they are refused and not taken for text.
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(markdown, options) {
        builder.event(event)?;
    }
    builder.close_implied()?;
    let inside = builder.open.pop().map(|open| open.inside).unwrap_or_default();
    Ok(json!({"type": "doc", "content": inside}))
}

// ---- Blocks to Markdown ----

/// The Markdown of a document; `None` when Markdown cannot say everything that is in it, so that
/// nobody loses parts of a draft by editing it.
pub fn to_markdown(document: &Value) -> Option<String> {
    let text = blocks(list(&document["content"]))?;
    (kind(document) == "doc" && same(&from_markdown(&text).ok()?, document)).then_some(text)
}

/// Whether two documents say the same. The order of marks and keys without a value do not count.
pub fn same(one: &Value, other: &Value) -> bool {
    tidy(one) == tidy(other)
}

fn tidy(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let kept = map.iter().map(|(key, value)| {
                let mut value = tidy(value);
                if let (true, Some(marks)) = (key == "marks", value.as_array_mut()) {
                    marks.sort_by_key(Value::to_string);
                }
                (key.clone(), value)
            });
            let empty = |value: &Value| value.is_null() || value.as_object().is_some_and(|m| m.is_empty()) || value.as_array().is_some_and(Vec::is_empty);
            Value::Object(kept.filter(|(_, value)| !empty(value)).collect())
        }
        Value::Array(all) => all.iter().map(tidy).collect(),
        other => other.clone(),
    }
}

fn blocks(all: &[Value]) -> Option<String> {
    Some(all.iter().map(block).collect::<Option<Vec<_>>>()?.join("\n\n"))
}

fn block(node: &Value) -> Option<String> {
    let inside = list(&node["content"]);
    Some(match kind(node) {
        "paragraph" => lines(inside)?,
        "heading" => {
            let level = usize::try_from(node["attrs"]["level"].as_u64()?).ok().filter(|level| (1..=6).contains(level))?;
            format!("{} {}", "#".repeat(level), inline(inside)?)
        }
        "horizontal_rule" => "---".into(),
        "blockquote" => blocks(inside)?.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n"),
        "bullet_list" => items(inside, |_| Some("- ".into()))?,
        "ordered_list" => {
            let first = match &node["attrs"]["start"] {
                Value::Null => 1,
                first => first.as_u64()?,
            };
            items(inside, |place| Some(format!("{}. ", first.checked_add(u64::try_from(place).ok()?)?)))?
        }
        "captionedImage" => {
            let attribute = |name| node["attrs"][name].as_str().unwrap_or_default();
            let title = attribute("title");
            let title = if title.is_empty() { String::new() } else { format!(" \"{}\"", title.replace('\\', "\\\\").replace('"', "\\\"")) };
            format!("![{}]({}{title})", escaped(attribute("alt")), target(attribute("src")))
        }
        _ => return None,
    })
}

fn items(all: &[Value], sign: impl Fn(usize) -> Option<String>) -> Option<String> {
    let mut out = vec![];
    for (place, item) in all.iter().enumerate() {
        let sign = sign(place)?;
        let inside = blocks(list(&item["content"])).filter(|_| kind(item) == "list_item")?;
        let indent = " ".repeat(sign.len());
        let lines = inside.lines().enumerate().map(|(n, line)| if n == 0 || line.is_empty() { line.to_owned() } else { format!("{indent}{line}") });
        out.push(format!("{sign}{}", lines.collect::<Vec<_>>().join("\n")));
    }
    Some(out.join("\n"))
}

/// A paragraph, whose lines must not look like the start of another block.
fn lines(all: &[Value]) -> Option<String> {
    let guarded = inline(all)?.split('\n').map(|line| {
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        match line.as_bytes().get(digits) {
            Some(b'.' | b')') if digits > 0 => format!("{}\\{}", &line[..digits], &line[digits..]),
            Some(b'#' | b'+' | b'-' | b'=' | b':' | b'|') if digits == 0 => format!("\\{line}"),
            _ => line.to_owned(),
        }
    }).collect::<Vec<_>>();
    Some(guarded.join("\n"))
}

fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&' | '~') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// An address as it stands in a link. Only unusual ones need the pointed brackets.
fn target(address: &str) -> String {
    let odd = address.is_empty() || address.contains(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>' | '\\' | '&'));
    if odd { format!("<{address}>") } else { address.to_owned() }
}

/// Text with its marks. Neighbours that share a mark are wrapped together, the longest run first.
fn inline(all: &[Value]) -> Option<String> {
    let mut out = String::new();
    let mut rest = all;
    while let Some(node) = rest.first() {
        let marks = list(&node["marks"]);
        let run = |mark: &Value| rest.iter().take_while(|n| list(&n["marks"]).contains(mark)).count();
        let widest = marks.iter().filter(|mark| kind(mark) != "code").max_by_key(|mark| run(mark));
        let Some(mark) = widest else {
            match kind(node) {
                "hardBreak" => out.push_str("\\\n"),
                "text" if marks.is_empty() => out.push_str(&escaped(node["text"].as_str()?)),
                "text" => out.push_str(&format!("`{}`", node["text"].as_str()?)),
                _ => return None,
            }
            rest = &rest[1..];
            continue;
        };
        let length = run(mark);
        let mut inside = rest[..length].to_vec();
        for node in &mut inside {
            if let Some(marks) = node["marks"].as_array_mut() {
                marks.retain(|other| other != mark);
            }
        }
        let inside = inline(&inside)?;
        out.push_str(&match kind(mark) {
            "strong" => format!("**{inside}**"),
            "em" => format!("*{inside}*"),
            "link" => format!("[{inside}]({})", target(mark["attrs"]["href"].as_str()?)),
            _ => return None,
        });
        rest = &rest[length..];
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there_and_back(markdown: &str) -> String {
        let document = from_markdown(markdown).unwrap();
        let again = to_markdown(&document).unwrap_or_else(|| panic!("{markdown:?} is lost: {document}"));
        assert!(same(&from_markdown(&again).unwrap(), &document));
        again
    }

    #[test]
    fn markdown_becomes_the_blocks_of_the_editor() {
        let made = from_markdown("# Привет\n\nA **b *c*** `d`\nnext  \nline\n\n- one\n- two\n\n3. x\n\n---\n\n![Cat](https://a.b/c.png \"T\")").unwrap();
        let blocks = list(&made["content"]);
        assert_eq!(blocks.iter().map(kind).collect::<Vec<_>>(), ["heading", "paragraph", "bullet_list", "ordered_list", "horizontal_rule", "captionedImage"]);
        assert_eq!(blocks[0], json!({"type": "heading", "attrs": {"level": 1, "textAlign": null}, "content": [{"type": "text", "text": "Привет"}]}));
        assert_eq!(blocks[1]["content"], json!([
            {"type": "text", "text": "A "}, {"type": "text", "text": "b ", "marks": [{"type": "strong"}]},
            {"type": "text", "text": "c", "marks": [{"type": "em"}, {"type": "strong"}]}, {"type": "text", "text": " "},
            {"type": "text", "text": "d", "marks": [{"type": "code"}]}, {"type": "text", "text": " next"}, {"type": "hardBreak"}, {"type": "text", "text": "line"},
        ]));
        assert_eq!(blocks[2]["content"][1], json!({"type": "list_item", "content": [{"type": "paragraph", "attrs": {"textAlign": null}, "content": [{"type": "text", "text": "two"}]}]}));
        assert_eq!((&blocks[3]["attrs"], &blocks[5]["attrs"]["src"], &blocks[5]["attrs"]["alt"], &blocks[5]["attrs"]["title"]), (&json!({"start": 3}), &json!("https://a.b/c.png"), &json!("Cat"), &json!("T")));
        assert_eq!(from_markdown(" \n").unwrap(), json!({"type": "doc", "content": []}));
    }

    #[test]
    fn what_the_editor_does_not_know_is_refused() {
        for bad in ["```\nx\n```", "    code", "|a|\n|-|\n|b|", "<b>x</b>", "<div>\nx\n</div>", "~~x~~", "- [ ] x", "text ![a](https://a.b/c.png)", "![a](cat.png)", "- ![a](https://a.b/c.png)", "[![a](https://a.b/c.png)](https://a.b)", "# ![a](https://a.b/c.png)", "[x](javascript:alert(1))", "[x](#part)"] {
            assert!(from_markdown(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn documents_survive_editing() {
        for same in ["a **b *c*** d", "[x](https://a.b/c?d=e)", "[x](<https://a.b/x_(y)>)", "![Cat](https://a.b/c.png \"T\")"] {
            assert_eq!(there_and_back(same), same);
        }
        for markdown in [
            "", "# H\n\nText with [a **bold** link](https://a.b/x_(y)) and `code`.", "1\\. not a list\n\n\\- nor this\n\n\\# nor this",
            "- a\n  - b\n    1. c\n\n  more\n- d", "> quote\n>\n> - in it\n>\n> ![x](https://a.b/c.png)", "5 * 3 \\* 2 & <3 \\[x\\] snake_case \\~\\~no\\~\\~ &amp;",
            "one\\\n\\- two\\\n2\\) three", "🙂 *курсив* и **жирный**", "***both***", "![Alt \\\"q\\\"](https://a.b/c.png)", "a|b\n\n\\=\\=",
        ] {
            there_and_back(markdown);
        }
    }

    #[test]
    fn a_document_that_markdown_cannot_say_is_not_offered_for_editing() {
        for content in [
            json!([{"type": "paywall"}]), json!([{"type": "paragraph"}]), json!([{"type": "paragraph", "attrs": {"textAlign": "center"}, "content": [{"type": "text", "text": "x"}]}]),
            json!([{"type": "heading", "attrs": {"level": 9}}]), json!([{"type": "ordered_list", "attrs": {"start": "x"}}]), json!([7, null, "x"]),
            json!([{"type": "paragraph", "content": [{"type": "text", "text": " space "}]}]), json!([{"type": "paragraph", "content": [{"type": "text", "text": "x", "marks": [{"type": "underline"}]}]}]),
            json!([{"type": "ordered_list", "attrs": {"start": u64::MAX}, "content": [{"type": "list_item"}, {"type": "list_item"}]}]),
        ] {
            assert_eq!(to_markdown(&json!({"type": "doc", "content": content})), None, "{content}");
        }
        assert_eq!(to_markdown(&json!(null)), None);
        assert_eq!(to_markdown(&json!({"type": "doc"})).as_deref(), Some(""));
        // Keys without a value and the order of marks do not matter.
        let marked = json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "x", "marks": [{"type": "strong"}, {"type": "em"}]}]}]});
        assert!(to_markdown(&marked).is_some());
    }
}
