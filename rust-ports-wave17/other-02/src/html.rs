//! Turns the HTML of a page or a message into markdown.
//!
//! One pass over the text that never fails: what it does not understand is shown as text.
use tezbar_port_kit::web;
use url::Url;

/// A page stops here; the views of the app are limited to 2 MB.
const LIMIT: usize = 300_000;
/// A tag longer than this is not a tag.
const TAG: usize = 20_000;

fn find(text: &str, needle: &str, from: usize) -> Option<usize> {
    let (text, needle) = (text.as_bytes(), needle.as_bytes());
    (from..(text.len() + 1).saturating_sub(needle.len())).find(|&at| text[at] == needle[0] && text[at..at + needle.len()].eq_ignore_ascii_case(needle))
}

/// The name, whether it closes, the whole tag and where it ends, for a tag that starts at `at`.
fn tag(html: &str, at: usize) -> Option<(String, bool, &str, usize)> {
    let bytes = html.as_bytes();
    let closes = bytes.get(at + 1) == Some(&b'/');
    let start = at + 1 + usize::from(closes);
    let length = bytes.get(start..)?.iter().take(40).take_while(|b| b.is_ascii_alphanumeric() || **b == b'-').count();
    if length == 0 || !bytes[start].is_ascii_alphabetic() {
        return None;
    }
    let mut quote = None;
    for (index, &byte) in bytes.iter().enumerate().skip(start + length).take(TAG) {
        match quote {
            Some(open) if open == byte => quote = None,
            Some(_) => {}
            None if matches!(byte, b'"' | b'\'') => quote = Some(byte),
            None if byte == b'>' => return Some((html[start..start + length].to_ascii_lowercase(), closes, &html[at..=index], index + 1)),
            None => {}
        }
    }
    None
}

/// The value of an attribute, also one without quotes.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let mut rest = tag.trim_end_matches('>').split_once(|c: char| c.is_ascii_whitespace())?.1;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if rest.is_empty() {
            return None;
        }
        let end = rest.find(|c: char| c.is_ascii_whitespace() || c == '=').unwrap_or(rest.len());
        let (found, after) = rest.split_at(end);
        let after = after.trim_start();
        let Some(value) = after.strip_prefix('=').map(str::trim_start) else {
            if found.eq_ignore_ascii_case(name) {
                return Some(String::new());
            }
            // A name alone, or a stray sign that must not stop the loop.
            rest = if end == 0 { rest.get(1..)? } else { after };
            continue;
        };
        let (value, next) = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => value[1..].split_once(quote).unwrap_or((&value[1..], "")),
            _ => value.split_at(value.find(|c: char| c.is_ascii_whitespace()).unwrap_or(value.len())),
        };
        if found.eq_ignore_ascii_case(name) {
            return Some(decode(value));
        }
        rest = next;
    }
}

