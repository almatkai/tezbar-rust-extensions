//! The content of an e-mail: finding its text, HTML and files, and turning HTML into Markdown.
use mail_parser::{MessageParser, PartKind};
use scraper::{node::Element, Html, Node};
use tezbar_port_kit::ui;

/// Longer HTML is cut. Newsletters stay far below.
const LONGEST: usize = 1024 * 1024;
/// Deeper elements are treated as if they were not there, so a hostile message cannot use up the stack.
const DEEPEST: usize = 120;
/// Pictures up to this size are icons, spacers or trackers.
const SMALL: f64 = 48.0;

#[derive(Debug, Default, PartialEq)]
pub struct Body {
    pub text: String,
    pub html: String,
}

/// The readable parts of a message, which may be cut off at its end.
pub fn read(raw: &[u8]) -> Body {
    let Some(message) = MessageParser::default().parse(raw) else { return Body::default() };
    let html = message.html_body().find(|part| matches!(part.kind(), PartKind::Html)).and_then(|part| part.text());
    let text = message.text_body().find(|part| matches!(part.kind(), PartKind::Text)).and_then(|part| part.text());
    Body { text: text.unwrap_or_default().into_owned(), html: html.unwrap_or_default().into_owned() }
}

impl Body {
    pub fn markdown(&self, pictures: bool) -> String {
        let html = if self.html.is_empty() { String::new() } else { from_html(&self.html, pictures) };
        if html.is_empty() { from_text(&self.text) } else { html }
    }

    /// For quoting in an answer.
    pub fn plain(&self) -> String {
        let text = if self.text.trim().is_empty() { mail_parser::html_to_text(cut(&self.html)) } else { self.text.clone() };
        tidy(&text.replace("\r\n", "\n"))
    }
}

pub struct File {
    pub name: String,
    pub kind: String,
    pub bytes: usize,
}

/// The files of a message, in the order in which `file` counts them.
pub fn files(raw: &[u8]) -> Vec<File> {
    let Some(message) = MessageParser::default().parse(raw) else { return vec![] };
    let files = message.attachments().enumerate().map(|(index, part)| {
        let kind = part.content_type().map_or("file".to_owned(), |kind| kind.subtype().unwrap_or(kind.ctype()).to_owned());
        let fallback = format!("attachment-{}{}", index + 1, if matches!(part.kind(), PartKind::Message(_)) { ".eml" } else { "" });
        File { name: file_name(part.attachment_name().unwrap_or_default(), &fallback), kind: ui::clean_line(&kind, 60), bytes: part.decoded_len() }
    });
    files.collect()
}

pub fn file(raw: &[u8], index: usize) -> Option<Vec<u8>> {
    Some(MessageParser::default().parse(raw)?.attachments().nth(index)?.decoded().into_owned())
}

/// The HTML with the pictures that came with it, as a page of its own.
pub fn page(raw: &[u8], subject: &str) -> Option<String> {
    use base64::Engine;
    let message = MessageParser::default().parse(raw)?;
    let mut html = message.html_body().find(|part| matches!(part.kind(), PartKind::Html))?.text()?.into_owned();
    for part in message.parts() {
        let (Some(id), Some(kind)) = (part.content_id(), part.content_type()) else { continue };
        let subtype = kind.subtype().unwrap_or_default();
        let simple = !subtype.is_empty() && subtype.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
        let source = format!("cid:{}", id.trim_matches(['<', '>']));
        if kind.ctype() == "image" && simple && part.decoded_len() < 8 * 1024 * 1024 && html.contains(&source) {
            html = html.replace(&source, &format!("data:image/{subtype};base64,{}", base64::engine::general_purpose::STANDARD.encode(part.decoded())));
        }
    }
    Some(shielded(subject, &html))
}

/// The sender's code must not run, and nothing may lead the page elsewhere by itself. Pictures and
/// styles may load: the user asked for the original. Any `meta` element of the e-mail could redirect
/// or weaken the policy, so it becomes an element that means nothing.
fn shielded(subject: &str, html: &str) -> String {
    let title = subject.replace('&', "&amp;").replace('<', "&lt;");
    let policy = "default-src 'none'; img-src http: https: data:; media-src http: https: data:; style-src http: https: 'unsafe-inline'; font-src http: https: data:; form-action 'none'; base-uri 'none'";
    let mut page = format!("<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{policy}\"><meta name=\"referrer\" content=\"no-referrer\"><title>{title}</title></head><body>");
    let low = html.to_ascii_lowercase();
    let mut from = 0;
    for (at, _) in low.match_indices("<meta") {
        page.push_str(&html[from..=at]);
        page.push_str("x-");
        from = at + 1;
    }
    page.push_str(&html[from..]);
    page
}

