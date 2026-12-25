//! HTML written as JSX and as Pug.
use super::json::quoted;
use ego_tree::NodeRef;
use scraper::{Html, Node};

const DEEPEST: usize = 400;
const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];

/// Whether the text is a whole page and not a part of one.
fn whole(input: &str) -> bool {
    let start = input.trim_start().get(..9).unwrap_or(input.trim_start()).to_ascii_lowercase();
    start.starts_with("<!doctype") || start.starts_with("<html")
}

/// The nodes that were written, without the frame the reader adds around a part of a page.
fn nodes(page: &Html, whole: bool) -> Vec<NodeRef<'_, Node>> {
    let root = page.tree.root();
    if whole {
        return root.children().collect();
    }
    let mut out = vec![];
    for child in root.children() {
        match child.value() {
            Node::Element(element) if element.name() == "html" => out.extend(child.children()),
            _ => out.push(child),
        }
    }
    out
}

fn read(input: &str) -> Result<(Html, bool), String> {
    if input.trim().is_empty() {
        return Err("There is no HTML to read".into());
    }
    let whole = whole(input);
    Ok((if whole { Html::parse_document(input) } else { Html::parse_fragment(input) }, whole))
}

/// `(name, value)` with the prefix an XML name had.
fn attributes(element: &scraper::node::Element) -> impl Iterator<Item = (String, &str)> {
    element.attrs.iter().map(|(name, value)| {
        let prefix = name.prefix.as_ref().map(|prefix| format!("{prefix}:")).unwrap_or_default();
        (format!("{prefix}{}", name.local), &**value)
    })
}

// ---------------------------------------------------------------- JSX

/// Names of React that differ from the ones in HTML by more than a hyphen.
const REACT: &str = "class className for htmlFor accept-charset acceptCharset http-equiv httpEquiv accesskey accessKey \
allowfullscreen allowFullScreen autocapitalize autoCapitalize autocomplete autoComplete autocorrect autoCorrect \
autofocus autoFocus autoplay autoPlay cellpadding cellPadding cellspacing cellSpacing charset charSet classid classID \
colspan colSpan contenteditable contentEditable contextmenu contextMenu controlslist controlsList crossorigin crossOrigin \
datetime dateTime enctype encType enterkeyhint enterKeyHint fetchpriority fetchPriority formaction formAction \
formenctype formEncType formmethod formMethod formnovalidate formNoValidate formtarget formTarget frameborder frameBorder \
hreflang hrefLang imagesizes imageSizes imagesrcset imageSrcSet inputmode inputMode itemid itemID itemprop itemProp \
itemref itemRef itemscope itemScope itemtype itemType marginheight marginHeight marginwidth marginWidth \
maxlength maxLength minlength minLength nomodule noModule novalidate noValidate playsinline playsInline \
radiogroup radioGroup readonly readOnly referrerpolicy referrerPolicy rowspan rowSpan spellcheck spellCheck \
srcdoc srcDoc srclang srcLang srcset srcSet tabindex tabIndex usemap useMap \
ondblclick onDoubleClick onclick onClick onchange onChange oninput onInput onsubmit onSubmit onreset onReset \
onfocus onFocus onblur onBlur onkeydown onKeyDown onkeyup onKeyUp onkeypress onKeyPress onload onLoad onerror onError \
onmousedown onMouseDown onmouseup onMouseUp onmousemove onMouseMove onmouseenter onMouseEnter onmouseleave onMouseLeave \
onmouseover onMouseOver onmouseout onMouseOut oncontextmenu onContextMenu onwheel onWheel onscroll onScroll \
ontouchstart onTouchStart ontouchend onTouchEnd ontouchmove onTouchMove ontouchcancel onTouchCancel \
ondrag onDrag ondragstart onDragStart ondragend onDragEnd ondragenter onDragEnter ondragleave onDragLeave \
ondragover onDragOver ondrop onDrop oncopy onCopy oncut onCut onpaste onPaste onselect onSelect ontoggle onToggle \
onplay onPlay onpause onPause onended onEnded onpointerdown onPointerDown onpointerup onPointerUp onpointermove onPointerMove";

const SWITCHES: &[&str] = &[
    "allowFullScreen", "async", "autoFocus", "autoPlay", "checked", "controls", "default", "defaultChecked", "defer", "disabled",
    "formNoValidate", "hidden", "inert", "itemScope", "loop", "multiple", "muted", "noModule", "noValidate", "open", "playsInline",
    "readOnly", "required", "reversed", "selected",
];

