//! What Notion Researcher needs from Notion: requests, rich text, and Markdown as blocks.
//! The request part follows the accepted `memo` extension of the lane `productivity-03`.
use crate::kit;
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::time::Duration;
use tezbar_port_kit::{
    ui,
    web::{self, Body, Request},
};

const API: &str = "https://api.notion.com/v1";
const VERSION: &str = "2026-03-11";
/// Notion takes at most this many UTF-16 units in one piece of text.
const PIECE: usize = 2000;
/// The most blocks in one request, and the most pieces in one text.
pub const BATCH: usize = 100;

/// Why a request failed. When it is not `sure`, Notion may have carried it out all the same.
#[derive(Debug)]
pub struct Trouble {
    pub text: String,
    pub sure: bool,
}

impl From<Trouble> for String {
    fn from(trouble: Trouble) -> Self {
        trouble.text
    }
}

pub async fn call(token: &str, method: Method, path: &str, body: Option<Value>) -> Result<Value, Trouble> {
    let (sure, unsure) = (|text: String| Trouble { text, sure: true }, |text: String| Trouble { text, sure: false });
    let mut tries = 0;
    loop {
        tries += 1;
        let mut request = Request::new(method.clone(), format!("{API}/{path}")).bearer(token).header("Notion-Version", VERSION);
        if let Some(body) = &body {
            request.body = Body::Json(body.clone());
        }
        let reply = request.timeout(20).send().await.map_err(unsure)?;
        // A refused request was not carried out, so sending it again cannot save anything twice.
        let wait = reply.header("retry-after").and_then(|text| text.parse::<u64>().ok()).unwrap_or(1);
        if reply.status == 429 && tries < 3 && wait <= 3 {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            continue;
        }
        return match reply.status {
            401 => Err(sure("Notion did not accept the token. Check it in the extension settings.".into())),
            404 => Err(sure("Notion does not find that page or database. Check its id, and that it is shared with your connection in Notion.".into())),
            400 | 403 | 409 => {
                let reason = reply.json().map(|body| kit::clip(&kit::line(ui::text(&body, "message")), 250)).unwrap_or_default();
                Err(sure(if reason.is_empty() { format!("Notion refused the request (HTTP {})", reply.status) } else { format!("Notion: {reason}") }))
            }
            500.. => reply.success().map_err(unsure)?.json().map_err(unsure),
            _ => reply.success().map_err(sure)?.json().map_err(unsure),
        };
    }
}

/// An id from Notion or from the settings, where people may also paste the address of a database.
pub fn id(raw: &str) -> Option<String> {
    let raw = raw.trim().split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
    let last = raw.rsplit('/').next().unwrap_or_default();
    let digits: Vec<char> = last.chars().filter(|c| *c != '-').collect();
    let id: String = digits.get(digits.len().checked_sub(32)?..)?.iter().collect();
    id.bytes().all(|b| b.is_ascii_hexdigit()).then(|| id.to_lowercase())
}

/// Where new pages go: the first table of a database, and the name of its title column.
#[derive(Clone)]
pub struct Table {
    pub id: String,
    pub title: String,
}

impl Table {
    pub async fn open(token: &str, key: &str) -> Result<Self, String> {
        let wrong = "The database key in the settings is not an id of Notion. Copy the id again.";
        let key = id(key).ok_or(wrong)?;
        let source = match call(token, Method::GET, &format!("databases/{key}"), None).await {
            Ok(database) => id(ui::text(&database["data_sources"][0], "id")).ok_or("This database has no table that takes pages")?,
            // The key may be that of a table itself.
            Err(trouble) if trouble.sure => key,
            Err(trouble) => return Err(trouble.text),
        };
        let table = call(token, Method::GET, &format!("data_sources/{source}"), None).await?;
        let title = table["properties"].as_object().and_then(|all| all.iter().find(|(_, property)| property["type"] == "title"));
        Ok(Table { id: source, title: title.map_or("Title", |(name, _)| name).to_owned() })
    }

    pub async fn query(&self, token: &str, body: Value) -> Result<Vec<Value>, String> {
        let reply = call(token, Method::POST, &format!("data_sources/{}/query", self.id), Some(body)).await?;
        reply["results"].as_array().cloned().ok_or_else(|| "Notion returned an answer that could not be read".into())
    }

