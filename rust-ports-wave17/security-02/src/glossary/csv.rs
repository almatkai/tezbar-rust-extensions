//! Terms as CSV after RFC 4180, and the simpler lines that the original extension wrote: no
//! quotes, everything after the first comma belongs to the definition, and `\n` is a line break.

/// One row with the line it starts on.
#[derive(Debug, PartialEq)]
pub struct Line {
    pub number: usize,
    pub term: String,
    pub definition: String,
}

struct Field {
    text: String,
    quoted: bool,
}

/// A field in quotes that ends properly: its text and what follows it.
fn quoted(rest: &str) -> Result<Option<(String, &str)>, ()> {
    let inner = rest.trim_start_matches([' ', '\t']);
    let Some(mut inner) = inner.strip_prefix('"') else { return Ok(None) };
    let mut text = String::new();
    loop {
        let Some((before, after)) = inner.split_once('"') else { return Err(()) };
        text.push_str(before);
        if let Some(next) = after.strip_prefix('"') {
            text.push('"');
            inner = next;
            continue;
        }
        let tail = after.trim_start_matches([' ', '\t']);
        let ends = tail.is_empty() || tail.starts_with([',', '\n']) || tail.starts_with("\r\n");
        // `"Hello" he said` is a plain text that only begins with a quote.
        return Ok(ends.then_some((text, tail)));
    }
}

fn plain(rest: &str) -> (String, &str) {
    let end = rest.find([',', '\n']).unwrap_or(rest.len());
    let (field, tail) = rest.split_at(end);
    (field.strip_suffix('\r').filter(|_| !tail.starts_with(',')).unwrap_or(field).to_owned(), tail)
}

/// The rows of a CSV text. Fails, with the line, when a quote is never closed.
pub fn read(text: &str) -> Result<Vec<Line>, String> {
    let mut rest = text.trim_start_matches('\u{feff}');
    let (mut lines, mut number) = (vec![], 1);
    while !rest.is_empty() {
        let (start, whole) = (number, rest);
        let mut fields = vec![];
        loop {
            let (text, quoted, tail) = match quoted(rest) {
                Ok(Some((text, tail))) => (text, true, tail),
                Ok(None) => {
                    let (text, tail) = plain(rest);
                    (text, false, tail)
                }
                Err(()) => return Err(format!("A quotation mark in line {} is never closed. Nothing was imported.", start + breaks(whole, rest))),
            };
            fields.push(Field { text, quoted });
            match tail.strip_prefix(',') {
                Some(next) => rest = next,
                None => {
                    rest = tail.strip_prefix("\r\n").or_else(|| tail.strip_prefix('\n')).unwrap_or(tail);
                    break;
                }
            }
        }
        number += breaks(whole, rest);
        let empty = fields.iter().all(|f| f.text.trim().is_empty() && !f.quoted) && fields.len() == 1;
        if !empty {
            lines.push(line(start, fields));
        }
    }
    Ok(lines)
}

/// The line breaks between two places of one text.
fn breaks(from: &str, to: &str) -> usize {
    from.get(..from.len().saturating_sub(to.len())).map_or(0, |part| part.matches('\n').count())
}

fn line(number: usize, fields: Vec<Field>) -> Line {
    let mut fields = fields.into_iter();
    let term = fields.next().map(|f| f.text.trim().to_owned()).unwrap_or_default();
    let rest: Vec<Field> = fields.collect();
    let definition = match rest.as_slice() {
        [only] if only.quoted => only.text.clone(),
        // A comma inside a definition without quotes is part of it.
        parts => parts.iter().map(|f| f.text.as_str()).collect::<Vec<_>>().join(",").trim().replace("\\n", "\n"),
    };
    Line { number, term, definition: definition.replace("\r\n", "\n") }
}

fn write_field(out: &mut String, text: &str) {
    let special = text.contains(['"', ',', '\n', '\r']) || text.contains("\\n") || text.trim() != text || text.is_empty();
    if special {
        out.push('"');
        out.push_str(&text.replace('"', "\"\""));
        out.push('"');
    } else {
        out.push_str(text);
    }
}

pub fn write<'a>(rows: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    let mut out = String::new();
    for (term, definition) in rows {
        write_field(&mut out, term);
        out.push(',');
        write_field(&mut out, definition);
        out.push_str("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str) -> Vec<(usize, String, String)> {
        read(text).unwrap().into_iter().map(|l| (l.number, l.term, l.definition)).collect()
    }

    fn row(number: usize, term: &str, definition: &str) -> (usize, String, String) {
        (number, term.into(), definition.into())
    }

    #[test]
    fn what_is_written_is_read_back() {
        let entries = [
            ("API", "Interface"),
            ("Мост, большой", "Говорят: \"мост\"\nвторая строка\n\nчетвёртая"),
            ("🙂", "  spaces  "),
            ("path", r"C:\new\none"),
            ("\"quoted\"", "\""),
            ("comma", ","),
        ];
        let text = write(entries.into_iter());
        let read: Vec<(String, String)> = read(&text).unwrap().into_iter().map(|l| (l.term, l.definition)).collect();
        assert_eq!(read, entries.map(|(a, b)| (a.to_owned(), b.to_owned())));
        assert_eq!(write([("a\"b", "x")].into_iter()), "\"a\"\"b\",x\r\n");
    }

    #[test]
    fn the_older_lines_are_understood() {
        let text = "\u{feff}term1, definition1  \nterm2,one, two\\nthree\n\n  \nsay,\"Hello\" he said\r\nlast,x";
        assert_eq!(rows(text), [row(1, "term1", "definition1"), row(2, "term2", "one, two\nthree"), row(5, "say", "\"Hello\" he said"), row(6, "last", "x")]);
    }

    #[test]
    fn line_numbers_count_breaks_inside_quotes() {
        assert_eq!(rows("a,\"1\r\n2\r\n3\"\r\nb, \"x\" \r\n"), [row(1, "a", "1\n2\n3"), row(4, "b", "x")]);
        assert!(read("a,b\n\nc,\"open\nd,e").unwrap_err().contains("line 3"));
        assert_eq!(rows(""), []);
    }

    #[test]
    fn incomplete_rows_stay_visible() {
        assert_eq!(rows("alone\n,no term\nempty,\n\"\",\"\""), [row(1, "alone", ""), row(2, "", "no term"), row(3, "empty", ""), row(4, "", "")]);
    }
}
