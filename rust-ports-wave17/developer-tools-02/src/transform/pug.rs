//! Pug to HTML. A template is code, so it is turned into a JavaScript function, which the embedded
//! engine runs without any variables from outside, files or network.
use crate::js;
use serde_json::json;

const DEEPEST: usize = 100;

/// What the generated code uses: `$o` writes, `$e` escapes, `$a` writes attributes.
const HEAD: &str = r##"(input) => {
let $out = "", $terse = false;
const $mixins = {};
const $o = (t) => { $out += t; };
const $s = (v) => v === null || v === undefined ? "" : String(v);
const $e = (v) => $s(v).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
const $classes = (v) => Array.isArray(v) ? v.map($classes).filter(Boolean).join(" ")
  : v && typeof v === "object" ? Object.keys(v).filter((k) => v[k]).join(" ") : $s(v);
const $styles = (v) => v && typeof v === "object" ? Object.keys(v).map((k) => k + ":" + v[k] + ";").join("") : $s(v);
const $a = (list) => {
  const all = new Map(), names = [];
  for (const [name, value, escape] of list) {
    if (name === "class") { const c = $classes(value); if (c) names.push(escape ? $e(c) : c); if (!all.has("class")) all.set("class", ""); }
    else all.set(name, [name === "style" ? $styles(value) : value, escape]);
  }
  for (const [name, entry] of all) {
    if (name === "class") { if (names.length) $o(' class="' + names.join(" ") + '"'); continue; }
    let [value, escape] = entry;
    if (value === false || value === null || value === undefined) continue;
    if (value === true) { $o($terse ? " " + name : " " + name + '="' + name + '"'); continue; }
    if (typeof value === "object") value = typeof value.toJSON === "function" ? value.toJSON() : JSON.stringify(value);
    $o(" " + name + '="' + (escape ? $e(value) : $s(value)) + '"');
  }
};
const $each = (list, work) => {
  let any = false;
  const array = list && typeof list.length === "number" || list && typeof list[Symbol.iterator] === "function" ? Array.from(list) : null;
  if (array) array.forEach((v, i) => { any = true; work(v, i); });
  else for (const k of Object.keys(list || {})) { any = true; work(list[k], k); }
  return any;
};
const $open = (name) => { $o("<" + name); };
const $end = (name, own) => {
  const empty = own || /^(area|base|br|col|embed|hr|img|input|link|meta|param|source|track|wbr)$/i.test(name);
  $o(empty && !$terse ? "/>" : ">");
  return !empty;
};
"##;

pub fn to_html(input: &str) -> Result<String, String> {
    let mut lines = vec![];
    for (at, line) in input.trim_start_matches('\u{feff}').lines().enumerate() {
        let body = line.trim_start_matches([' ', '\t']);
        // A tab counts as one step, as in Pug: mixing tabs and spaces is the author's mistake.
        lines.push(Line { indent: line.len() - body.len(), text: body.trim_end_matches('\r'), raw: line, number: at + 1 });
    }
    if lines.iter().all(|line| line.text.trim().is_empty()) {
        return Err("There is no Pug to read".into());
    }
    let mut writer = Writer { lines, at: 0, out: HEAD.to_owned(), depth: 0 };
    writer.block(None)?;
    writer.out.push_str("return $out;\n}");
    let html = js::call(&writer.out, &json!(null)).map_err(|reason| format!("The code in this Pug failed: {reason}"))?;
    Ok(html.as_str().unwrap_or_default().to_owned())
}

#[derive(Clone, Copy)]
struct Line<'a> {
    indent: usize,
    text: &'a str,
    raw: &'a str,
    number: usize,
}

struct Writer<'a> {
    lines: Vec<Line<'a>>,
    at: usize,
    out: String,
    depth: usize,
}

fn quoted(text: &str) -> String {
    // The generated code is a program: these two would end a line in it.
    json!(text).to_string().replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
}