    pub async fn create(&self, token: &str, title: &str, mut properties: Map<String, Value>, children: Vec<Value>) -> Result<String, Trouble> {
        properties.insert(self.title.clone(), json!({"title": text(title)}));
        let body = json!({
            "parent": {"type": "data_source_id", "data_source_id": self.id},
            "icon": {"type": "emoji", "emoji": "📄"},
            "properties": properties,
            "children": children,
        });
        let page = call(token, Method::POST, "pages", Some(body)).await?;
        id(ui::text(&page, "id")).ok_or(Trouble { text: "Notion returned an answer that could not be read".into(), sure: false })
    }
}

/// The id, title and icon of a page in a list.
pub fn page(raw: &Value) -> Option<(String, String, String)> {
    let id = id(ui::text(raw, "id"))?;
    let title = raw["properties"].as_object().and_then(|all| all.values().find(|property| property["type"] == "title"));
    let title: String = title.map(|property| kit::list(&property["title"]).iter().map(|part| ui::text(part, "plain_text")).collect()).unwrap_or_default();
    let title = kit::line(&title);
    let icon = raw["icon"]["emoji"].as_str().unwrap_or("📄").to_owned();
    (raw["in_trash"] != true).then(|| (id, if title.is_empty() { "Untitled".into() } else { title }, icon))
}

// ---- Rich text ----

/// Cuts text into pieces that Notion accepts, never inside a character.
fn pieces(text: &str) -> Vec<String> {
    let (mut out, mut piece, mut size) = (vec![], String::new(), 0);
    for c in text.chars() {
        if size + c.len_utf16() > PIECE {
            out.push(std::mem::take(&mut piece));
            size = 0;
        }
        piece.push(c);
        size += c.len_utf16();
    }
    if !piece.is_empty() {
        out.push(piece);
    }
    out
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Style {
    bold: bool,
    italic: bool,
    strikethrough: bool,
    code: bool,
}

fn styled(text: &str, style: Style, link: Option<&str>) -> Vec<Value> {
    let link = link.map(|url| json!({"url": url}));
    let marks = json!({"bold": style.bold, "italic": style.italic, "strikethrough": style.strikethrough, "code": style.code});
    pieces(text).into_iter().map(|piece| json!({"type": "text", "text": {"content": piece, "link": link}, "annotations": marks})).collect()
}

pub fn text(text: &str) -> Vec<Value> {
    styled(text, Style::default(), None).into_iter().take(BATCH).collect()
}

pub fn bold(text: &str) -> Vec<Value> {
    styled(text, Style { bold: true, ..Style::default() }, None).into_iter().take(BATCH).collect()
}

pub fn linked(text: &str, link: &str) -> Vec<Value> {
    styled(text, Style::default(), web::safe_link(link).as_deref()).into_iter().take(BATCH).collect()
}

fn equation(formula: &str) -> Option<Value> {
    let formula = formula.trim();
    (!formula.is_empty() && formula.encode_utf16().count() <= 1000).then(|| json!({"type": "equation", "equation": {"expression": formula}}))
}

/// Text in which `$…$` is a formula, as in the abstracts of papers.
pub fn with_formulas(source: &str) -> Vec<Value> {
    let (mut out, mut open, mut rest) = (vec![], String::new(), source);
    while let Some((before, after)) = rest.split_once('$') {
        open.push_str(before);
        match after.split_once('$').and_then(|(formula, behind)| Some((equation(formula)?, behind))) {
            Some((formula, behind)) => {
                out.extend(text(&std::mem::take(&mut open)));
                out.push(formula);
                rest = behind;
            }
            None => {
                open.push('$');
                rest = after;
            }
        }
    }
    open.push_str(rest);
    out.extend(text(&open));
    out.truncate(BATCH);
    out
}

/// Formatted Markdown inside a paragraph.
fn inline(source: &str, style: Style, link: Option<&str>) -> Vec<Value> {
    let (mut out, mut plain, mut rest) = (vec![], String::new(), source);
    while let Some(first) = rest.chars().next() {
        let here = rest;
        let paired = |mark: &str| kit::paired(here, mark);
        let anchor = || {
            let (label, after) = here.strip_prefix('[')?.split_once("](")?;
            let (address, after) = after.split_once(')')?;
            Some((label, web::safe_link(address.split_whitespace().next()?)?, after))
        };
        let (found, after) = if let Some((code, after)) = paired("`") {
            (styled(code, Style { code: true, ..style }, link), after)
        } else if let Some((formula, after)) = paired("$").and_then(|(formula, after)| Some((equation(formula)?, after))) {
            (vec![formula], after)
        } else if let Some((inner, after)) = paired("**").or_else(|| paired("__")) {
            (inline(inner, Style { bold: true, ..style }, link), after)
        } else if let Some((inner, after)) = paired("~~") {
            (inline(inner, Style { strikethrough: true, ..style }, link), after)
        } else if let Some((inner, after)) = paired("*").filter(|_| !here.starts_with("**")) {
            (inline(inner, Style { italic: true, ..style }, link), after)
        } else if let Some((label, address, after)) = anchor() {
            (inline(label, style, Some(&address)), after)
        } else {
            let escaped = here.strip_prefix('\\').filter(|after| after.starts_with(|c: char| c.is_ascii_punctuation()));
            let skipped = usize::from(escaped.is_some());
            let end = skipped + here[skipped..].chars().next().map_or(first.len_utf8(), char::len_utf8);
            plain.push_str(&here[skipped..end]);
            rest = &here[end..];
            continue;
        };
        out.extend(styled(&std::mem::take(&mut plain), style, link));
        out.extend(found);
        rest = after;
    }
    out.extend(styled(&plain, style, link));
    out
}

fn formatted(source: &str) -> Vec<Value> {
    let mut parts = inline(source, Style::default(), None);
    parts.truncate(BATCH);
    parts
}

// ---- Blocks ----

pub fn block(kind: &str, content: Value) -> Value {
    let mut block = Map::new();
    block.insert("object".into(), json!("block"));
    block.insert("type".into(), json!(kind));
    block.insert(kind.into(), content);
    Value::Object(block)
}

pub fn heading(title: &str, color: &str) -> Value {
    block("heading_2", json!({"rich_text": text(title), "color": color}))
}

/// The names of languages that Notion knows, for the names people write behind the backticks.
fn language(name: &str) -> &'static str {
    match name.to_lowercase().as_str() {
        "bash" | "sh" | "zsh" => "bash",
        "c" => "c",
        "c++" | "cpp" => "c++",
        "c#" | "cs" | "csharp" => "c#",
        "css" => "css",
        "diff" => "diff",
        "go" | "golang" => "go",
        "haskell" | "hs" => "haskell",
        "html" => "html",
        "java" => "java",
        "javascript" | "js" => "javascript",
        "json" => "json",
        "julia" | "jl" => "julia",
        "kotlin" | "kt" => "kotlin",
        "latex" | "tex" => "latex",
        "markdown" | "md" => "markdown",
        "matlab" => "matlab",
        "mermaid" => "mermaid",
        "php" => "php",
        "python" | "py" => "python",
        "r" => "r",
        "ruby" | "rb" => "ruby",
        "rust" | "rs" => "rust",
        "shell" => "shell",
        "sql" => "sql",
        "swift" => "swift",
        "typescript" | "ts" => "typescript",
        "xml" => "xml",
        "yaml" | "yml" => "yaml",
        _ => "plain text",
    }
}

