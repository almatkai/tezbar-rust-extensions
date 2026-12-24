//! Makes Markdown written for a website readable here: HTML layout goes, links become absolute.
use crate::html;

type Resolve<'a> = &'a dyn Fn(&str) -> Option<String>;

/// Rewrites everything outside code. `resolve` turns a link target into a full address; a link
/// without one becomes plain text, and a picture without one is left out.
pub fn clean(source: &str, resolve: Resolve) -> String {
    let (mut out, mut text) = (String::with_capacity(source.len()), String::new());
    let mut fence: Option<(char, usize)> = None;
    for line in source.lines() {
        let bare = line.trim_start();
        let mark = bare.chars().next().filter(|c| matches!(c, '`' | '~')).unwrap_or(' ');
        let length = bare.len() - bare.trim_start_matches(mark).len();
        let is_fence = mark != ' ' && length >= 3;
        match fence {
            Some((open, size)) => {
                if is_fence && mark == open && length >= size && bare.trim_end().len() == length {
                    fence = None;
                }
                out.push_str(line);
                out.push('\n');
            }
            None if is_fence => {
                out.push_str(&prose(&std::mem::take(&mut text), resolve, 0));
                fence = Some((mark, length));
                out.push_str(line);
                out.push('\n');
            }
            None => {
                text.push_str(line);
                text.push('\n');
            }
        }
    }
    out.push_str(&prose(&text, resolve, 0));
    out.trim().to_owned()
}

/// Ends the current line without leaving more than one empty line.
fn new_line(out: &mut String) {
    let kept = out.trim_end_matches([' ', '\t']).len();
    out.truncate(kept);
    if !out.ends_with("\n\n") {
        out.push('\n');
    }
}

fn prose(text: &str, resolve: Resolve, depth: usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    // Set after a dropped tag, whose indentation would turn the next text into a code block.
    let mut dropped = false;
    while let Some(c) = rest.chars().next() {
        match c {
            '\n' => {
                new_line(&mut out);
                rest = &rest[1..];
                continue;
            }
            ' ' | '\t' if dropped && (out.is_empty() || out.ends_with('\n')) => {
                rest = &rest[1..];
                continue;
            }
            '\\' => {
                let length = 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
                out.push_str(&rest[..length]);
                rest = &rest[length..];
            }
            '`' => {
                let ticks = rest.len() - rest.trim_start_matches('`').len();
                let end = rest[ticks..].find(&rest[..ticks]).map_or(ticks, |n| n + 2 * ticks);
                out.push_str(&rest[..end]);
                rest = &rest[end..];
            }
            '<' => {
                let (length, kept) = tag(rest);
                if kept == Kept::Nothing {
                    let line = out.rfind('\n').map_or(0, |at| at + 1);
                    if out[line..].trim().is_empty() {
                        out.truncate(line);
                        dropped = true;
                    }
                }
                match kept {
                    Kept::Nothing => {}
                    Kept::Space => out.push(' '),
                    Kept::Heading(level) => {
                        new_line(&mut out);
                        out.push_str(&"#".repeat(level));
                        out.push(' ');
                    }
                    Kept::All => out.push_str(&rest[..length]),
                    Kept::Escaped => out.push_str("\\<"),
                }
                rest = &rest[length..];
            }
            '!' | '[' => {
                let picture = rest.starts_with("![");
                match link(&rest[usize::from(picture)..]).filter(|_| c == '[' || picture) {
                    Some((label, target, length)) => {
                        let address = target.split_whitespace().next().unwrap_or_default().trim_matches(['<', '>']);
                        let address = resolve(address);
                        let label = if depth < 3 && !picture { prose(label, resolve, depth + 1) } else { label.to_owned() };
                        match address {
                            Some(address) if picture => out.push_str(&format!("![{label}]({address})")),
                            Some(address) if !label.trim().is_empty() => out.push_str(&format!("[{label}]({address})")),
                            None if !picture => out.push_str(&label),
                            _ => {}
                        }
                        rest = &rest[length + usize::from(picture)..];
                    }
                    None => {
                        out.push(c);
                        rest = &rest[1..];
                    }
                }
            }
            _ => {
                let end = rest.find(['\n', ' ', '\t', '\\', '`', '<', '!', '[']).filter(|n| *n > 0).unwrap_or(match c {
                    ' ' | '\t' => 1,
                    _ => rest.len(),
                });
                out.push_str(&rest[..end]);
                rest = &rest[end..];
            }
        }
        dropped &= out.is_empty() || out.ends_with('\n');
    }
    out
}

