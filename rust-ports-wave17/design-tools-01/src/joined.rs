//! Reads one kind of JavaScript expression: texts and names joined by `+`, as in
//! `'<path d="' + props.size + '"/>'`. Drawings in public packages are written this way. The
//! names get their values from the caller, so nothing of a package is ever run.

/// The value of the expression at the start of `source`, up to the first thing that is not part
/// of it. `None` when it is not such an expression or `value` does not know a name.
pub fn read(source: &str, value: impl Fn(&str) -> Option<String>) -> Option<String> {
    let mut rest = source.trim_start();
    let mut out = String::new();
    loop {
        let first = rest.chars().next()?;
        rest = if matches!(first, '\'' | '"') {
            quoted(rest.strip_prefix(first)?, first, &mut out)?
        } else {
            let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '.' | '[' | ']'))).unwrap_or(rest.len());
            let (name, after) = rest.split_at_checked(end).filter(|(name, _)| !name.is_empty())?;
            out.push_str(&value(name)?);
            after
        };
        match rest.trim_start().strip_prefix('+') {
            Some(after) => rest = after.trim_start(),
            None => return Some(out),
        }
    }
}

/// Adds the text up to the closing quote and answers with what follows it.
fn quoted<'a>(source: &'a str, quote: char, out: &mut String) -> Option<&'a str> {
    let mut chars = source.char_indices();
    while let Some((at, c)) = chars.next() {
        if c == quote {
            return source.get(at + c.len_utf8()..);
        }
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()?.1 {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' | '\n' => {}
            other => out.push(other),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_and_names_are_joined() {
        let value = |name: &str| match name {
            "props.size" => Some("12".to_owned()),
            "e.colors[0]" => Some("#333".into()),
            _ => None,
        };
        assert_eq!(read(r#" '<svg width="' + props.size + '">' + 'я';});"#, value).as_deref(), Some("<svg width=\"12\">я"));
        assert_eq!(read(r#"'a\'b'+e.colors[0]+"c\n";x"#, value).as_deref(), Some("a'b#333c\n"));
        assert_eq!(read("'a' }", value).as_deref(), Some("a"));
        for bad in ["", "'", "'a' + ", "'a' + alert(1)", "unknown", "1 + 'a'", "+", "'a\\", "привет"] {
            assert_eq!(read(bad, value), None, "{bad}");
        }
    }
}