/// A name that is safe on every system.
fn file_name(raw: &str, fallback: &str) -> String {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let direction = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let clean: String = last.chars().filter(|c| !c.is_control() && !direction(*c)).map(|c| if "<>:\"|?*".contains(c) { '_' } else { c }).collect();
    let clean = clean.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let (stem, end) = clean.rsplit_once('.').filter(|(stem, end)| !stem.is_empty() && end.chars().count() <= 10).map_or((clean, String::new()), |(stem, end)| (stem, format!(".{end}")));
    let stem: String = stem.chars().take(100).collect();
    if stem.is_empty() {
        return fallback.to_owned();
    }
    let device = stem.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
    let numbered = device.strip_prefix("COM").or(device.strip_prefix("LPT")).is_some_and(|rest| rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit());
    let taken = numbered || ["CON", "PRN", "AUX", "NUL"].contains(&device.as_str());
    format!("{}{stem}{end}", if taken { "_" } else { "" })
}

fn cut(html: &str) -> &str {
    let mut end = html.len().min(LONGEST);
    while !html.is_char_boundary(end) {
        end -= 1;
    }
    &html[..end]
}

// --- HTML ---------------------------------------------------------------------------------------

/// Whether the elements are nested so deeply that only a hostile message can want it. The time for
/// parsing such HTML grows with the square of its depth, and styles that never end are repeated in
/// every paragraph after them. Elements that need no end do not count.
fn too_deep(html: &str) -> bool {
    const ENDLESS: [&str; 15] = ["area", "br", "col", "dd", "dt", "hr", "img", "input", "li", "link", "meta", "p", "td", "th", "tr"];
    const STYLES: [&str; 14] = ["a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u"];
    let (mut depth, mut styles, mut repeated) = (0usize, 0usize, 0usize);
    for tag in html.split('<').skip(1) {
        let (end, name) = tag.strip_prefix('/').map_or((false, tag), |name| (true, name));
        let name = &name[..name.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(name.len())];
        let one_of = |known: &[&str]| known.iter().any(|known| name.eq_ignore_ascii_case(known));
        repeated += styles;
        if repeated > 1_000_000 {
            return true;
        }
        if name.is_empty() || one_of(&ENDLESS) {
            continue;
        }
        let step = |count: usize| if end { count.saturating_sub(1) } else { count + 1 };
        depth = step(depth);
        if one_of(&STYLES) {
            styles = step(styles);
        }
        if depth > 1500 {
            return true;
        }
    }
    false
}

fn from_html(html: &str, pictures: bool) -> String {
    let html = cut(html);
    if too_deep(html) {
        return from_text(&mail_parser::html_to_text(html));
    }
    let document = Html::parse_document(html);
    let mut out = String::new();
    for child in document.tree.root().children() {
        out += &convert(child, pictures, 0);
    }
    tidy(&out)
}

type Leaf<'a> = ego_tree::NodeRef<'a, Node>;

fn inner(node: Leaf<'_>, pictures: bool, depth: usize) -> String {
    node.children().map(|child| convert(child, pictures, depth + 1)).collect()
}

fn hidden(element: &Element) -> bool {
    let style: String = element.attr("style").unwrap_or_default().chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    let folded = style.contains("max-height:0") && style.contains("overflow:hidden");
    folded || ["display:none", "visibility:hidden", "mso-hide:all"].iter().any(|rule| style.contains(rule)) || element.attr("hidden").is_some() || element.attr("aria-hidden") == Some("true")
}

/// Puts marks around the words and leaves the spaces outside, where Markdown wants them.
fn around(content: &str, mark: &str) -> String {
    let words = content.trim();
    if words.is_empty() || words.contains("\n\n") {
        return content.to_owned();
    }
    let begin = &content[..content.len() - content.trim_start().len()];
    let end = &content[content.trim_end().len()..];
    format!("{begin}{mark}{words}{mark}{end}")
}