/// The name React uses for an attribute.
pub fn react_name(name: &str) -> String {
    let mut words = REACT.split_whitespace();
    while let (Some(html), Some(react)) = (words.next(), words.next()) {
        if html == name {
            return react.to_owned();
        }
    }
    if name.starts_with("data-") || name.starts_with("aria-") {
        return name.to_owned();
    }
    let mut out = String::new();
    let mut raise = false;
    for c in name.chars() {
        if matches!(c, '-' | ':') {
            raise = true;
        } else if raise {
            out.extend(c.to_uppercase());
            raise = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn js_text(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'").replace('\n', "\\n").replace('\r', ""))
}

/// `color: red; --x: 1` as the inside of a JavaScript object.
pub fn react_style(css: &str) -> String {
    let mut parts = vec![];
    let (mut depth, mut quote, mut start) = (0usize, None, 0);
    for (at, c) in css.char_indices() {
        match (quote, c) {
            (Some(mark), _) if c == mark => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth = depth.saturating_sub(1),
            (None, ';') if depth == 0 => {
                parts.push(&css[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&css[start..]);
    let pairs = parts.iter().filter_map(|part| part.split_once(':')).map(|(name, value)| {
        let (name, value) = (name.trim(), value.trim());
        let key = if name.starts_with("--") {
            js_text(name)
        } else {
            // -webkit- becomes Webkit, but -ms- stays small.
            let name = name.to_ascii_lowercase();
            react_name(name.strip_prefix("-ms-").map(|rest| format!("ms-{rest}")).as_deref().unwrap_or(&name))
        };
        let plain = !value.is_empty() && value.len() < 16 && value.parse::<f64>().is_ok_and(f64::is_finite) && !value.starts_with(['+', '.']);
        format!("{key}: {}", if plain { value.to_owned() } else { js_text(value) })
    });
    pairs.collect::<Vec<_>>().join(", ")
}

/// Text between tags. Line breaks stay, because JSX drops them in the same places as people expect.
pub fn jsx_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '{' => out.push_str("&#123;"),
            '}' => out.push_str("&#125;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            c => out.push(c),
        }
    }
    out
}

/// A value in double quotes, or in braces if it holds one.
pub fn jsx_value(value: &str) -> String {
    if value.contains(['"', '\n', '\\', '&']) { format!("{{{}}}", quoted(value)) } else { format!("\"{value}\"") }
}

fn jsx(node: NodeRef<'_, Node>, depth: usize, out: &mut String) -> Result<(), String> {
    if depth > DEEPEST {
        return Err("This HTML is nested too deeply".into());
    }
    match node.value() {
        Node::Text(text) => out.push_str(&jsx_text(text)),
        Node::Comment(text) => out.push_str(&format!("{{/*{}*/}}", text.replace("*/", "* /"))),
        Node::Element(element) => {
            let name = element.name();
            out.push_str(&format!("<{name}"));
            let inside: String = node.children().filter_map(|child| child.value().as_text().map(|text| text.to_string())).collect();
            for (attribute, value) in attributes(element) {
                let mut react = react_name(&attribute);
                if name == "input" && attribute == "value" {
                    react = "defaultValue".into();
                } else if name == "input" && attribute == "checked" {
                    react = "defaultChecked".into();
                }
                out.push_str(&format!(" {react}"));
                if react == "style" {
                    out.push_str(&format!("={{{{{}}}}}", react_style(value)));
                } else if attribute.starts_with("on") && react != attribute {
                    out.push_str(&format!("={{(event) => {{ {} }}}}", value.trim()));
                } else if !SWITCHES.contains(&react.as_str()) {
                    out.push('=');
                    out.push_str(&jsx_value(value));
                }
            }
            if matches!(name, "script" | "style") && !inside.trim().is_empty() {
                out.push_str(&format!(" dangerouslySetInnerHTML={{{{__html: {}}}}} />", quoted(&inside)));
            } else if name == "textarea" && !inside.is_empty() {
                out.push_str(&format!(" defaultValue={} />", jsx_value(&inside)));
            } else if VOID.contains(&name) || !node.has_children() {
                out.push_str(" />");
            } else {
                out.push('>');
                // Line breaks in <pre> would be lost.
                if name == "pre" && node.children().count() == 1 && !inside.is_empty() {
                    out.push_str(&format!("{{{}}}", quoted(&inside)));
                } else {
                    for child in node.children() {
                        jsx(child, depth + 1, out)?;
                    }
                }
                out.push_str(&format!("</{name}>"));
            }
        }
        _ => {}
    }
    Ok(())
}

pub fn to_jsx(input: &str) -> Result<String, String> {
    let (page, whole) = read(input.trim())?;
    let nodes = nodes(&page, whole);
    let mut out = String::new();
    for node in &nodes {
        jsx(*node, 0, &mut out)?;
    }
    let out = out.trim();
    let count = nodes.iter().filter(|node| !matches!(node.value(), Node::Text(text) if text.trim().is_empty()) && !node.value().is_doctype()).count();
    let single = count == 1 && nodes.iter().any(|node| node.value().is_element());
    if out.is_empty() {
        return Err("There is no HTML to read".into());
    }
    if single {
        return Ok(out.to_owned());
    }
    let lines: Vec<String> = out.lines().map(|line| if line.trim().is_empty() { String::new() } else { format!("  {line}") }).collect();
    Ok(format!("<>\n{}\n</>", lines.join("\n")))
}

// ---------------------------------------------------------------- Pug

/// Text in Pug is HTML already, and `#{…}` in it would run as code.
fn pug_text(text: &str) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\u{a0}', "&nbsp;");
    text.replace("#{", "\\#{").replace("!{", "\\!{").replace("#[", "\\#[")
}

fn short_name(name: &str) -> bool {
    name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) && name.contains(|c: char| c.is_ascii_alphabetic() || c == '_')
}

fn pug_head(element: &scraper::node::Element) -> String {
    let (mut marks, mut rest) = (String::new(), vec![]);
    for (name, value) in attributes(element) {
        if name == "id" && short_name(value) {
            marks.insert_str(0, &format!("#{value}"));
        } else if name == "class" {
            let (short, long): (Vec<&str>, Vec<&str>) = value.split_whitespace().partition(|class| short_name(class));
            marks.extend(short.iter().map(|class| format!(".{class}")));
            if !long.is_empty() {
                rest.push(format!("class={}", quoted(&long.join(" "))));
            }
        } else {
            let odd = name.contains(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '.' | '@')));
            let name = if odd { quoted(&name) } else { name };
            rest.push(if value.is_empty() { name } else { format!("{name}={}", quoted(value)) });
        }
    }
    let name = if element.name() == "div" && !marks.is_empty() { "" } else { element.name() };
    let rest = if rest.is_empty() { String::new() } else { format!("({})", rest.join(", ")) };
    format!("{name}{marks}{rest}")
}

fn pug(node: NodeRef<'_, Node>, depth: usize, exact: bool, out: &mut Vec<String>) -> Result<(), String> {
    if depth > DEEPEST {
        return Err("This HTML is nested too deeply".into());
    }
    let pad = "  ".repeat(depth);
    match node.value() {
        Node::Doctype(doctype) => out.push(format!("doctype {}", doctype.name())),
        Node::Comment(text) => {
            let mut lines = text.lines();
            out.push(format!("{pad}//{}", lines.next().unwrap_or_default()));
            out.extend(lines.map(|line| format!("{pad}  {line}")));
        }
        Node::Text(text) if exact => out.extend(text.trim_end_matches('\n').split('\n').map(|line| format!("{pad}| {}", pug_text(line)))),
        Node::Text(text) => {
            let line = squeezed(text);
            let edge = node.prev_sibling().is_none() || node.next_sibling().is_none();
            if !line.trim().is_empty() || (!edge && !text.contains('\n')) {
                out.push(format!("{pad}| {}", pug_text(&line)));
            }
        }
        Node::Element(element) => {
            let (name, head) = (element.name(), pug_head(element));
            let mut children = node.children();
            let (first, second) = (children.next(), children.next());
            let only = first.filter(|_| second.is_none()).and_then(|child| child.value().as_text());
            if matches!(name, "script" | "style") {
                out.push(format!("{pad}{head}{}", if only.is_some_and(|text| !text.trim().is_empty()) { "." } else { "" }));
                let lines: Vec<&str> = only.map(|text| text.trim_matches('\n').trim_end().lines().collect()).unwrap_or_default();
                let indent = lines.iter().filter(|line| !line.trim().is_empty()).map(|line| line.len() - line.trim_start().len()).min().unwrap_or_default();
                out.extend(lines.iter().map(|line| format!("{pad}  {}", line.get(indent..).unwrap_or_default().replace("#{", "\\#{").replace("!{", "\\!{").replace("#[", "\\#["))));
                return Ok(());
            }
            let exact = exact || matches!(name, "pre" | "textarea");
            match only {
                Some(text) if !text.contains('\n') || !exact => {
                    let line = if exact { text.to_string() } else { squeezed(text) };
                    let line = if exact { line.as_str() } else { line.trim() };
                    out.push(format!("{pad}{head}{}{}", if line.is_empty() { "" } else { " " }, pug_text(line)));
                }
                _ => {
                    out.push(format!("{pad}{head}"));
                    for child in node.children() {
                        pug(child, depth + 1, exact, out)?;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Every run of whitespace as one space, as a browser shows it.
fn squeezed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let c = if c.is_ascii_whitespace() { ' ' } else { c };
        if c != ' ' || !out.ends_with(' ') {
            out.push(c);
        }
    }
    out
}

pub fn to_pug(input: &str) -> Result<String, String> {
    let (page, whole) = read(input)?;
    let mut out = vec![];
    for node in nodes(&page, whole) {
        pug(node, 0, false, &mut out)?;
    }
    if out.is_empty() { Err("There is no HTML to read".into()) } else { Ok(out.join("\n")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_as_jsx() {
        for (html, wanted) in [
            ("<label class=\"a\" for=x tabindex=1>Hi &amp; {you}</label>", "<label className=\"a\" htmlFor=\"x\" tabIndex=\"1\">Hi &amp; &#123;you&#125;</label>"),
            ("<div style=\"color:red;--a:1;background:url('a;b');-webkit-flex:1;line-height:1.5\"></div>", "<div style={{color: 'red', '--a': 1, background: 'url(\\'a;b\\')', WebkitFlex: 1, lineHeight: 1.5}} />"),
            ("<input type=checkbox checked disabled value='a\"b'><!-- x -->", "<>\n  <input type=\"checkbox\" defaultChecked disabled defaultValue={\"a\\\"b\"} />{/* x */}\n</>"),
            ("<p>one</p>\n<p>два</p>", "<>\n  <p>one</p>\n  <p>два</p>\n</>"),
            ("<a onclick=\"go()\" data-my-id=1 aria-label=x>y</a>", "<a onClick={(event) => { go() }} data-my-id=\"1\" aria-label=\"x\">y</a>"),
            ("<svg viewBox='0 0 1 1'><path stroke-width=2 xlink:href='#a'/></svg>", "<svg viewBox=\"0 0 1 1\"><path strokeWidth=\"2\" xlinkHref=\"#a\" /></svg>"),
            ("<style>a{b:c}</style>", "<style dangerouslySetInnerHTML={{__html: \"a{b:c}\"}} />"),
            ("<textarea>x</textarea>", "<textarea defaultValue=\"x\" />"),
            ("<pre>a\n b</pre>", "<pre>{\"a\\n b\"}</pre>"),
            ("text", "<>\n  text\n</>"),
        ] {
            assert_eq!(to_jsx(html).as_deref(), Ok(wanted), "{html}");
        }
        assert!(to_jsx(" ").is_err());
        assert!(to_jsx(&"<div>".repeat(3000)).is_err());
    }

    #[test]
    fn html_as_pug() {
        for (html, wanted) in [
            ("<div id=m class='a md:b'><p>Hi <b>you</b> all</p></div>", "#m.a(class=\"md:b\")\n  p\n    | Hi \n    b you\n    |  all"),
            ("<!doctype html><html><head><title>T</title></head><body><br></body></html>", "doctype html\nhtml\n  head\n    title T\n  body\n    br"),
            ("<a href='/x?a=1&amp;b' hidden>#{x} &lt;</a>", "a(href=\"/x?a=1&b\", hidden) \\#{x} &lt;"),
            ("<ul>\n  <li>один</li>\n  <li><!-- c --></li>\n</ul>", "ul\n  li один\n  li\n    // c "),
            ("<pre>a\n  b</pre>", "pre\n  | a\n  |   b"),
            ("<script>\n  let a = 1;\n    b();\n</script>", "script.\n  let a = 1;\n    b();"),
        ] {
            assert_eq!(to_pug(html).as_deref(), Ok(wanted), "{html}");
        }
        assert!(to_pug("").is_err());
    }

    #[test]
    fn pug_goes_back_to_the_same_html() {
        for html in [
            "<div id=\"m\" class=\"a\"><p>Hi <b>you</b> all</p><p>a <i>b</i> <u>c</u></p></div>",
            "<pre>a\n  &lt;b&gt; #{c}</pre>",
            "<ul><li><a href=\"/x?a=1&amp;b\" title=\"&quot;q&quot;\">Привет 👋</a></li><li></li></ul>",
        ] {
            assert_eq!(super::super::pug::to_html(&to_pug(html).unwrap()).as_deref(), Ok(html));
        }
    }
}