/// A list item: its block and how far it is indented.
fn list_item(line: &str) -> Option<(usize, Value)> {
    let body = line.trim_start();
    let indent = line[..line.len() - body.len()].chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
    let bullet = body.strip_prefix(['-', '*', '+']).and_then(|rest| rest.strip_prefix(' '));
    if let Some(text) = bullet {
        let task = [("[ ] ", false), ("[x] ", true), ("[X] ", true)].iter().find_map(|(mark, done)| Some((text.strip_prefix(mark)?, *done)));
        return Some((indent, match task {
            Some((text, done)) => block("to_do", json!({"rich_text": formatted(text.trim()), "checked": done})),
            None => block("bulleted_list_item", json!({"rich_text": formatted(text.trim())})),
        }));
    }
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    let text = body[digits..].strip_prefix(['.', ')'])?.strip_prefix(' ')?;
    (digits > 0).then(|| (indent, block("numbered_list_item", json!({"rich_text": formatted(text.trim())}))))
}

/// Puts a list item below the items above it. Notion takes two levels below a block in one request.
fn attach(blocks: &mut Vec<Value>, item: Value, depth: usize) {
    if depth > 0 {
        let parent = blocks.last_mut().and_then(Value::as_object_mut).and_then(|block| {
            let kind = block.get("type")?.as_str()?.to_owned();
            block.get_mut(&kind)?.as_object_mut()
        });
        if let Some(parent) = parent {
            let children = parent.entry("children").or_insert_with(|| json!([]));
            if let Some(children) = children.as_array_mut().filter(|children| children.len() < BATCH) {
                return attach(children, item, depth - 1);
            }
        }
    }
    blocks.push(item);
}

fn cells(line: &str) -> Option<Vec<&str>> {
    let inner = line.trim().strip_prefix('|')?.strip_suffix('|')?;
    Some(inner.split('|').map(str::trim).collect())
}