/// Every line with something in front, the first one with something else.
fn prefixed(content: &str, first: &str, others: &str) -> String {
    let content = tidy(content);
    let lines = content.lines().enumerate().map(|(index, line)| format!("{}{line}", if index == 0 { first } else { others }).trim_end().to_owned());
    lines.collect::<Vec<_>>().join("\n")
}

fn convert(node: Leaf<'_>, pictures: bool, depth: usize) -> String {
    let element = match node.value() {
        Node::Text(text) => return words(text),
        Node::Element(element) => element,
        _ => return String::new(),
    };
    if depth > DEEPEST || hidden(element) {
        return String::new();
    }
    let content = || inner(node, pictures, depth);
    let one_line = |text: String| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = element.name();
    match name {
        "style" | "script" | "head" | "title" | "noscript" | "iframe" | "object" | "form" | "template" | "svg" | "select" | "textarea" | "button" | "input" => String::new(),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let text = one_line(content());
            // Newsletters use the big sizes for decoration.
            let level = if name <= "h2" { "###" } else { "####" };
            if text.is_empty() { text } else { format!("\n\n{level} {text}\n\n") }
        }
        "br" => "  \n".into(),
        "hr" => "\n\n---\n\n".into(),
        "b" | "strong" => around(&content(), "**"),
        "i" | "em" => around(&content(), "_"),
        "pre" => {
            let text: String = node.descendants().filter_map(|leaf| Some(leaf.value().as_text()?.to_string())).collect();
            format!("\n\n```\n{}\n```\n\n", text.replace("```", "'''").trim_matches('\n'))
        }
        "blockquote" => format!("\n\n{}\n\n", prefixed(&content(), "> ", "> ")),
        "ul" | "ol" => {
            let mut items = vec![];
            for child in node.children() {
                let text = convert(child, pictures, depth + 1);
                if !text.trim().is_empty() {
                    let mark = if name == "ol" { format!("{}. ", items.len() + 1) } else { "- ".into() };
                    items.push(prefixed(&text, &mark, &" ".repeat(mark.len())));
                }
            }
            format!("\n\n{}\n\n", items.join("\n"))
        }
        "td" | "th" => format!("{} ", content()),
        "p" | "div" | "tr" | "table" | "section" | "article" | "header" | "footer" | "main" | "center" | "address" | "dl" | "dd" | "dt" | "figure" | "figcaption" => format!("\n\n{}\n\n", content()),
        "img" => picture(element, pictures),
        "a" => link(node, element, &one_line(content())),
        _ => content(),
    }
}

/// Text between tags: any run of spaces is one space, and nothing in it is Markdown.
fn words(raw: &str) -> String {
    let mut text = String::with_capacity(raw.len());
    for c in raw.chars() {
        if !matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
            text.push(c);
        } else if !text.ends_with(' ') {
            text.push(' ');
        }
    }
    escape(&text)
}

/// Escapes what can start something in Markdown, and leaves points and dashes readable.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '#' | '<' | '>' | '|' | '~') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// An address that is safe to put into Markdown.
fn target(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let known = ["http://", "https://", "mailto:"].iter().any(|start| raw.get(..start.len()).is_some_and(|begin| begin.eq_ignore_ascii_case(start)));
    let mut url = String::with_capacity(raw.len());
    for c in raw.chars().filter(|c| !c.is_control()) {
        match c {
            ' ' => url.push_str("%20"),
            '(' => url.push_str("%28"),
            ')' => url.push_str("%29"),
            '<' => url.push_str("%3C"),
            '>' => url.push_str("%3E"),
            '\\' => url.push_str("%5C"),
            c => url.push(c),
        }
    }
    (known && url.len() < 8000).then_some(url)
}

/// `example.com` for a web address, the address itself for `mailto:`.
fn place(url: &str) -> String {
    let Ok(parsed) = url::Url::parse(url) else { return url.to_owned() };
    match parsed.host_str() {
        Some(host) => host.trim_start_matches("www.").to_owned(),
        None => parsed.path().to_owned(),
    }
}