/// The end of a bracket or of the quotes that begin at `start`, both included.
fn closed(text: &str, start: usize) -> Option<usize> {
    let (mut open, mut quote, mut escaped) = (vec![], None, false);
    for (at, c) in text.get(start..)?.char_indices() {
        match (quote, c) {
            (Some(mark), _) => {
                if !escaped && c == mark {
                    quote = None;
                }
                escaped = !escaped && c == '\\';
            }
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '(') => open.push(')'),
            (None, '[') => open.push(']'),
            (None, '{') => open.push('}'),
            (None, ')' | ']' | '}') if open.pop() != Some(c) => return None,
            _ => {}
        }
        if quote.is_none() && open.is_empty() {
            return Some(start + at + c.len_utf8());
        }
    }
    None
}

fn name_end(text: &str, extra: &str) -> usize {
    text.find(|c: char| !(c.is_alphanumeric() || extra.contains(c))).unwrap_or(text.len())
}

struct Attribute {
    name: String,
    value: String,
    escape: bool,
}

/// The inside of `(…)`: values are JavaScript, so a space ends one only where it could end.
fn attributes(text: &str) -> Result<Vec<Attribute>, String> {
    let mut list = vec![];
    let mut rest = text.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
    while !rest.is_empty() {
        let (name, after) = if rest.starts_with(['"', '\'']) {
            let end = closed(rest, 0).ok_or("a quoted attribute name is not closed")?;
            (&rest[1..end - 1], &rest[end..])
        } else {
            let end = rest.find(|c: char| c.is_whitespace() || c == ',' || c == '=' || (c == '!' && rest.contains("!="))).unwrap_or(rest.len());
            (&rest[..end], &rest[end..])
        };
        if name.is_empty() {
            return Err("an attribute has no name".into());
        }
        let trimmed = after.trim_start();
        let (escape, value) = match (trimmed.strip_prefix("!="), trimmed.strip_prefix('=')) {
            (Some(value), _) => (false, Some(value)),
            (_, Some(value)) => (true, Some(value)),
            _ => (true, None),
        };
        let (value, after) = match value {
            Some(value) => {
                let end = value_end(value)?;
                (value[..end].trim().to_owned(), &value[end..])
            }
            None => ("true".to_owned(), after),
        };
        if value.is_empty() {
            return Err(format!("the attribute {name} has no value"));
        }
        list.push(Attribute { name: name.to_owned(), value, escape });
        rest = after.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
    }
    Ok(list)
}

fn value_end(text: &str) -> Result<usize, String> {
    let joins = |c: char, ternary: bool| "+*/%=<>&|?^-".contains(c) || (c == ':' && ternary);
    // `:href` may be the next attribute, so a colon belongs to a value only after a `?`.
    let mut ternary = false;
    let mut at = text.len() - text.trim_start().len();
    while let Some(c) = text[at..].chars().next() {
        if matches!(c, '"' | '\'' | '`' | '(' | '[' | '{') {
            at = closed(text, at).ok_or("a bracket or a quote is not closed")?;
        } else if c == ',' {
            return Ok(at);
        } else if c.is_whitespace() {
            let next = text[at..].trim_start();
            let word = ["in ", "instanceof ", "typeof ", "new "].iter().any(|word| next.starts_with(word));
            let before = text[..at].trim_end();
            let goes_on = next.starts_with(|c: char| joins(c, ternary)) || before.ends_with(|c: char| joins(c, ternary) || c == '!') || word || before.ends_with(" new");
            if !goes_on || next.is_empty() {
                return Ok(at);
            }
            at = text.len() - next.len();
        } else {
            ternary |= c == '?';
            at += c.len_utf8();
        }
    }
    Ok(text.len())
}

impl<'a> Writer<'a> {
    fn fail<T>(&self, message: &str) -> Result<T, String> {
        let line = self.lines.get(self.at.saturating_sub(1)).map_or(1, |line| line.number);
        Err(format!("Invalid Pug, line {line}: {message}"))
    }