fn table(lines: &[&str]) -> Option<Value> {
    let rows: Vec<Vec<&str>> = lines.iter().map(|line| cells(line)).collect::<Option<_>>()?;
    let ruler = rows.get(1)?;
    if !ruler.iter().all(|cell| cell.contains('-') && cell.chars().all(|c| matches!(c, '-' | ':'))) {
        return None;
    }
    let width = rows[0].len();
    let kept = rows.iter().enumerate().filter(|(index, _)| *index != 1).take(BATCH);
    let rows: Vec<Value> = kept.map(|(_, row)| {
        let row: Vec<Vec<Value>> = (0..width).map(|at| formatted(row.get(at).copied().unwrap_or_default())).collect();
        block("table_row", json!({"cells": row}))
    }).collect();
    Some(block("table", json!({"table_width": width, "has_column_header": true, "has_row_header": false, "children": rows})))
}

/// Formulas in the notation of LaTeX documents become `$…$`, and small capitals plain text.
fn prepare(source: &str) -> String {
    let (mut out, mut rest) = (String::new(), source);
    while let Some((before, after)) = rest.split_once("\\textsc{") {
        out.push_str(before);
        match after.split_once('}') {
            Some((inner, behind)) => {
                out.push_str(inner);
                rest = behind;
            }
            None => rest = after,
        }
    }
    out.push_str(rest);
    out.replace("\\(", "$").replace("\\)", "$").replace("\\[", "\n$$\n").replace("\\]", "\n$$\n")
}