fn link(node: Leaf<'_>, element: &Element, content: &str) -> String {
    let Some(url) = element.attr("href").and_then(target) else { return format!("{content} ") };
    let mut label = content.to_owned();
    if label.is_empty() {
        // A linked picture that is not shown: its description may say where the link goes.
        let picture = node.descendants().find_map(|leaf| leaf.value().as_element().filter(|element| element.name() == "img"));
        let about = ui::clean_line(picture.and_then(|picture| picture.attr("alt")).unwrap_or_default(), 1000);
        if about.is_empty() || about.to_lowercase().contains("logo") {
            return String::new();
        }
        label = if about.chars().count() > 40 { escape(&place(&url)) } else { escape(&about) };
    } else if label.starts_with("http://") || label.starts_with("https://") || label.starts_with("www.") {
        label = escape(&place(&url));
    }
    format!("[{label}]({url})")
}

fn picture(element: &Element, pictures: bool) -> String {
    let small = |name: &str| element.attr(name).and_then(|size| size.trim().trim_end_matches("px").parse::<f64>().ok()).is_some_and(|size| size <= SMALL);
    let source = element.attr("src").filter(|source| pictures && source.get(..4).is_some_and(|start| start.eq_ignore_ascii_case("http"))).and_then(target);
    match source {
        Some(source) if !small("width") && !small("height") => format!("![{}]({source})", escape(&ui::clean_line(element.attr("alt").unwrap_or_default(), 200))),
        _ => String::new(),
    }
}

// --- plain text ---------------------------------------------------------------------------------

/// Web addresses become links, line breaks stay, and nothing else is Markdown.
fn from_text(text: &str) -> String {
    let lines = text.lines().map(|line| {
        let quote = line.len() - line.trim_start_matches(['>', ' ']).len();
        let (quote, rest) = line.split_at(quote);
        let parts = rest.split(' ').map(|word| {
            let bare = word.trim_start_matches(['<', '(', '"', '\'']).trim_end_matches(['>', ')', '"', '\'', '.', ',', ';', ':', '!', '?']);
            match target(bare).filter(|_| bare.starts_with("http")) {
                Some(url) => {
                    let (before, after) = word.split_once(bare).unwrap_or_default();
                    let marks = |marks: &str| escape(marks.trim_matches(['<', '>']));
                    format!("{}[{}]({url}){}", marks(before), escape(&place(&url)), marks(after))
                }
                None => escape(word),
            }
        });
        format!("{}{}", quote.trim_start(), parts.collect::<Vec<_>>().join(" "))
    });
    let lines: Vec<String> = lines.collect();
    tidy(&lines.join("  \n"))
}

