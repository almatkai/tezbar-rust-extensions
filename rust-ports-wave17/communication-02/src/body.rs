//! E-mail text and HTML as Markdown. Both come from strangers: their size and nesting are limited,
//! pictures are never loaded (they tell the sender that the mail was read), and only web and mail
//! addresses become links.
use scraper::{node::Element, Html, Node};
use tezbar_port_kit::ui;

/// Longer HTML is cut. Newsletters stay far below.
const LONGEST: usize = 1024 * 1024;
/// Deeper elements are left out, so a hostile message cannot use up the stack.
const DEEPEST: usize = 120;

/// The HTML if it says anything, otherwise the text.
pub fn markdown(html: &str, text: &str) -> String {
    let shown = if html.trim().is_empty() { String::new() } else { from_html(html) };
    if shown.is_empty() { from_text(text) } else { shown }
}

/// The start of `raw`, cut between two characters.
pub fn cut(raw: &str, longest: usize) -> &str {
    let mut end = raw.len().min(longest);
    while !raw.is_char_boundary(end) {
        end -= 1;
    }
    &raw[..end]
}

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

/// The words of HTML that is not worth a real parser.
fn stripped(html: &str) -> String {
    let mut out = String::new();
    for (index, part) in html.split('<').enumerate() {
        let words = if index == 0 { part } else { part.split_once('>').map_or("", |(_, words)| words) };
        if !words.trim().is_empty() {
            out.push_str(words);
            out.push(' ');
        }
    }
    out.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn from_html(html: &str) -> String {
    let html = cut(html, LONGEST);
    if too_deep(html) {
        return from_text(&stripped(html));
    }
    let document = Html::parse_document(html);
    tidy(&document.tree.root().children().map(|child| convert(child, 0)).collect::<String>())
}

type Leaf<'a> = ego_tree::NodeRef<'a, Node>;

fn hidden(element: &Element) -> bool {
    let style: String = element.attr("style").unwrap_or_default().chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    let folded = style.contains("max-height:0") && style.contains("overflow:hidden");
    folded || ["display:none", "visibility:hidden", "mso-hide:all"].iter().any(|rule| style.contains(rule)) || element.attr("hidden").is_some()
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

fn convert(node: Leaf<'_>, depth: usize) -> String {
    let element = match node.value() {
        Node::Text(text) => return words(text),
        Node::Element(element) => element,
        _ => return String::new(),
    };
    if depth > DEEPEST || hidden(element) {
        return String::new();
    }
    let content = || node.children().map(|child| convert(child, depth + 1)).collect::<String>();
    let one_line = |text: String| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = element.name();
    match name {
        "style" | "script" | "head" | "title" | "noscript" | "iframe" | "object" | "form" | "template" | "svg" | "select" | "textarea" | "button" | "input" | "img" => String::new(),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let text = one_line(content());
            if text.is_empty() { text } else { format!("\n\n{} {text}\n\n", if name <= "h2" { "###" } else { "####" }) }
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
                let text = convert(child, depth + 1);
                if !text.trim().is_empty() {
                    let mark = if name == "ol" { format!("{}. ", items.len() + 1) } else { "- ".into() };
                    items.push(prefixed(&text, &mark, &" ".repeat(mark.len())));
                }
            }
            format!("\n\n{}\n\n", items.join("\n"))
        }
        "td" | "th" => format!("{} ", content()),
        "p" | "div" | "tr" | "table" | "section" | "article" | "header" | "footer" | "main" | "center" | "address" | "dl" | "dd" | "dt" | "figure" | "figcaption" => format!("\n\n{}\n\n", content()),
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
        // A linked picture: its description may say where the link goes.
        let picture = node.descendants().find_map(|leaf| leaf.value().as_element().filter(|element| element.name() == "img"));
        let about = ui::clean_line(picture.and_then(|picture| picture.attr("alt")).unwrap_or_default(), 200);
        if about.is_empty() {
            return String::new();
        }
        label = escape(&about);
    } else if ["http://", "https://", "www."].iter().any(|start| label.starts_with(start)) {
        // The address a link shows is not always the one it leads to.
        label = escape(&place(&url));
    }
    format!("[{label}]({url})")
}

/// Web addresses become links, line breaks stay, and nothing else is Markdown.
pub fn from_text(text: &str) -> String {
    let lines = cut(text, LONGEST).lines().map(|line| {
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
    tidy(&lines.collect::<Vec<_>>().join("  \n"))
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
            ("<a href='https://www.example.com/x'>https://bank.example/1</a>", "[example.com](https://www.example.com/x)"),
            ("<a href='javascript:alert(1)'>click</a>", "click"),
            ("<a href='https://e.example'><img src='https://e.example/l.png' alt='Shop'></a>", "[Shop](https://e.example)"),
            ("<div style='display: none'>preheader</div><p hidden>x</p><p>* # &lt;b&gt;</p>", "\\* \\# \\<b\\>"),
            ("<img src='https://t.example/p.gif'><pre>a\n  b</pre>", "```\na\n  b\n```"),
            ("<table><tr><td>A</td><td>B</td></tr><tr><td>C</td></tr></table>", "A B\n\nC"),
            ("", ""),
        ] {
            assert_eq!(from_html(html).trim(), expected, "{html}");
        }
        assert_eq!((markdown("<p></p>", "plain"), markdown("<p>x</p>", "plain")), ("plain".into(), "x".into()));
    }

    #[test]
    fn deep_nesting_ends() {
        let began = std::time::Instant::now();
        assert_eq!(from_html(&"<div>".repeat(1400)), "");
        assert_eq!(from_html(&format!("{}Hi", "<div>".repeat(200_000))).trim(), "Hi");
        let styles: String = (0..400).map(|number| format!("<b x={number}>")).collect();
        assert!(from_html(&format!("<p>{styles}{}", "<p>x".repeat(100_000))).starts_with('x'));
        assert!(began.elapsed().as_secs() < 10, "{:?}", began.elapsed());
        assert!(!too_deep(&"<p><br><img src=x><b>a</b><table><tr><td>x</table>".repeat(9000)));
        assert_eq!(cut(&"я".repeat(LONGEST), LONGEST).len(), LONGEST);
    }

    #[test]
    fn plain_text_keeps_its_lines() {
        assert_eq!(from_text("Hi *you*\nSee <https://www.a.example/x>, ok\n\n\n> # quote"), "Hi \\*you\\*  \nSee [a.example](https://www.a.example/x), ok\n\n> \\# quote");
        assert!(!from_text("![x](https://t.example/p.gif)").contains("![x]"));
    }
}
