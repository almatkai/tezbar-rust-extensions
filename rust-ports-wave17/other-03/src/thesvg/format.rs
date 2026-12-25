//! Turns a drawing into the texts that web pages and React components use.
use base64::{engine::general_purpose::STANDARD, Engine};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::ui;

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn img(url: &str, title: &str) -> String {
    format!("<img src=\"{}\" alt=\"{}\" width=\"24\" height=\"24\" />", escape_html(url), escape_html(title))
}

pub fn markdown_image(url: &str, title: &str) -> String {
    let title = ui::clean_line(title, 300).replace('\\', "\\\\").replace('[', "\\[").replace(']', "\\]");
    format!("![{title}]({url})")
}

pub fn data_uri(svg: &str) -> String {
    format!("data:image/svg+xml,{}", sdk::encode_component(svg).replace('\'', "%27").replace('(', "%28").replace(')', "%29"))
}

/// A drawing for the screen: its text color replaced, and large enough to stay sharp.
pub fn picture(svg: &str, ink: &str) -> String {
    let svg = svg.replace("currentColor", ink);
    let start = svg.find("<svg").unwrap_or(0);
    let (before, drawing) = svg.split_at(start);
    let (head, rest) = drawing.split_at(drawing.find('>').unwrap_or(0));
    let head = resize(&resize(head, " width=\""), " height=\"");
    format!("data:image/svg+xml;base64,{}", STANDARD.encode(format!("{before}{head}{rest}")))
}

fn resize(head: &str, name: &str) -> String {
    let parts = head.split_once(name).and_then(|(before, value)| Some((before, value.split_once('"')?.1)));
    parts.map_or(head.to_owned(), |(before, after)| format!("{before}{name}192\"{after}"))
}

/// "arrow-right" becomes "ArrowRight". A name in JavaScript cannot start with a digit.
fn pascal(slug: &str) -> String {
    let words = slug.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty());
    let name: String = words.flat_map(|word| word.chars().take(1).map(|c| c.to_ascii_uppercase()).chain(word.chars().skip(1))).collect();
    if name.starts_with(|c: char| c.is_ascii_digit()) { format!("_{name}") } else { name }
}

/// "stroke-width" becomes "strokeWidth".
fn camel(name: &str) -> String {
    let mut parts = name.split(['-', ':']);
    let first = parts.next().unwrap_or_default().to_owned();
    parts.fold(first, |name, part| {
        let mut letters = part.chars();
        let upper = letters.next().map(|c| c.to_ascii_uppercase());
        name + &upper.into_iter().chain(letters).collect::<String>()
    })
}

/// `fill:red;stroke-width:2` as the object that React wants.
fn style(css: &str) -> String {
    let rules = css.split(';').filter_map(|rule| rule.split_once(':'));
    let rules: Vec<String> = rules
        .map(|(name, value)| {
            let name = name.trim();
            // Names like --accent are kept, in quotes.
            let name = if name.starts_with("--") { name.to_owned() } else { camel(name.trim_start_matches('-')) };
            format!("{}: {}", serde_json::json!(name), serde_json::json!(value.trim()))
        })
        .collect();
    format!("{{{{ {} }}}}", rules.join(", "))
}

/// One tag with the attribute names of React.
fn tag(raw: &str) -> String {
    let (name, mut rest) = raw.split_at(raw.find(|c: char| c.is_whitespace() || c == '/').filter(|at| *at > 0).unwrap_or(raw.len()));
    let mut out = format!("<{name}");
    if name == "svg" {
        out.push_str(" {...props}");
    }
    loop {
        rest = rest.trim_start();
        let Some((name, value)) = rest.split_once('=') else { break };
        let (name, value) = (name.trim(), value.trim_start());
        let Some(quote) = value.chars().next().filter(|c| matches!(c, '"' | '\'')) else { break };
        let Some((value, after)) = value[1..].split_once(quote) else { break };
        rest = after;
        if name == "xmlns" || name.starts_with("xmlns:") {
            continue;
        }
        let kept = name.starts_with("data-") || name.starts_with("aria-");
        let name = if name == "class" { "className".into() } else if kept { name.to_owned() } else { camel(name) };
        if name == "style" {
            out.push_str(&format!(" style={}", style(value)));
        } else {
            out.push_str(&format!(" {name}={quote}{value}{quote}"));
        }
    }
    if raw.ends_with('/') {
        out.push_str(" /");
    }
    out + ">"
}