/// Removes invisible filling and more than one empty line in a row.
fn tidy(text: &str) -> String {
    let filler = |c: char| matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{3164}' | '\u{feff}');
    let text: String = text.chars().filter(|c| !filler(*c)).map(|c| if c == '\u{a0}' { ' ' } else { c }).collect();
    let mut out: Vec<String> = vec![];
    for line in text.lines() {
        let words = line.trim_end();
        // Two spaces at the end are a line break in Markdown.
        let line = if line.ends_with("  ") && !words.trim().is_empty() { format!("{words}  ") } else { words.to_owned() };
        if !words.trim().is_empty() {
            out.push(line);
        } else if let Some(last) = out.last_mut().filter(|last| !last.is_empty()) {
            last.truncate(last.trim_end().len());
            out.push(String::new());
        }
    }
    out.join("\n").trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_becomes_markdown() {
        for (html, expected) in [
            ("<style>p{}</style><p>Hello <b>big </b>world</p><p>Two<br>lines</p>", "Hello **big** world\n\nTwo  \nlines"),
            ("<h1>Sale</h1><ul><li>One<li>Two <i>x</i></ul><ol><li>a</ol>", "### Sale\n\n- One\n- Two _x_\n\n1. a"),
            ("<blockquote><p>a</p><p>b</p></blockquote>", "> a\n>\n> b"),
            ("<a href='https://www.example.com/a b?x=(1)'>Go [now]</a>", "[Go \\[now\\]](https://www.example.com/a%20b?x=%281%29)"),
            ("<a href='https://www.example.com/x'>https://track.example/1</a>", "[example.com](https://www.example.com/x)"),
            ("<a href='javascript:alert(1)'>click</a>", "click"),
            ("<a href='https://e.example'><img src='https://e.example/l.png' alt='Shop'></a>", "[Shop](https://e.example)"),
            ("<div style='display: none'>preheader</div><p hidden>x</p><p>* # &lt;b&gt;</p>", "\\* \\# \\<b\\>"),
            ("<pre>a\n  b</pre>", "```\na\n  b\n```"),
            ("<table><tr><td>A</td><td>B</td></tr><tr><td>C</td></tr></table>", "A B\n\nC"),
            ("", ""),
        ] {
            assert_eq!(from_html(html, false).trim(), expected, "{html}");
        }
    }

    #[test]
    fn pictures_show_only_when_wanted() {
        let html = "<img src='https://e.example/a.png' alt='A' width=600><img src='https://t.example/p.gif' width='1'><img src='cid:x'>";
        assert_eq!(from_html(html, true), "![A](https://e.example/a.png)");
        assert_eq!(from_html(html, false), "");
    }

    #[test]
    fn deep_nesting_ends() {
        let began = std::time::Instant::now();
        assert_eq!(from_html(&"<div>".repeat(1400), false), "");
        assert_eq!(from_html(&format!("{}Hi", "<div>".repeat(200_000)), false).trim(), "Hi");
        let styles: String = (0..400).map(|number| format!("<b x={number}>")).collect();
        assert!(from_html(&format!("<p>{styles}{}", "<p>x".repeat(100_000)), false).starts_with('x'));
        assert!(began.elapsed().as_secs() < 10, "{:?}", began.elapsed());
        assert!(!too_deep(&"<p><br><img src=x><b>a</b><table><tr><td>x</table>".repeat(9000)));
        assert_eq!(cut(&"я".repeat(LONGEST)).len(), LONGEST);
    }

    #[test]
    fn plain_text_keeps_its_lines() {
        assert_eq!(from_text("Hi *you*\nSee <https://www.a.example/x>, ok\n\n\n> # quote"), "Hi \\*you\\*  \nSee [a.example](https://www.a.example/x), ok\n\n> \\# quote");
    }

    const MESSAGE: &[u8] = b"Subject: x\r\nContent-Type: multipart/mixed; boundary=\"m\"\r\n\r\n--m\r\nContent-Type: multipart/related; boundary=\"r\"\r\n\r\n--r\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<META http-equiv=refresh content='0;url=x'><p>Hi</p><img src=\"cid:pic@1\">\r\n--r\r\nContent-Type: image/png\r\nContent-ID: <pic@1>\r\nContent-Transfer-Encoding: base64\r\n\r\nAAEC\r\n--r--\r\n--m\r\nContent-Type: application/pdf; name=\"../a:b.pdf\"\r\nContent-Disposition: attachment\r\nContent-Transfer-Encoding: base64\r\n\r\nQUJD\r\n--m--\r\n";

    #[test]
    fn a_message_is_taken_apart() {
        let body = read(MESSAGE);
        assert_eq!((body.markdown(false).as_str(), body.plain().trim()), ("Hi", "Hi"));
        let files = files(MESSAGE);
        let at = files.iter().position(|file| file.name == "a_b.pdf").expect("the PDF");
        assert_eq!((files[at].kind.as_str(), files[at].bytes, file(MESSAGE, at)), ("pdf", 3, Some(b"ABC".to_vec())));
        assert_eq!(file(MESSAGE, 99), None);
        let page = page(MESSAGE, "a <b> & c").unwrap();
        assert!(page.contains("data:image/png;base64,AAEC") && page.contains("<title>a &lt;b> &amp; c</title>"), "{page}");
        assert!(page.contains("<x-META http-equiv=refresh"), "{page}");
        assert_eq!(super::page(b"Subject: x\r\n\r\ntext", "x"), None);
        // A message that was cut off still shows its beginning.
        assert_eq!(read(&MESSAGE[..260]).markdown(false), "Hi");
        assert_eq!(read(b""), Body::default());
    }

    #[test]
    fn file_names_stay_in_their_folder() {
        for (raw, name) in [("..\\..\\x.exe", "x.exe"), ("/etc/passwd", "passwd"), ("...", "f"), ("", "f"), ("con.txt", "_con.txt"), ("отчёт.pdf", "отчёт.pdf"), ("x\u{202e}gpj.exe", "xgpj.exe")] {
            assert_eq!(file_name(raw, "f"), name, "{raw}");
        }
        assert_eq!(file_name(&"я".repeat(500), "f").chars().count(), 100);
    }
}