/// Markdown as blocks of Notion.
pub fn blocks(markdown: &str) -> Vec<Value> {
    let source = prepare(markdown);
    let lines: Vec<&str> = source.lines().collect();
    let (mut out, mut text, mut indents): (Vec<Value>, Vec<&str>, Vec<usize>) = (vec![], vec![], vec![]);
    let mut at = 0;
    while at < lines.len() {
        let (line, body) = (lines[at], lines[at].trim());
        at += 1;
        let until = |mark: &str| lines[at..].iter().position(|line| line.trim() == mark || (mark == "$$" && line.trim().ends_with(mark)));
        let marks = body.bytes().take_while(|b| *b == b'#').count();
        let mut found = None;
        let mut item = None;
        if let Some(name) = body.strip_prefix("```") {
            let length = until("```").unwrap_or(lines.len() - at);
            let code = lines[at..at + length].join("\n");
            at = (at + length + 1).min(lines.len());
            found = Some(block("code", json!({"rich_text": self::text(&code), "language": language(name.trim())})));
        } else if let Some(rest) = body.strip_prefix("$$") {
            let formula = match rest.strip_suffix("$$") {
                Some(formula) => formula.to_owned(),
                None => {
                    let length = until("$$").unwrap_or(lines.len() - at);
                    let mut formula = [&[rest], &lines[at..at + length]].concat().join("\n");
                    let last = lines.get(at + length).map(|line| line.trim().trim_end_matches("$$")).unwrap_or_default();
                    formula.push_str(&format!("\n{last}"));
                    at = (at + length + 1).min(lines.len());
                    formula
                }
            };
            found = Some(match equation(&formula) {
                Some(formula) => block("equation", formula["equation"].clone()),
                None => block("paragraph", json!({"rich_text": self::text(formula.trim())})),
            });
        } else if (1..=6).contains(&marks) && body[marks..].starts_with(' ') {
            found = Some(block(["heading_1", "heading_2", "heading_3"][marks.min(3) - 1], json!({"rich_text": formatted(body[marks..].trim())})));
        } else if body.len() >= 3 && ["-", "*", "_"].iter().any(|mark| body.replace([' '], "").chars().all(|c| mark.contains(c))) {
            found = Some(block("divider", json!({})));
        } else if let Some(quote) = body.strip_prefix('>') {
            found = Some(block("quote", json!({"rich_text": formatted(quote.trim())})));
        } else if body.starts_with('|') {
            let length = lines[at..].iter().take_while(|line| line.trim().starts_with('|')).count();
            if let Some(table) = table(&lines[at - 1..at + length]) {
                at += length;
                found = Some(table);
            }
        } else {
            item = list_item(line);
        }
        let ends = body.is_empty() || found.is_some() || item.is_some();
        if ends && !text.is_empty() {
            let paragraph = std::mem::take(&mut text).join("\n");
            out.push(block("paragraph", json!({"rich_text": formatted(&paragraph)})));
            indents.clear();
        }
        if let Some((indent, item)) = item {
            while indents.last().is_some_and(|last| *last >= indent) {
                indents.pop();
            }
            attach(&mut out, item, indents.len().min(2));
            if indents.len() < 20 {
                indents.push(indent);
            }
        } else if let Some(found) = found {
            out.push(found);
            indents.clear();
        } else if !body.is_empty() {
            text.push(body);
        }
    }
    if !text.is_empty() {
        out.push(block("paragraph", json!({"rich_text": formatted(&text.join("\n"))})));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(rich: &Value) -> String {
        kit::list(rich).iter().map(|part| part["text"]["content"].as_str().map_or_else(|| format!("${}$", ui::text(&part["equation"], "expression")), str::to_owned)).collect()
    }

    fn shape(blocks: &[Value]) -> Vec<(String, String)> {
        blocks.iter().map(|block| {
            let kind = ui::text(block, "type");
            (kind.to_owned(), said(&block[kind]["rich_text"]))
        }).collect()
    }

    #[test]
    fn ids_come_from_text_and_addresses() {
        let id_of = "1234567890abcdef1234567890abcdef";
        assert_eq!(id(" 12345678-90ab-cdef-1234-567890ABCDEF ").as_deref(), Some(id_of));
        assert_eq!(id(&format!("https://www.notion.so/me/Research-Papers-{id_of}?v=ff")).as_deref(), Some(id_of));
        for bad in ["", "abc", "zz34567890abcdef1234567890abcdef", "https://www.notion.so/"] {
            assert_eq!(id(bad), None, "{bad}");
        }
    }

    #[test]
    fn long_text_is_cut_between_characters() {
        let text = "🙂".repeat(1500);
        let parts = pieces(&text);
        assert_eq!(parts.iter().map(|part| part.encode_utf16().count()).collect::<Vec<_>>(), [2000, 1000]);
        assert_eq!(parts.concat(), text);
    }

    #[test]
    fn formulas_in_abstracts_are_kept_apart() {
        let parts = with_formulas("Мы даём $O(n^2)$ за $5 и $$.");
        assert_eq!(parts[1], json!({"type": "equation", "equation": {"expression": "O(n^2)"}}));
        assert_eq!(said(&json!(parts)), "Мы даём $O(n^2)$ за $5 и$$.");
        assert!(with_formulas("").is_empty());
    }

    #[test]
    fn formatting_becomes_marks() {
        let parts = inline("a **b *c*** `d*` [e](https://e.org) \\* 2 * 3 [x](javascript:1)", Style::default(), None);
        let of = |text: &str| parts.iter().find(|part| part["text"]["content"] == text).cloned().unwrap_or_default();
        assert_eq!(of("b ")["annotations"]["bold"], true);
        assert_eq!(of("d*")["annotations"]["code"], true);
        assert_eq!(of("e")["text"]["link"]["url"], "https://e.org/");
        assert!(said(&json!(parts)).ends_with("* 2 * 3 [x](javascript:1)"));
    }

    #[test]
    fn markdown_becomes_blocks() {
        let blocks = blocks("# Имя\nfirst\nsecond\n\n- a\n  - b\n    - c\n      - d\n1. one\n- [x] done\n---\n> said\n```py\nx = 1\n\ny = 2\n```\n\\[ E = mc^2 \\]\nwith \\(x\\) and \\textsc{Caps}");
        let expected = [
            ("heading_1", "Имя"), ("paragraph", "first\nsecond"), ("bulleted_list_item", "a"), ("numbered_list_item", "one"), ("to_do", "done"),
            ("divider", ""), ("quote", "said"), ("code", "x = 1\n\ny = 2"), ("equation", ""), ("paragraph", "with $x$ and Caps"),
        ];
        assert_eq!(shape(&blocks), expected.map(|(kind, text)| (kind.to_owned(), text.to_owned())));
        let below = &blocks[2]["bulleted_list_item"]["children"][0]["bulleted_list_item"]["children"];
        assert_eq!(shape(kit::list(below)).len(), 2, "deeper items stay on the last level");
        assert_eq!((&blocks[7]["code"]["language"], &blocks[8]["equation"]["expression"]), (&json!("python"), &json!("E = mc^2")));
    }

    #[test]
    fn tables_and_broken_markdown_are_survived() {
        let table = &blocks("| a | b |\n|---|:-:|\n| 1 |\nafter")[0];
        assert_eq!((&table["table"]["table_width"], kit::list(&table["table"]["children"]).len()), (&json!(2), 2));
        assert_eq!(kit::list(&table["table"]["children"][1]["table_row"]["cells"]).len(), 2);
        for odd in ["```", "$$", "$$\nx", "| a |", "\\textsc{", "****", "#", "- ", "1.", "[a](", "👋`", "\\"] {
            blocks(odd);
        }
        assert!(blocks("").is_empty());
    }
}
