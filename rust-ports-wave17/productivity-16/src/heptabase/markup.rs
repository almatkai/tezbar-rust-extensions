//! Reads the tagged text in which Heptabase describes cards, journals and whiteboards. It looks
//! like XML but holds free Markdown, so an XML reader would refuse it.
use regex::Regex;
use std::{collections::{BTreeMap, HashSet}, sync::OnceLock};

/// A card, journal, section or another object.
#[derive(Debug, Default, PartialEq)]
pub struct Thing {
    pub kind: String,
    pub id: String,
    pub title: String,
    pub content: String,
    values: BTreeMap<String, String>,
}

struct Tag<'a> {
    name: &'a str,
    values: BTreeMap<String, String>,
    /// Behind its `>`.
    end: usize,
    /// It ends with `/>`.
    closed: bool,
}

fn decoded(raw: &str) -> String {
    raw.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&#39;", "'").replace("&amp;", "&")
}

/// The opening tag that begins at `at`, where a `<` stands.
fn tag(text: &str, at: usize) -> Option<Tag<'_>> {
    let rest = text.get(at..)?.strip_prefix('<')?;
    let length = rest.find(|c: char| !c.is_ascii_alphanumeric()).filter(|length| *length > 0)?;
    let (name, mut rest) = (&rest[..length], &rest[length..]);
    let mut values = BTreeMap::new();
    loop {
        rest = rest.trim_start();
        let end = |rest: &str| text.len() - rest.len();
        if let Some(behind) = rest.strip_prefix('>') {
            return Some(Tag { name, values, end: end(behind), closed: false });
        }
        if let Some(behind) = rest.strip_prefix("/>") {
            return Some(Tag { name, values, end: end(behind), closed: true });
        }
        let length = rest.find(['=', '>', '<', ' ', '\n', '\t', '\r'])?;
        let (key, behind) = rest.split_at(length);
        rest = behind;
        if key.is_empty() {
            return None;
        }
        let Some(value) = behind.strip_prefix('=') else { continue };
        let (value, behind) = match value.strip_prefix('"') {
            Some(value) => value.split_once('"')?,
            None => value.split_at(value.find(|c: char| c.is_whitespace() || c == '>')?),
        };
        values.insert(key.to_owned(), decoded(value));
        rest = behind;
    }
}

/// Every tag with a name out of `names`, and the text up to its end.
fn blocks<'a>(text: &'a str, names: &[&str]) -> Vec<(Tag<'a>, &'a str)> {
    let (mut found, mut at) = (vec![], 0);
    // Tags that are never closed, so that nobody looks for their end again and again.
    let mut endless = HashSet::new();
    while let Some(start) = text.get(at..).and_then(|rest| rest.find('<')).map(|step| at + step) {
        at = start + 1;
        let Some(tag) = tag(text, start).filter(|tag| names.contains(&tag.name)) else { continue };
        at = tag.end;
        let mut inner = "";
        if !tag.closed && !endless.contains(tag.name) {
            let close = format!("</{}>", tag.name);
            match text[tag.end..].find(&close) {
                Some(length) => {
                    inner = &text[tag.end..tag.end + length];
                    at = tag.end + length + close.len();
                }
                None => drop(endless.insert(tag.name)),
            }
        }
        found.push((tag, inner));
    }
    found
}

fn fixed(pattern: &'static str, cell: &'static OnceLock<Option<Regex>>) -> Option<&'static Regex> {
    cell.get_or_init(|| Regex::new(pattern).ok()).as_ref()
}

fn image() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    fixed(r#"<image\s+fileId="[^"]+"\s*/>"#, &CELL)
}

fn untagged(raw: &str) -> String {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    fixed(r"<[^>]+>", &CELL).map_or_else(|| raw.to_owned(), |tags| tags.replace_all(raw, "").trim().to_owned())
}

/// The first line of a text if it is a heading.
pub fn heading(text: &str) -> Option<String> {
    let first = text.trim_start().lines().next()?.strip_prefix('#')?;
    let title = first.starts_with(char::is_whitespace).then(|| first.trim())?;
    (!title.is_empty()).then(|| title.to_owned())
}

fn chunks(text: &str) -> Vec<&str> {
    blocks(text, &["chunk"]).into_iter().map(|(_, inner)| inner.trim()).filter(|inner| !inner.is_empty()).collect()
}