/// Replaces entities such as `&amp;` and `&#39;`.
pub fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let name = rest.char_indices().skip(1).take(10).find(|(_, c)| *c == ';').map(|(end, _)| &rest[1..end]);
        let known = name.and_then(|name| {
            if let Some(number) = name.strip_prefix('#') {
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => number.parse().ok()?,
                };
                return char::from_u32(code).filter(|c| !c.is_control() || c.is_whitespace());
            }
            Some(match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                "rsquo" => '’',
                "lsquo" => '‘',
                "ldquo" => '“',
                "rdquo" => '”',
                "laquo" => '«',
                "raquo" => '»',
                "hellip" => '…',
                "ndash" => '–',
                "mdash" => '—',
                "bull" => '•',
                "middot" => '·',
                "copy" => '©',
                "reg" => '®',
                "trade" => '™',
                "deg" => '°',
                "times" => '×',
                "larr" => '←',
                "rarr" => '→',
                _ => return None,
            })
        });
        match (known, name) {
            (Some(c), Some(name)) => {
                out.push(c);
                rest = &rest[name.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// The text without tags, with its spaces and line breaks as they are.
fn strip(html: &str) -> String {
    let mut out = String::new();
    let mut at = 0;
    while let Some(next) = html[at..].find('<').map(|n| at + n) {
        out.push_str(&html[at..next]);
        at = match tag(html, next) {
            Some((name, _, _, end)) => {
                if name == "br" {
                    out.push('\n');
                }
                end
            }
            None => {
                out.push('<');
                next + 1
            }
        };
    }
    out.push_str(&html[at..]);
    decode(&out)
}

/// One line of plain text.
pub fn plain(html: &str) -> String {
    strip(html).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The part of a page between `<main>` and `</main>`, or all of it.
pub fn main_part(html: &str) -> &str {
    let start = find(html, "<main", 0).and_then(|at| tag(html, at)).filter(|(name, ..)| name == "main").map(|(.., end)| end);
    let Some(start) = start else { return html };
    &html[start..find(html, "</main", start).unwrap_or(html.len())]
}

/// Marks that wrap what comes before their end tag.
struct Span {
    /// An address, or "**" or "_".
    link: Option<String>,
    mark: &'static str,
    start: usize,
}

struct Writer {
    out: String,
    base: Option<Url>,
    spans: Vec<Span>,
    /// The next number of an ordered list, or `None` for bullets.
    lists: Vec<Option<u32>>,
    quotes: usize,
    /// The length of the text right after a bullet was written.
    bullet: usize,
    /// Cells so far in the row, while in a table.
    cells: Option<usize>,
    in_cell: bool,
    /// The table still needs the line under its first row.
    headless: bool,
}

/// Signs that would start something in markdown.
fn escape(text: &str, line_start: bool, cell: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for (index, c) in text.chars().enumerate() {
        let special = matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&' | '~') || (cell && c == '|') || (line_start && index == 0 && matches!(c, '#' | '-' | '+' | '='));
        if special {
            out.push('\\');
        }
        if !c.is_control() {
            out.push(c);
        }
    }
    out
}

/// A link target that is safe inside `(…)`.
fn target(url: &str) -> String {
    url.replace('(', "%28").replace(')', "%29")
}

impl Writer {
    fn resolve(&self, address: &str) -> Option<String> {
        let address = address.trim();
        let full = match &self.base {
            Some(base) => base.join(address).ok()?.to_string(),
            None => address.to_owned(),
        };
        web::safe_link(&full)
    }

    fn at_line_start(&self) -> bool {
        self.out.is_empty() || self.out.ends_with('\n')
    }

    /// Writes what a line inside a quote or a list begins with.
    fn begin(&mut self) {
        if self.at_line_start() {
            self.out.push_str(&"> ".repeat(self.quotes));
            self.out.push_str(&"    ".repeat(self.lists.len()));
        }
    }

    /// Ends the line, and the paragraph when `lines` is 2.
    fn gap(&mut self, lines: usize) {
        if self.in_cell {
            if !self.out.ends_with(' ') {
                self.out.push(' ');
            }
            return;
        }
        if self.out.is_empty() || self.bullet == self.out.len() {
            return;
        }
        let kept = self.out.trim_end_matches(' ').len();
        self.out.truncate(kept);
        for span in &mut self.spans {
            span.start = span.start.min(kept);
        }
        let present = self.out.bytes().rev().take_while(|b| *b == b'\n').count();
        self.out.push_str(&"\n".repeat(lines.saturating_sub(present)));
    }

    fn words(&mut self, raw: &str) {
        let decoded = decode(raw);
        let mut words = decoded.split_whitespace().peekable();
        let space = |c: Option<char>| c.is_some_and(char::is_whitespace);
        let quiet = self.at_line_start() || self.bullet == self.out.len() || self.out.ends_with(' ');
        if !quiet && space(decoded.chars().next()) {
            self.out.push(' ');
        }
        while let Some(word) = words.next() {
            let start = self.at_line_start();
            self.begin();
            self.out.push_str(&escape(word, start, self.in_cell));
            if words.peek().is_some() || space(decoded.chars().next_back()) {
                self.out.push(' ');
            }
        }
    }

    fn open(&mut self, link: Option<String>, mark: &'static str) {
        if self.spans.len() < 32 {
            self.begin();
            self.spans.push(Span { link, mark, start: self.out.len() });
        }
    }

    /// Wraps the text since the last span began.
    fn close(&mut self) {
        let Some(span) = self.spans.pop() else { return };
        let inner = self.out.split_off(span.start.min(self.out.len()));
        let body = inner.trim();
        if body.is_empty() || (span.link.is_none() && body.contains("\n\n")) {
            self.out.push_str(&inner);
            return;
        }
        let spaces = |s: &str| match s.matches('\n').count() {
            0 if s.is_empty() => "",
            0 => " ",
            1 => "\n",
            _ => "\n\n",
        };
        self.out.push_str(spaces(&inner[..inner.len() - inner.trim_start().len()]));
        match &span.link {
            Some(url) => {
                // A link is one line in markdown, also around a heading or a box.
                let line = body.split_whitespace().collect::<Vec<_>>().join(" ");
                self.out.push_str(&format!("[{}]({})", line.trim_start_matches('#').trim_start(), target(url)));
            }
            None => self.out.push_str(&format!("{0}{body}{0}", span.mark)),
        }
        self.out.push_str(spaces(&inner[inner.trim_end().len()..]));
    }

    /// Ends marks that were left open when their paragraph ends.
    fn settle(&mut self) {
        while self.spans.last().is_some_and(|span| span.link.is_none()) {
            self.close();
        }
    }

    fn close_link(&mut self) {
        if self.spans.iter().any(|span| span.link.is_some()) {
            self.settle();
            self.close();
        }
    }

    fn block(&mut self, lines: usize) {
        self.settle();
        self.gap(lines);
    }

    fn code(&mut self, html: &str) {
        let code = strip(html);
        let fence = "`".repeat(code.split(|c| c != '`').map(str::len).max().unwrap_or(0) + 1);
        let line = code.split_whitespace().collect::<Vec<_>>().join(" ");
        if !line.is_empty() {
            self.begin();
            let line = if self.in_cell { line.replace('|', "\\|") } else { line };
            let pad = if line.starts_with('`') || line.ends_with('`') { " " } else { "" };
            self.out.push_str(&format!("{fence}{pad}{line}{pad}{fence}"));
        }
    }

    fn listing(&mut self, html: &str) {
        if self.in_cell {
            return self.code(html);
        }
        let code = strip(html);
        let code = code.trim_matches('\n').trim_end();
        if code.is_empty() {
            return;
        }
        let longest = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
        let fence = "`".repeat(longest.max(2) + 1);
        self.block(2);
        for line in std::iter::once(fence.as_str()).chain(code.lines()).chain([fence.as_str()]) {
            self.begin();
            self.out.push_str(line.trim_end_matches('\r'));
            self.out.push('\n');
        }
        self.gap(2);
    }

    fn picture(&mut self, tag: &str) {
        if let Some(url) = attribute(tag, "src").and_then(|src| self.resolve(&src)) {
            let alt = escape(&plain(&attribute(tag, "alt").unwrap_or_default()), false, self.in_cell);
            self.begin();
            self.out.push_str(&format!("![{alt}]({})", target(&url)));
        }
    }

    fn row_ends(&mut self) {
        let Some(cells) = self.cells.filter(|cells| *cells > 0) else { return };
        self.settle();
        self.in_cell = false;
        self.out.push_str(" |\n");
        if std::mem::take(&mut self.headless) {
            self.begin();
            self.out.push_str(&format!("|{}\n", " --- |".repeat(cells)));
        }
        self.cells = Some(0);
    }

    fn element(&mut self, name: &str, closes: bool, tag: &str) {
        match (name, closes) {
            ("a", false) => {
                self.close_link();
                if let Some(url) = attribute(tag, "href").filter(|href| !href.starts_with('#')).and_then(|href| self.resolve(&href)) {
                    self.open(Some(url), "");
                }
            }
            ("a", true) => self.close_link(),
            ("strong" | "b", false) => self.open(None, "**"),
            ("em" | "i", false) => self.open(None, "_"),
            ("strong" | "b", true) if self.spans.last().is_some_and(|span| span.mark == "**") => self.close(),
            ("em" | "i", true) if self.spans.last().is_some_and(|span| span.mark == "_") => self.close(),
            ("br", _) => self.gap(1),
            ("hr", false) if !self.in_cell => {
                self.block(2);
                self.out.push_str("---\n\n");
            }
            ("img", false) => self.picture(tag),
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", false) if !self.in_cell => {
                self.block(2);
                self.begin();
                self.out.push_str(&"#".repeat(usize::from(name.as_bytes()[1] - b'0')));
                self.out.push(' ');
                self.bullet = self.out.len();
            }
            ("ul" | "ol", false) if !self.in_cell && self.lists.len() < 12 => {
                self.block(if self.lists.is_empty() { 2 } else { 1 });
                self.lists.push((name == "ol").then(|| attribute(tag, "start").and_then(|n| n.parse().ok()).unwrap_or(1)));
            }
            ("ul" | "ol", true) if !self.in_cell => {
                self.settle();
                self.lists.pop();
                self.gap(if self.lists.is_empty() { 2 } else { 1 });
            }
            ("li", false) if !self.in_cell => {
                self.block(1);
                let marker = match self.lists.last_mut() {
                    Some(Some(number)) => {
                        *number = number.saturating_add(1);
                        format!("{}. ", *number - 1)
                    }
                    _ => "- ".into(),
                };
                self.out.push_str(&"> ".repeat(self.quotes));
                self.out.push_str(&"    ".repeat(self.lists.len().saturating_sub(1)));
                self.out.push_str(&marker);
                self.bullet = self.out.len();
            }
            ("blockquote", _) if !self.in_cell => {
                self.block(2);
                self.quotes = if closes { self.quotes.saturating_sub(1) } else { (self.quotes + 1).min(8) };
            }
            ("table", false) if self.cells.is_none() => {
                self.block(2);
                (self.cells, self.headless) = (Some(0), true);
            }
            ("table", true) => {
                self.row_ends();
                self.cells = None;
                self.gap(2);
            }
            ("tr", _) if self.cells.is_some() => self.row_ends(),
            ("td" | "th", false) if self.cells.is_some() => {
                self.settle();
                if self.in_cell {
                    self.out.push(' ');
                }
                self.begin();
                self.out.push_str("| ");
                self.in_cell = true;
                self.cells = self.cells.map(|cells| cells + 1);
            }
            ("p" | "div" | "section" | "article" | "header" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "figure" | "figcaption" | "details" | "summary" | "dl" | "dt" | "dd", _) => {
                // Inside a list, loose paragraphs would make every entry tall.
                self.block(if self.lists.is_empty() || name == "p" { 2 } else { 1 });
            }
            ("li", true) => self.block(1),
            _ => {}
        }
    }
}

/// Where the element ends that opened before `from`, counting elements of the same name in it.
fn end_of(html: &str, name: &str, from: usize) -> Option<(usize, usize)> {
    let (mut depth, mut at) = (1, from);
    while let Some(next) = find(html, "<", at) {
        at = next + 1;
        let is = |rest: Option<&[u8]>| rest.is_some_and(|b| b.len() > name.len() && b[..name.len()].eq_ignore_ascii_case(name.as_bytes()) && !b[name.len()].is_ascii_alphanumeric());
        let bytes = html.as_bytes();
        if bytes.get(at) == Some(&b'/') && is(bytes.get(at + 1..)) {
            depth -= 1;
            if depth == 0 {
                return Some((next, find(html, ">", at).map_or(html.len(), |end| end + 1)));
            }
        } else if is(bytes.get(at..)) {
            depth += 1;
        }
    }
    None
}

/// Markdown for `html`. Addresses are completed with `base`, and the elements in `drop` are left out.
pub fn markdown(html: &str, base: &str, drop: &[&str]) -> String {
    let mut writer = Writer {
        out: String::new(),
        base: Url::parse(base).ok(),
        spans: vec![],
        lists: vec![],
        quotes: 0,
        bullet: usize::MAX,
        cells: None,
        in_cell: false,
        headless: false,
    };
    // Elements without an end tag. They are looked for once.
    let mut endless: Vec<String> = vec![];
    let mut at = 0;
    while at < html.len() && writer.out.len() < LIMIT {
        let next = html[at..].find('<').map_or(html.len(), |n| at + n);
        if next > at {
            writer.words(&html[at..next]);
        }
        if next == html.len() {
            break;
        }
        if html[next..].starts_with("<!--") {
            at = html[next..].find("-->").map_or(html.len(), |n| next + n + 3);
            continue;
        }
        if html[next..].starts_with("<!") || html[next..].starts_with("<?") {
            at = html[next..].find('>').map_or(html.len(), |n| next + n + 1);
            continue;
        }
        let Some((name, closes, whole, end)) = tag(html, next) else {
            writer.words("<");
            at = next + 1;
            continue;
        };
        at = end;
        let hidden = matches!(name.as_str(), "script" | "style" | "svg" | "head" | "template" | "noscript") || drop.contains(&name.as_str());
        if !closes && !whole.ends_with("/>") && (hidden || matches!(name.as_str(), "pre" | "code" | "iframe")) && !endless.contains(&name) {
            if let Some((stop, after)) = end_of(html, &name, end) {
                match name.as_str() {
                    _ if hidden => {}
                    "pre" => writer.listing(&html[end..stop]),
                    "code" => writer.code(&html[end..stop]),
                    _ => {
                        if let Some(url) = attribute(whole, "src").and_then(|src| writer.resolve(&src)) {
                            let title = attribute(whole, "title").filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "Open embed".into());
                            writer.block(2);
                            writer.begin();
                            writer.out.push_str(&format!("▶ [{}]({})", escape(&plain(&title), false, false), target(&url)));
                            writer.gap(2);
                        }
                    }
                }
                at = after;
                continue;
            }
            endless.push(name.clone());
        }
        if !hidden {
            writer.element(&name, closes, whole);
        }
    }
    writer.close_link();
    writer.settle();
    writer.out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md(html: &str) -> String {
        markdown(html, "https://a.example/docs/page/", &["nav", "h1"])
    }

    #[test]
    fn text_links_and_marks() {
        assert_eq!(md("<p>Привет, <b> мир </b>👋 &amp; <i>you</i>!</p><p>Two</p>"), "Привет, **мир** 👋 \\& _you_!\n\nTwo");
        assert_eq!(md("<a href=../other/>see <b>it</b></a>"), "[see **it**](https://a.example/docs/other/)");
        assert_eq!(md("<a href='javascript:alert(1)'>x</a> <a href=\"/w_(b)\">w</a>"), "x [w](https://a.example/w_%28b%29)");
        assert_eq!(md("<a href=/a>one<a href=/b>two</a>"), "[one](https://a.example/a)[two](https://a.example/b)");
        assert_eq!(md("<a href=/a><h3>Box</h3><p>text</p></a>"), "[Box text](https://a.example/a)");
    }

    #[test]
    fn blocks() {
        assert_eq!(md("<nav><nav>x</nav>menu</nav><h1>T</h1><h2 id=a>Head</h2>text<br>more"), "## Head\n\ntext\nmore");
        assert_eq!(md("<ul><li><p>one</p><li>two<ol start=3><li>a</li><li>b</li></ol></li></ul>end"), "- one\n\n- two\n    3. a\n    4. b\n\nend");
        assert_eq!(md("<pre><code class=x>let a = 1 &lt; 2;\n  b```</code></pre>"), "````\nlet a = 1 < 2;\n  b```\n````");
        assert_eq!(md("Use <code>a|b</code>"), "Use `a|b`");
        assert_eq!(md("<blockquote><p>q</p></blockquote>x"), "> q\n\nx");
        assert_eq!(md("<table><tr><th>A<th>B|C</tr><tr><td><p>1</p></td><td>2</td></tr></table>"), "| A | B\\|C |\n| --- | --- |\n| 1  | 2 |");
    }

    #[test]
    fn media() {
        assert_eq!(md("<img src=/i.png alt='A &quot;b&quot;'><img src=data:x>"), "![A \"b\"](https://a.example/i.png)");
        assert_eq!(md("<iframe src=\"https://s.example/x\" title=Demo>no</iframe>"), "▶ [Demo](https://s.example/x)");
    }

    #[test]
    fn signs_are_not_markdown() {
        assert_eq!(md("<p># no *stars* [x](y) &lt;b&gt;</p>"), "\\# no \\*stars\\* \\[x\\](y) \\<b\\>");
    }

    #[test]
    fn broken_input_is_survived() {
        for html in ["", "<", "<a", "<a href=\"x", "</", "a < b", "&#x110000;&#0;&nope;&", "<p", "<!--", "<!x", "<td>x", "</table></ul></a></b>", "<li>x</li></li>", "<pre>x", "<img>", "<a =x href>y</a>", "<ü>ß"] {
            let _ = md(html);
        }
        assert_eq!(md("a < b"), "a \\< b");
        assert_eq!(md("<script>if (a<b) x</script>ok<svg><path/></svg>"), "ok");
        assert_eq!(md("я <b><br>ю</b>"), "я\n**ю**");
        let deep ="<b><ul><li><blockquote><table><tr><td>".repeat(3000) + &"</b>".repeat(3000);
        let _ = md(&deep);
        let long = "<p>слово <a href=/x>link</a></p>".repeat(60_000);
        assert!(md(&long).len() < LIMIT + 1000);
        let open = "<nav>".repeat(50_000);
        let _ = markdown(&open, "", &["nav"]);
    }

    #[test]
    fn the_main_part_is_found() {
        assert_eq!(main_part("<body><MAIN class=a>x</main>y"), "x");
        assert_eq!(main_part("<b>x"), "<b>x");
        assert_eq!(plain("a <em>b</em>\n c&nbsp;&#39;d&#x27;"), "a b c 'd'");
        assert_eq!(attribute("<a data-x title='a > b' HREF=/q?a=1>", "href").as_deref(), Some("/q?a=1"));
    }
}
