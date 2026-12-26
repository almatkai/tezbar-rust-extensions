//! Breaks running text at a column.
use super::{
    inline,
    lines::{self, columns, Kind, Line},
    units,
};

const NARROWEST: usize = 20;
/// What a line begins is decided by its first words, so no more of them are looked at.
const LOOK_AHEAD: usize = 8;

pub fn wrap(text: &str, width: usize) -> String {
    if text.is_empty() {
        return String::new();
    }
    let width = width.max(NARROWEST);
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let all = lines::read(&text, false);
    let mut out: Vec<String> = vec![];
    let mut at = 0;
    while let Some(first) = all.get(at) {
        at += 1;
        if !first.reflows() {
            out.push(if first.kind == Kind::Blank { first.prefix.to_owned() } else { format!("{}{}", first.prefix, first.body) });
            continue;
        }
        let mut paragraph = first.body.to_owned();
        let mut hard = first.hard;
        while let Some(next) = all.get(at).filter(|next| hard.is_none() && next.kind == Kind::Prose && next.beside(first)) {
            paragraph.push(' ');
            paragraph += next.body.trim_start_matches(lines::is_space);
            hard = next.hard;
            at += 1;
        }
        let end = hard.map_or("", |hard| hard.mark());
        let (words, held) = inline::protect(paragraph.strip_suffix(end).unwrap_or(&paragraph));
        let words: Vec<&str> = words.split(lines::is_space).filter(|word| !word.is_empty()).collect();
        let (lead, hang) = prefixes(first);
        let filled = fill(&words, width.saturating_sub(columns(&lead)).max(1), width.saturating_sub(columns(&hang)).max(1));
        let last = filled.len().saturating_sub(1);
        out.extend(filled.iter().enumerate().map(|(number, line)| {
            format!("{}{}{}", if number == 0 { &lead } else { &hang }, inline::restore(line, &held), if number == last { end } else { "" })
        }));
    }
    out.join("\n")
}

/// What stands in front of the first line of a paragraph, and in front of the others.
fn prefixes(line: &Line) -> (String, String) {
    if line.kind != Kind::Item {
        return (line.prefix.to_owned(), line.prefix.to_owned());
    }
    let marker = &line.marker;
    let task = if marker.task.is_some() { 4 } else { 0 };
    // The indent is repeated as it is, because a tab can be of any width.
    let hang = format!("{}{}{}", line.prefix, marker.indent, " ".repeat(units(marker.sign) + units(marker.gap) + task));
    (line.lead(), hang)
}

/// Whether a line that starts like this would no longer be running text: a dash in the middle of a
/// sentence would become a list item, and a `>` would vanish into a quote.
fn starts_a_block(start: &str) -> bool {
    [format!("{start} x"), start.to_owned()].iter().any(|probe| {
        lines::read(probe, false).first().is_some_and(|line| line.quotes > 0 || !matches!(line.kind, Kind::Prose | Kind::Blank))
    }) || lines::underline(start)
}

/// Puts as many words on each line as fit. Where a break would start a block, the word stays on the
/// line even if that gets too long.
fn fill(words: &[&str], first: usize, others: usize) -> Vec<String> {
    let Some((start, rest)) = words.split_first() else { return vec![String::new()] };
    let mut done = vec![];
    let (mut line, mut length, mut room) = ((*start).to_owned(), units(start), first);
    for (at, word) in rest.iter().enumerate() {
        let size = units(word);
        if length + 1 + size > room && !starts_a_block(&ahead(&rest[at..], others)) {
            done.push(std::mem::replace(&mut line, (*word).to_owned()));
            (length, room) = (size, others);
            continue;
        }
        line.push(' ');
        line += word;
        length += 1 + size;
    }
    done.push(line);
    done
}

/// The beginning of the line that a break in front of these words would give.
fn ahead(words: &[&str], room: usize) -> String {
    let mut line = words.first().copied().unwrap_or_default().to_owned();
    let mut length = units(&line);
    for word in words.iter().skip(1).take(LOOK_AHEAD) {
        length += 1 + units(word);
        if length > room {
            break;
        }
        line.push(' ');
        line += word;
    }
    line
}