/// `[label](target)` at the start of `text`: label, target and length.
fn link(text: &str) -> Option<(&str, &str, usize)> {
    let close = matching(text, '[', ']', 4000)?;
    let rest = &text[close + 1..];
    let end = rest.starts_with('(').then(|| matching(rest, '(', ')', 4000))??;
    Some((&text[1..close], &rest[1..end], close + 1 + end + 1))
}

fn matching(text: &str, open: char, close: char, limit: usize) -> Option<usize> {
    let (mut depth, mut escaped) = (0usize, false);
    for (at, c) in text.char_indices().take_while(|(at, _)| *at < limit) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            _ if c == open => depth += 1,
            _ if c == close => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
    }
    None
}

#[derive(PartialEq)]
enum Kept {
    Nothing,
    Space,
    Heading(usize),
    All,
    Escaped,
}

/// What to do with the `<` at the start of `text`, and how much of it that covers.
fn tag(text: &str) -> (usize, Kept) {
    if let Some(comment) = text.strip_prefix("<!--") {
        return (4 + comment.find("-->").map_or(comment.len(), |end| end + 3), Kept::Nothing);
    }
    if text.starts_with("<http://") || text.starts_with("<https://") {
        if let Some(end) = text.find(['>', ' ', '\n']).filter(|end| text[*end..].starts_with('>')) {
            return (end + 1, Kept::All);
        }
    }
    let mut limit = text.len().min(20_000);
    while !text.is_char_boundary(limit) {
        limit -= 1;
    }
    let mut stream = html::tokens(&text[..limit]);
    let (name, open) = match stream.next() {
        Some(html::Token::Open(tag)) => (tag.name, true),
        Some(html::Token::Close(name)) => (name, false),
        _ => return (1, Kept::Escaped),
    };
    let length = stream.at;
    match name.as_str() {
        "h1" | "h2" | "h3" | "h4" if open => (length, Kept::Heading(usize::from(name.as_bytes()[1] - b'0'))),
        "br" | "td" | "th" => (length, Kept::Space),
        "a" | "img" | "p" | "div" | "span" | "picture" | "source" | "table" | "thead" | "tbody" | "tr" | "h1" | "h2"
        | "h3" | "h4" | "h5" | "h6" | "hr" | "ul" | "ol" | "li" | "details" | "summary" | "sup" | "sub" | "kbd"
        | "center" | "b" | "i" | "u" | "strong" | "em" | "small" | "video" | "figure" | "figcaption" | "font"
        | "code" | "pre" | "blockquote" | "svg" | "nobr" | "samp" | "var" => (length, Kept::Nothing),
        _ => (1, Kept::Escaped),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(target: &str) -> Option<String> {
        if target.starts_with("https://") {
            return Some(target.into());
        }
        target.starts_with('/').then(|| format!("https://site.example{target}"))
    }

    #[test]
    fn links_become_absolute_and_code_stays() {
        let source = "See [`a`](/a/) and [b](b.md \"B\") `[x](/y)`.\n\n```nix\n[x](/y) <a>\n```\n![pic](/p.png)![rel](p.png)\n\
            [![badge](https://b.example/x.svg)](/ci) \\[no](/z) <https://c.example/d>";
        assert_eq!(
            clean(source, &site),
            "See [`a`](https://site.example/a/) and b `[x](/y)`.\n\n```nix\n[x](/y) <a>\n```\n![pic](https://site.example/p.png)\n\
             [![badge](https://b.example/x.svg)](https://site.example/ci) \\[no](/z) <https://c.example/d>"
        );
    }

    #[test]
    fn layout_goes_and_text_stays() {
        let source = "<!-- note\n -->\n<div align=\"center\">\n    <h1>Name</h1>\n    <img\n      src=\"a>b.png\">\n    Words\n</div>\n\n\n\n<table><tr>\n  <td>one</td>\n</tr></table>\nVec<T> and a < b";
        assert_eq!(clean(source, &site), "# Name\n\nWords\n\n one\n\nVec\\<T> and a \\< b");
    }

    #[test]
    fn indented_code_in_lists_is_kept() {
        let source = "* Bash\n\n  Add:\n\n  ```bash\n  eval <x>\n  ```\n\n* Zsh";
        assert_eq!(clean(source, &site), source);
    }

    #[test]
    fn broken_text_is_survived() {
        for raw in ["", "<", "`", "[", "![", "[a](", "[a]", "\\", "```", "~~~\n`", "<!--", "<a href=\"", "\u{44f}[\u{44f}](\u{44f})\u{1f642}",
            "<svg><path></svg>x", "<https://a", "]()", "[](", "<h1", "<\u{44f}>"] {
            clean(raw, &site);
            clean(&format!("\u{1f642}{raw}\u{44f}"), &site);
        }
        clean(&"[".repeat(5_000), &site);
        clean(&"<a href=\"".repeat(2_000), &site);
    }
}