    fn write(&mut self, code: &str) {
        self.out.push_str(code);
        self.out.push('\n');
    }

    fn put(&mut self, text: &str) {
        self.write(&format!("$o({});", quoted(text)));
    }

    /// The next line that is not empty, if it stands deeper than `parent`.
    fn deeper(&mut self, parent: Option<usize>) -> Option<Line<'a>> {
        while self.lines.get(self.at).is_some_and(|line| line.text.trim().is_empty()) {
            self.at += 1;
        }
        self.lines.get(self.at).copied().filter(|line| parent.is_none_or(|parent| line.indent > parent))
    }

    /// All nodes below a line.
    fn block(&mut self, parent: Option<usize>) -> Result<(), String> {
        self.depth += 1;
        if self.depth > DEEPEST {
            return self.fail("it is nested too deeply");
        }
        let Some(first) = self.deeper(parent) else {
            self.depth -= 1;
            return Ok(());
        };
        let mut text_before = false;
        while let Some(line) = self.deeper(parent) {
            if line.indent != first.indent {
                self.at += 1;
                return self.fail("this line is not indented like the lines around it");
            }
            self.at += 1;
            let text = line.text.starts_with(['|', '<']);
            if text && text_before {
                self.put("\n");
            }
            text_before = text;
            self.node(line.text, line.indent)?;
        }
        self.depth -= 1;
        Ok(())
    }

    /// The raw lines below a line, with their common indent removed.
    fn raw_block(&mut self, parent: usize) -> Vec<String> {
        let mut lines = vec![];
        while let Some(line) = self.lines.get(self.at).copied() {
            if !line.text.trim().is_empty() && line.indent <= parent {
                break;
            }
            lines.push(line);
            self.at += 1;
        }
        while lines.last().is_some_and(|line| line.text.trim().is_empty()) {
            lines.pop();
        }
        let filled = lines.iter().filter(|line| !line.text.trim().is_empty());
        let indent = filled.map(|line| line.indent).min().unwrap_or_default();
        lines.iter().map(|line| line.raw.get(indent..).unwrap_or_default().to_owned()).collect()
    }

    /// Braces around the nodes below a line.
    fn body(&mut self, indent: usize) -> Result<(), String> {
        self.write("{");
        self.block(Some(indent))?;
        self.write("}");
        Ok(())
    }

    fn node(&mut self, text: &'a str, indent: usize) -> Result<(), String> {
        let word = &text[..name_end(text, "-")];
        let after = text[word.len()..].trim();
        let spaced = text.len() == word.len() || text[word.len()..].starts_with([' ', '\t', '(']);
        if let Some(comment) = text.strip_prefix("//") {
            let below = self.raw_block(indent);
            if comment.starts_with('-') {
                return Ok(());
            }
            let mut all = vec![comment.to_owned()];
            all.extend(below);
            self.put(&format!("<!--{}-->", all.join("\n").replace("--", "- -")));
            return Ok(());
        }
        if let Some(rest) = text.strip_prefix('|') {
            return self.text(rest.strip_prefix(' ').unwrap_or(rest));
        }
        if text.starts_with('<') {
            self.text(text)?;
            return self.block(Some(indent));
        }
        if let Some(code) = text.strip_prefix("!=") {
            self.write(&format!("$o($s({}));", code.trim()));
            return self.block(Some(indent));
        }
        if let Some(code) = text.strip_prefix('=') {
            self.write(&format!("$o($e({}));", code.trim()));
            return self.block(Some(indent));
        }
        if let Some(code) = text.strip_prefix('-') {
            if code.trim().is_empty() {
                let code = self.raw_block(indent).join("\n");
                self.write(&code);
                return Ok(());
            }
            self.write(code.trim());
            if self.deeper(Some(indent)).is_some() { self.body(indent)? } else { self.write(";") }
            return Ok(());
        }
        if let Some(mixin) = text.strip_prefix('+') {
            return self.call(mixin, indent);
        }
        if text.starts_with(':') {
            return self.fail("filters are not supported");
        }
        match word {
            "doctype" if spaced => {
                let kind = if after.is_empty() { "html" } else { after };
                if kind.eq_ignore_ascii_case("html") {
                    self.write("$terse = true;");
                }
                self.put(&if kind.eq_ignore_ascii_case("xml") {
                    "<?xml version=\"1.0\" encoding=\"utf-8\" ?>".to_owned()
                } else {
                    format!("<!DOCTYPE {kind}>")
                });
                Ok(())
            }
            "include" | "extends" if spaced => self.fail("other files cannot be included"),
            "if" | "while" if spaced && !after.is_empty() => {
                self.write(&format!("{word} ({after})"));
                self.body(indent)
            }
            "unless" if spaced => {
                self.write(&format!("if (!({after}))"));
                self.body(indent)
            }
            "else" if spaced => {
                match after.strip_prefix("if ") {
                    Some(test) => self.write(&format!("else if ({test})")),
                    None => self.write("else"),
                }
                self.body(indent)
            }
            "each" | "for" if spaced && after.contains(" in ") => {
                let (names, list) = after.split_once(" in ").unwrap_or_default();
                self.write(&format!("if ($each({list}, ({names}) =>"));
                self.body(indent)?;
                self.write(")) {}");
                Ok(())
            }
            "case" if spaced => {
                self.write(&format!("switch ({after})"));
                self.body(indent)
            }
            "when" | "default" if spaced || text.starts_with("default:") => self.when(text, word, indent),
            "mixin" if spaced => {
                let end = name_end(after, "-_");
                let (name, rest) = after.split_at(end);
                let arguments = rest.trim();
                let arguments = if arguments.is_empty() { "()" } else { arguments };
                self.write(&format!("$mixins[{}] = function {arguments} {{ const {{ block, attributes }} = this;", quoted(name)));
                self.block(Some(indent))?;
                self.write("};");
                Ok(())
            }
            "block" if spaced && after.is_empty() => {
                self.write("if (typeof block === \"function\") block();");
                Ok(())
            }
            "block" if spaced => {
                // A named block of a template that nothing extends shows its own content.
                self.block(Some(indent))
            }
            _ => self.tag(text, indent),
        }
    }

    /// A branch of `case`, with its nodes below it or behind a colon.
    fn when(&mut self, text: &'a str, word: &str, indent: usize) -> Result<(), String> {
        let rest = text[word.len()..].trim_start();
        let mut at = 0;
        // The colon must stand outside of quotes and brackets.
        while let Some(c) = rest[at..].chars().next().filter(|c| *c != ':') {
            at = if "\"'`([{".contains(c) { closed(rest, at).unwrap_or(rest.len()) } else { at + c.len_utf8() };
        }
        let (value, inline) = rest.split_at(at);
        self.write(&if word == "when" { format!("case ({}):", value.trim()) } else { "default:".into() });
        let inline = inline.trim_start_matches(':').trim();
        if !inline.is_empty() {
            self.write("{");
            self.node(inline, indent)?;
            self.write("break; }");
        } else if self.deeper(Some(indent)).is_some() {
            self.body(indent)?;
            self.write("break;");
        }
        Ok(())
    }

    /// `+name(arguments)(attributes)`.
    fn call(&mut self, text: &'a str, indent: usize) -> Result<(), String> {
        let (name, mut rest) = text.split_at(name_end(text, "-_"));
        let mut parts = vec![];
        while rest.starts_with('(') {
            let Some(end) = closed(rest, 0) else { return self.fail("a bracket is not closed") };
            parts.push(&rest[1..end - 1]);
            rest = &rest[end..];
        }
        let named = |part: &str| crate::shared::rx!(r"^\s*[\w:-]+\s*!?=[^=]").is_match(part);
        let (arguments, own) = match parts[..] {
            [] => ("", ""),
            [one] if named(one) => ("", one),
            [one] => (one, ""),
            [one, two, ..] => (one, two),
        };
        let own = match attributes(own) {
            Ok(list) => list.iter().map(|one| format!("[{}]: {}", quoted(&one.name), one.value)).collect::<Vec<_>>().join(", "),
            Err(reason) => return self.fail(&reason),
        };
        let quoted_name = quoted(name);
        self.write(&format!("if (!$mixins[{quoted_name}]) throw new Error(\"there is no mixin \" + {quoted_name});"));
        let below = !rest.trim().is_empty() || self.deeper(Some(indent)).is_some();
        self.write(&format!("$mixins[{quoted_name}].call({{ attributes: {{{own}}}, block: {}", if below { "() => {" } else { "null" }));
        if !rest.trim().is_empty() {
            self.text(rest.trim_start())?;
        }
        self.block(Some(indent))?;
        if below {
            self.write("}");
        }
        self.write(&format!("}}{}{arguments});", if arguments.trim().is_empty() { "" } else { ", " }));
        Ok(())
    }

    fn tag(&mut self, text: &'a str, indent: usize) -> Result<(), String> {
        // Attributes may go on over several lines.
        let mut whole = text.to_owned();
        let open = crate::shared::rx!(r"^(?:[\w:#.-]+(?:\([^()]*\))?:\s+)*[\w:#.-]*\(").find(text).map(|found| found.end() - 1);
        if let Some(open) = open {
            while closed(&whole, open).is_none() {
                let Some(line) = self.lines.get(self.at) else { return self.fail("a bracket is not closed") };
                whole.push('\n');
                whole.push_str(line.text);
                self.at += 1;
            }
        }
        let rest = self.element(&whole)?;
        self.element_rest(&whole[whole.len() - rest..], indent)
    }

    /// Writes `<name attributes>` and returns how many bytes of the text are left.
    fn element(&mut self, text: &str) -> Result<usize, String> {
        let mut rest = text;
        let mut size = name_end(rest, "-_:");
        while rest[..size].ends_with(':') {
            size -= 1;
        }
        let name = if size == 0 { "div" } else { &rest[..size] };
        rest = &rest[size..];
        let mut list: Vec<String> = vec![];
        if size == 0 && !rest.starts_with(['#', '.']) {
            return self.fail("this is not a tag");
        }
        loop {
            if let Some(after) = rest.strip_prefix('#').filter(|after| name_end(after, "-_") > 0) {
                let end = name_end(after, "-_");
                list.push(format!("[\"id\", {}, true]", quoted(&after[..end])));
                rest = &after[end..];
            } else if let Some(after) = rest.strip_prefix('.').filter(|after| name_end(after, "-_") > 0) {
                let end = name_end(after, "-_");
                list.push(format!("[\"class\", {}, true]", quoted(&after[..end])));
                rest = &after[end..];
            } else if rest.starts_with('(') {
                let Some(end) = closed(rest, 0) else { return self.fail("a bracket is not closed") };
                let own = match attributes(&rest[1..end - 1]) {
                    Ok(own) => own,
                    Err(reason) => return self.fail(&reason),
                };
                list.extend(own.iter().map(|one| format!("[{}, ({}), {}]", quoted(&one.name), one.value, one.escape)));
                rest = &rest[end..];
            } else if let Some(after) = rest.strip_prefix("&attributes") {
                let Some(end) = closed(after, 0).filter(|_| after.starts_with('(')) else { return self.fail("&attributes needs a value in brackets") };
                list.push(format!("...Object.entries({}).map(([k, v]) => [k, v, true])", &after[1..end - 1]));
                rest = &after[end..];
            } else {
                break;
            }
        }
        let own = rest.strip_prefix('/').is_some();
        self.write(&format!("$open({}); $a([{}]); if ($end({}, {own})) {{", quoted(name), list.join(", "), quoted(name)));
        // What follows writes the inside; `element_rest` or `interpolated` writes the closing tag.
        self.closing(name);
        Ok(rest.len() - usize::from(own))
    }

    /// Remembers the closing tag as a variable of the generated block.
    fn closing(&mut self, name: &str) {
        self.write(&format!("const $closing = {};", quoted(&format!("</{name}>"))));
    }

    fn element_rest(&mut self, rest: &str, indent: usize) -> Result<(), String> {
        if let Some(code) = rest.strip_prefix("!=") {
            self.write(&format!("$o($s({}));", code.trim()));
            self.block(Some(indent))?;
        } else if let Some(code) = rest.strip_prefix('=') {
            self.write(&format!("$o($e({}));", code.trim()));
            self.block(Some(indent))?;
        } else if let Some(nested) = rest.strip_prefix(':') {
            let nested = nested.trim().to_owned();
            if nested.is_empty() {
                return self.fail("a tag has to follow the colon");
            }
            let left = self.element(&nested)?;
            self.element_rest(&nested[nested.len() - left..], indent)?;
        } else if rest.trim_end() == "." {
            let text = self.raw_block(indent).join("\n");
            self.text(&text)?;
        } else if rest.is_empty() || rest.starts_with([' ', '\t']) {
            self.text(rest.get(1..).unwrap_or_default())?;
            self.block(Some(indent))?;
        } else {
            return self.fail("this cannot follow a tag");
        }
        self.write("$o($closing); }");
        Ok(())
    }

    /// Text with `#{…}`, `!{…}` and `#[…]` in it.
    fn text(&mut self, text: &str) -> Result<(), String> {
        let mut plain = String::new();
        let mut rest = text;
        while let Some(at) = rest.find(['#', '!', '\\']) {
            plain.push_str(&rest[..at]);
            rest = &rest[at..];
            let escaped = rest.starts_with("\\#{") || rest.starts_with("\\!{") || rest.starts_with("\\#[");
            if escaped {
                plain.push_str(&rest[1..3]);
                rest = &rest[3..];
                continue;
            }
            let found = if rest.starts_with("#{") || rest.starts_with("!{") || rest.starts_with("#[") { closed(rest, 1) } else { None };
            let Some(end) = found else {
                plain.push_str(&rest[..1]);
                rest = &rest[1..];
                continue;
            };
            self.put(&std::mem::take(&mut plain));
            let inside = &rest[2..end - 1];
            if rest.starts_with("#[") {
                self.depth += 1;
                if self.depth > DEEPEST {
                    return self.fail("it is nested too deeply");
                }
                let left = self.element(inside)?;
                let tail = &inside[inside.len() - left..];
                match (tail.strip_prefix("!="), tail.strip_prefix('=')) {
                    (Some(code), _) => self.write(&format!("$o($s({}));", code.trim())),
                    (_, Some(code)) => self.write(&format!("$o($e({}));", code.trim())),
                    _ => self.text(tail.get(1..).unwrap_or_default())?,
                }
                self.write("$o($closing); }");
                self.depth -= 1;
            } else {
                let kind = if rest.starts_with('#') { "$e" } else { "$s" };
                self.write(&format!("$o({kind}({inside}));"));
            }
            rest = &rest[end..];
        }
        plain.push_str(rest);
        if !plain.is_empty() {
            self.put(&plain);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::to_html;

    #[test]
    fn tags_text_and_attributes() {
        for (pug, html) in [
            ("p Hello", "<p>Hello</p>"),
            ("#main.a.b(class=\"c\" data-x='1', hidden) x", "<div id=\"main\" class=\"a b c\" data-x=\"1\" hidden=\"hidden\">x</div>"),
            ("doctype html\ninput(type=\"checkbox\" checked)\nbr", "<!DOCTYPE html><input type=\"checkbox\" checked><br>"),
            ("img(src=\"a.png\")\nfoo/", "<img src=\"a.png\"/><foo/>"),
            ("ul\n  li: a(href=\"/ц?a=1&b\") Один\n\n  li\n    | two\n    | lines", "<ul><li><a href=\"/ц?a=1&amp;b\">Один</a></li><li>two\nlines</li></ul>"),
            ("a(\n  href='x'\n  title=\"y z\"\n) t", "<a href=\"x\" title=\"y z\">t</a>"),
            ("p.\n  one <b>x</b>\n    two\n\n  👋\nhr", "<p>one <b>x</b>\n  two\n\n👋</p><hr/>"),
            ("p a #[b.c(x=1) d] #{1 + 1} \\#{no} !{'<i>'} #{'<'}", "<p>a <b class=\"c\" x=\"1\">d</b> 2 #{no} <i> &lt;</p>"),
            ("// note\n//- secret\n   more\np= 'a' + \"<\"\np!= '<b>'", "<!-- note--><p>a&lt;</p><p><b></p>"),
            ("div(style={color: 'red', top: 0} class=['a', 'b'] class={c: true, d: false} off=false)", "<div style=\"color:red;top:0;\" class=\"a b c\"></div>"),
            ("a.sm:x y", "<a class=\"sm\"><x>y</x></a>"),
            ("<b>raw</b>\n<i>x</i>", "<b>raw</b>\n<i>x</i>"),
            ("a(href='x' + 'y' title = 1 ? 'q' : 'w')", "<a href=\"xy\" title=\"q\"></a>"),
        ] {
            assert_eq!(to_html(pug).as_deref(), Ok(html), "{pug}");
        }
    }

    #[test]
    fn code() {
        for (pug, html) in [
            ("- const list = ['a', 'б']\neach x, i in list\n  p #{i}: #{x}\nelse\n  p none", "<p>0: a</p><p>1: б</p>"),
            ("each x in []\n  p= x\nelse\n  p none", "<p>none</p>"),
            ("each v, k in {a: 1}\n  | #{k}=#{v}", "a=1"),
            ("if 1 > 2\n  a\nelse if 1\n  b\nelse\n  i", "<b></b>"),
            ("unless false\n  b", "<b></b>"),
            ("- for (let n = 0; n < 2; n++)\n  i= n", "<i>0</i><i>1</i>"),
            ("case 2\n  when 1\n  when 2\n    b two\n  default: i other", "<b>two</b>"),
            ("mixin card(title, n = 3)\n  .card(class=attributes.class)\n    h1= title + n\n    block\n+card('T')(class=\"x\")\n  p in\n+card(\"U\", 1)", "<div class=\"card x\"><h1>T3</h1><p>in</p></div><div class=\"card\"><h1>U1</h1></div>"),
        ] {
            assert_eq!(to_html(pug).as_deref(), Ok(html), "{pug}");
        }
    }

    #[test]
    fn mistakes_are_explained() {
        for (pug, reason) in [
            ("", "no Pug"),
            ("p\n  include x.pug", "line 2: other files"),
            ("a(href=\"x", "line 1: a bracket"),
            ("p\n    a\n  b", "line 3: this line"),
            (":markdown-it\n  x", "filters"),
            ("p= missing", "missing"),
            ("+nothing", "nothing"),
            ("- while (true) {}", "too long"),
            ("p= (", "failed"),
        ] {
            let error = to_html(pug).unwrap_err();
            assert!(error.contains(reason), "{pug}: {error}");
        }
        let deep: String = (0..300).map(|at| format!("{}a\n", " ".repeat(at))).collect();
        assert!(to_html(&deep).unwrap_err().contains("deeply"));
    }
}