fn highlight(values: &BTreeMap<String, String>, chunks: &[&str]) -> String {
    let sign = match values.get("color").map(String::as_str) {
        Some("yellow") => "🟡",
        Some("purple") => "🟣",
        Some("green") => "🟢",
        Some("blue") => "🔵",
        Some("red") => "🔴",
        _ => "📌",
    };
    let mut parts = vec![format!("{sign} **Highlight**")];
    for chunk in chunks {
        let picture = image().is_some_and(|image| image.is_match(chunk));
        parts.push(if picture { "📷 *[Image highlight]*".into() } else { format!("> {}", chunk.replace('\n', "\n> ")) });
    }
    if let Some(source) = values.get("sourceTitle").filter(|source| !source.is_empty()) {
        parts.push(format!("---\n\n📄 **Source:** {source}"));
    }
    parts.join("\n\n")
}

fn thing(tag: Tag, inner: &str, whole: bool) -> Option<Thing> {
    let (kind, mut values) = (tag.name.to_owned(), tag.values);
    let id = values.remove("id").filter(|id| !id.is_empty())?;
    let chunks = chunks(inner);
    let text = chunks.iter().map(|chunk| image().map_or_else(|| (*chunk).into(), |image| image.replace_all(chunk, "📷 *[Image attached]*"))).collect::<Vec<_>>().join("\n\n");
    let mut content = if text.is_empty() { untagged(inner) } else { text };
    let named = ["title", "name"].iter().find_map(|name| values.get(*name)).filter(|title| !title.trim().is_empty()).cloned();
    if whole && kind == "highlightElement" {
        content = highlight(&values, &chunks);
    } else if whole {
        if let Some(address) = values.get("imageUrl").filter(|address| address.starts_with("https://")) {
            content = format!("![Image](<{}>)\n\n{content}", address.replace(['<', '>', '\n'], ""));
        }
        if content.trim().is_empty() && named.is_none() {
            content = "This object appears to be empty.".into();
        }
    }
    let title = named.or_else(|| heading(&content)).unwrap_or_default();
    Some(Thing { kind, id, title, content, values })
}

/// Every object of these kinds, with its plain text.
pub fn list(text: &str, kinds: &[&str]) -> Vec<Thing> {
    blocks(text, kinds).into_iter().filter_map(|(tag, inner)| thing(tag, inner, false)).collect()
}

/// The one object that a text is about, made ready to be shown.
pub fn one(text: &str) -> Option<Thing> {
    const KINDS: [&str; 8] = ["card", "journal", "highlightElement", "videoCard", "audioCard", "imageCard", "textElement", "section"];
    blocks(text, &KINDS).into_iter().find_map(|(tag, inner)| {
        // A card without its end was cut off by the service; what is there is shown.
        let inner = if inner.is_empty() && !tag.closed { text.get(tag.end..).unwrap_or_default() } else { inner };
        thing(tag, inner, true)
    })
}

/// Whiteboards of a search, as id, name and description.
pub fn whiteboards(text: &str) -> Vec<(String, String, String)> {
    list(text, &["whiteboard"]).into_iter().map(|board| (board.id, board.title, board.values.get("description").cloned().unwrap_or(board.content))).collect()
}

/// The pages of a PDF.
#[derive(Debug, PartialEq)]
pub struct Pdf {
    pub title: String,
    pub total: Option<u64>,
    /// `None` while Heptabase has not read the PDF yet.
    pub text: Option<String>,
}

/// Formulas arrive as LaTeX. What a reader does not need is taken out of them.
fn without_formulas(raw: &str) -> String {
    static STEPS: OnceLock<Vec<(Regex, &str)>> = OnceLock::new();
    let steps = STEPS.get_or_init(|| {
        [
            (r"\$([^$]+)\$", "${1}"),
            (r"\\textcircled\s*\{[^}]*\}", ""),
            (r"\\scriptstyle|\\boxtimes", ""),
            (r"\\[a-zA-Z]+\s*\{([^}]*)\}", "${1}"),
            (r"([\^_])\s*\{([^}]*)\}", "${1}${2}"),
            (r"\\\\|\\,|\\;", " "),
            (r"\s+", " "),
            (r"\s+([.,)])", "${1}"),
            (r"\(\s+", "("),
        ]
        .into_iter()
        .filter_map(|(pattern, new)| Some((Regex::new(pattern).ok()?, new)))
        .collect()
    });
    steps.iter().fold(raw.to_owned(), |text, (pattern, new)| pattern.replace_all(&text, *new).into_owned()).trim().to_owned()
}