/// The drawing inside a React component. Comments stay, because they may name the author.
pub fn jsx(svg: &str, slug: &str) -> String {
    let (mut out, mut rest) = (String::new(), svg);
    while let Some((text, after)) = rest.split_once('<') {
        // Curly brackets start code in JSX.
        out.push_str(&text.replace('{', "&#123;").replace('}', "&#125;"));
        if let Some(comment) = after.strip_prefix("!--") {
            let (comment, after) = comment.split_once("-->").unwrap_or((comment, ""));
            out.push_str(&format!("{{/*{}*/}}", comment.replace("*/", "* /")));
            rest = after;
            continue;
        }
        let (raw, after) = after.split_once('>').unwrap_or((after, ""));
        rest = after;
        if raw.starts_with(['?', '!']) {
            continue;
        }
        out.push_str(&if raw.starts_with('/') { format!("<{raw}>") } else { tag(raw) });
        if raw.split_whitespace().next() == Some("style") && !raw.ends_with('/') {
            let (css, after) = rest.split_once("</style>").unwrap_or((rest, ""));
            out.push_str(&format!("{{`{}`}}</style>", css.replace('\\', "\\\\").replace('`', "\\`").replace("${", "\\${")));
            rest = after;
        }
    }
    let comments_first = out.trim();
    // A component returns one element, so notes around the drawing need a shared parent.
    let single = comments_first.starts_with("<svg") && comments_first.ends_with("</svg>");
    let body = if single { comments_first.to_owned() } else { format!("<>\n      {comments_first}\n    </>") };
    format!("export function {}Icon(props) {{\n  return (\n    {body}\n  );\n}}", pascal(slug))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!([pascal("arrow-right"), pascal("01dotai"), pascal("я.b_c"), pascal("")], ["ArrowRight", "_01dotai", "BC", ""]);
        assert_eq!([camel("stroke-width"), camel("xlink:href"), camel("viewBox")], ["strokeWidth", "xlinkHref", "viewBox"]);
    }

    #[test]
    fn a_drawing_becomes_a_component() {
        let svg = "<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\" class=\"a-b\" viewBox='0 0 1 1'><style>.a{fill:red}</style>\
            <path data-x-y=\"1\" font-family=\"sans-serif\" style=\"fill:none; stroke-width: 2\" d=\"M0 0\"/><text>{я}</text></svg>";
        let text = jsx(svg, "arrow-right");
        assert!(text.starts_with("export function ArrowRightIcon(props) {\n  return (\n    <svg {...props} className=\"a-b\" viewBox='0 0 1 1'>"), "{text}");
        for part in ["<style>{`.a{fill:red}`}</style>", "data-x-y=\"1\"", "fontFamily=\"sans-serif\"", "style={{ \"fill\": \"none\", \"strokeWidth\": \"2\" }}", "d=\"M0 0\" />", "&#123;я&#125;</text></svg>"] {
            assert!(text.contains(part), "{part} is missing in {text}");
        }
        let noted = jsx("<!-- by A, CC BY 4.0 */ --><svg></svg>", "a");
        assert!(noted.contains("<>\n      {/* by A, CC BY 4.0 * / */}<svg {...props}></svg>\n    </>"), "{noted}");
    }

    #[test]
    fn broken_drawings_never_panic() {
        for svg in ["", "<", "<svg", "<svg a", "<svg a=", "<svg a=\"", "<svg a='é", "<é>", "<!--", "<style>", "</", "</ >", "<//>", "< >"] {
            jsx(svg, svg);
            picture(svg, "#fff");
        }
    }

    #[test]
    fn pictures_are_recolored_and_enlarged() {
        let uri = picture("<svg width=\"24\" height=\"24\" fill=\"currentColor\"><rect width=\"5\"/></svg>", "#123456");
        let svg = String::from_utf8(STANDARD.decode(uri.split(',').nth(1).unwrap()).unwrap()).unwrap();
        assert_eq!(svg, "<svg width=\"192\" height=\"192\" fill=\"#123456\"><rect width=\"5\"/></svg>");
    }

    #[test]
    fn titles_cannot_break_out() {
        assert_eq!(img("https://e.org/a.svg", "a\" onload=\"x"), "<img src=\"https://e.org/a.svg\" alt=\"a&quot; onload=&quot;x\" width=\"24\" height=\"24\" />");
        assert_eq!(markdown_image("https://e.org/a.svg", "a](b"), "![a\\](b](https://e.org/a.svg)");
        assert_eq!(data_uri("<a b='c(я)'>"), "data:image/svg+xml,%3Ca%20b%3D%27c%28%D1%8F%29%27%3E");
    }
}