pub fn pdf(text: &str) -> Pdf {
    static TOTAL: OnceLock<Option<Regex>> = OnceLock::new();
    let card = blocks(text, &["pdfCard"]).into_iter().next();
    let title = card.as_ref().and_then(|(tag, _)| tag.values.get("title").cloned()).unwrap_or_else(|| "PDF".into());
    let total = fixed(r#"totalPages="?(\d+)"#, &TOTAL).and_then(|total| total.captures(text)?.get(1)?.as_str().parse().ok());
    let mut pages: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    let mut loose = vec![];
    for (tag, inner) in blocks(text, &["chunk"]) {
        let words = without_formulas(inner);
        if words.is_empty() {
            continue;
        }
        match tag.values.get("page").and_then(|page| page.parse().ok()) {
            Some(page) => pages.entry(page).or_default().push(words),
            None => loose.push(words),
        }
    }
    let read = if !pages.is_empty() {
        pages.iter().map(|(page, words)| format!("### Page {page}\n\n{}", words.join("\n\n"))).collect::<Vec<_>>().join("\n\n---\n\n")
    } else if !loose.is_empty() {
        loose.join("\n\n")
    } else if text.contains("not parsed yet") || text.contains("parsePdfForAiAgent") {
        return Pdf { title, total, text: None };
    } else {
        untagged(card.map_or(text, |(_, inner)| inner))
    };
    Pdf { title, total, text: Some(read) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn objects_are_found_among_other_text() {
        let text = "Found 3:\n<card id=\"1\" title=\"A &amp; <b>\" x=5><chunk n=\"1\"> один\n<image fileId=\"f\"/> </chunk>\n<chunk>2 < 3</chunk></card><journal id=\"2026-01-02\"/><pdfCard id=\"p\"># Heading\ntext</pdfCard><card title=\"no id\"></card><other id=\"9\"></other>";
        let found = list(text, &["card", "journal", "pdfCard"]);
        let short: Vec<_> = found.iter().map(|one| (one.kind.as_str(), one.id.as_str(), one.title.as_str(), one.content.as_str())).collect();
        assert_eq!(short, [("card", "1", "A & <b>", "один\n📷 *[Image attached]*\n\n2 < 3"), ("journal", "2026-01-02", "", ""), ("pdfCard", "p", "Heading", "# Heading\ntext")]);
    }

    #[test]
    fn odd_texts_do_no_harm() {
        for odd in ["", "<", "<card", "<card id=", "<card id=\"1", "<card id=\"1\" ==>", "< card id=\"1\">", "</card>", "a < b > c", "🙂<🙂>", "<card =\"\">"] {
            assert!(list(odd, &["card"]).is_empty(), "{odd}");
            assert!(one(odd).is_none(), "{odd}");
        }
        assert_eq!(list(&"<card id=\"1\">".repeat(20_000), &["card"]).len(), 20_000);
        assert_eq!(heading("#tag"), None);
        assert_eq!(heading("\n #  Тема \nx").as_deref(), Some("Тема"));
    }

    #[test]
    fn single_objects_are_made_ready() {
        assert_eq!(one("Object:\n<card id=\"1\"></card>").unwrap().content, "This object appears to be empty.");
        assert_eq!(one("<card id=\"1\" title=\"T\"><chunk>cut").unwrap().title, "T");
        let mark = one("<highlightElement id=\"1\" color=\"red\" sourceTitle=\"Книга\"><chunk>a\nb</chunk><chunk><image fileId=\"x\"/></chunk></highlightElement>").unwrap();
        assert_eq!(mark.content, "🔴 **Highlight**\n\n> a\n> b\n\n📷 *[Image highlight]*\n\n---\n\n📄 **Source:** Книга");
        assert!(one("<imageCard id=\"1\" imageUrl=\"https://a.example/i.png\"/>").unwrap().content.starts_with("![Image](<https://a.example/i.png>)"));
    }

    #[test]
    fn whiteboards_have_a_name() {
        assert_eq!(whiteboards("<whiteboard id=\"1\" name=\"Доска\" description=\"d\" />\n<whiteboard id=\"2\" title=\"B\">"), [("1".into(), "Доска".into(), "d".into()), ("2".into(), "B".into(), String::new())]);
    }

    #[test]
    fn pages_of_a_pdf() {
        let read = pdf("<pdfCard id=\"p\" title=\"Paper\" totalPages=12><chunk page=\"2\">b $x_{2}$ .</chunk><chunk page=\"1\">\\mathrm {a} ( c )</chunk><chunk page=\"2\"> </chunk></pdfCard>");
        assert_eq!(read, Pdf { title: "Paper".into(), total: Some(12), text: Some("### Page 1\n\na (c)\n\n---\n\n### Page 2\n\nb x_2.".into()) });
        assert_eq!(pdf("<pdfCard id=\"p\" title=\"Q\">PDF is not parsed yet</pdfCard>").text, None);
        assert_eq!(pdf("<pdfCard id=\"p\"><chunk>one</chunk></pdfCard>").text.as_deref(), Some("one"));
        assert_eq!(pdf("").text.as_deref(), Some(""));
    }
}
