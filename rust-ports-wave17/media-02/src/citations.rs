//! Citations of arXiv papers in seven styles, and BibTeX.
use crate::shared::list;
use chrono::{DateTime, Datelike, Utc};
use serde_json::Value;
use tezbar_port_kit::ui;

pub const DEFAULT: &str = "acm";

/// The styles in the groups in which they are offered: (group, id, name).
pub const STYLES: [(&str, &str, &str); 7] = [
    ("Computer Science & Engineering", "acm", "ACM"),
    ("Computer Science & Engineering", "ieee", "IEEE"),
    ("Humanities", "chicago", "Chicago"),
    ("Humanities", "harvard", "Harvard"),
    ("Humanities", "mla", "MLA"),
    ("Humanities", "turabian", "Turabian"),
    ("Social Sciences", "apa", "APA"),
];

const MONTHS: [&str; 12] = ["Jan.", "Feb.", "Mar.", "Apr.", "May", "June", "July", "Aug.", "Sept.", "Oct.", "Nov.", "Dec."];

pub fn style_name(id: &str) -> Option<&'static str> {
    STYLES.iter().find(|(_, known, _)| *known == id).map(|(_, _, name)| *name)
}

/// How one name of a list is written.
#[derive(Clone, Copy, PartialEq)]
enum Form {
    /// "John Doe"
    Full,
    /// "Doe, John"
    Inverted,
    /// "Doe, J."
    LastInitials,
    /// "J. Doe"
    InitialsLast,
}

fn person(name: &str, form: Form) -> String {
    let mut given: Vec<&str> = name.split_whitespace().collect();
    let Some(last) = given.pop() else { return "Unknown".into() };
    if given.is_empty() {
        return last.to_owned();
    }
    let initials = || given.iter().filter_map(|part| part.chars().next()).map(|c| format!("{}.", c.to_uppercase())).collect::<Vec<_>>().join(" ");
    match form {
        Form::Full => name.split_whitespace().collect::<Vec<_>>().join(" "),
        Form::Inverted => format!("{last}, {}", given.join(" ")),
        Form::LastInitials => format!("{last}, {}", initials()),
        Form::InitialsLast => format!("{} {last}", initials()),
    }
}

/// How a style writes a list of authors.
struct Names {
    first: Form,
    others: Form,
    /// Up to this many names are all written out.
    all: usize,
    /// This many are written when there are more.
    some: usize,
    last: &'static str,
    more: &'static str,
}

impl Names {
    fn write(&self, authors: &[&str]) -> String {
        let written = |count: usize| -> Vec<String> {
            let form = |index| if index == 0 { self.first } else { self.others };
            authors.iter().take(count).enumerate().map(|(index, name)| person(name, form(index))).collect()
        };
        match authors {
            [] => "Unknown".into(),
            [_] => written(1).concat(),
            [_, _] => written(2).join(" and "),
            _ if authors.len() > self.all => written(self.some).join(", ") + self.more,
            _ => {
                let mut names = written(authors.len());
                let last = names.pop().unwrap_or_default();
                names.join(", ") + self.last + &last
            }
        }
    }
}

/// APA joins two names in its own way and names up to twenty authors.
fn apa_names(authors: &[&str]) -> String {
    let names: Vec<String> = authors.iter().map(|name| person(name, Form::LastInitials)).collect();
    match names.split_last() {
        None => "Unknown".into(),
        Some((only, [])) => only.clone(),
        Some((last, before)) if names.len() <= 20 => format!("{}, & {last}", before.join(", ")),
        Some((last, before)) => format!("{}, ... {last}", before.iter().take(19).cloned().collect::<Vec<_>>().join(", ")),
    }
}

struct Facts<'a> {
    authors: Vec<&'a str>,
    title: String,
    /// "arXiv preprint arXiv:2301.12345"
    source: String,
    date: Option<DateTime<Utc>>,
    doi: &'a str,
}

fn facts(paper: &Value) -> Facts<'_> {
    Facts {
        authors: list(&paper["authors"]).iter().filter_map(Value::as_str).collect(),
        title: ui::text(paper, "title").to_owned(),
        source: format!("arXiv preprint arXiv:{}", ui::text(paper, "id")),
        date: published(paper),
        doi: ui::text(paper, "doi"),
    }
}

pub fn published(paper: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(ui::text(paper, "published")).ok().map(|date| date.to_utc())
}

pub fn year(paper: &Value) -> String {
    published(paper).map_or_else(|| "n.d.".into(), |date| date.year().to_string())
}

fn month(date: DateTime<Utc>) -> &'static str {
    usize::try_from(date.month0()).ok().and_then(|index| MONTHS.get(index)).copied().unwrap_or_default()
}

pub fn citation(paper: &Value, style: &str) -> String {
    let Facts { authors, title, source, date, doi } = facts(paper);
    let year = year(paper);
    // The link is added only when the paper has one.
    let with = |before: &str| if doi.is_empty() { String::new() } else { format!("{before}{doi}") };
    let full = |all, more| Names { first: Form::Inverted, others: Form::Full, all, some: 1, last: ", and ", more }.write(&authors);
    match style {
        "apa" => format!("{} ({year}). {title}. {source}{}", apa_names(&authors), with(". https://doi.org/")),
        "mla" => {
            let day = date.map_or_else(|| year.clone(), |date| format!("{} {} {year}", date.day(), month(date)));
            format!("{} \"{title}.\" {source}, {} Web.", full(3, ", et al."), sentence(&day))
        }
        "chicago" => format!("{}. \"{title}.\" {source} ({year}){}", full(10, ", et al"), with(". https://doi.org/")),
        "turabian" => format!("{}. \"{title}.\" {source} ({year}){}.", full(10, " et al"), with(". https://doi.org/")),
        "ieee" => {
            let names = Names { first: Form::InitialsLast, others: Form::InitialsLast, all: 3, some: 3, last: ", and ", more: ", et al." };
            let when = date.map_or_else(|| year.clone(), |date| format!("{} {year}", month(date)));
            format!("{}, \"{title},\" {source}, {when}{}.", names.write(&authors), with(", doi: "))
        }
        "harvard" => {
            let names = Names { first: Form::LastInitials, others: Form::LastInitials, all: 3, some: 1, last: " and ", more: " et al." };
            format!("{} ({year}) '{title}', {source}{}.", names.write(&authors), with(". Available at: https://doi.org/"))
        }
        _ => format!("{}. {} {title}. {source}{}.", full(3, ", et al"), sentence(&year), with(". DOI:https://doi.org/")),
    }
}

/// Ends with exactly one full stop, also after "n.d."
fn sentence(text: &str) -> String {
    format!("{}.", text.trim_end_matches('.'))
}

/// "&" separates columns in LaTeX. Everything else is left alone: titles on arXiv often are LaTeX.
fn latex(text: &str) -> String {
    text.replace("\\&", "&").replace('&', "\\&")
}

pub fn bibtex(paper: &Value) -> String {
    let Facts { authors, title, date, doi, .. } = facts(paper);
    let plain = |word: &str| -> String { word.to_lowercase().chars().filter(char::is_ascii_lowercase).collect() };
    let last = authors.first().and_then(|name| name.split_whitespace().last()).map_or_else(|| "unknown".into(), plain);
    let skipped = ["a", "an", "the", "on", "in", "of", "for", "and", "or", "but", "with", "to"];
    let word = title.split_whitespace().filter(|word| !skipped.contains(&word.to_lowercase().as_str())).map(plain).find(|word| !word.is_empty());
    let year = date.map_or_else(String::new, |date| date.year().to_string());
    let key = format!("{last}{year}{}", word.as_deref().unwrap_or("paper"));
    let names = if authors.is_empty() { "Unknown".to_owned() } else { authors.join(" and ") };
    let primary = list(&paper["categories"]).first().and_then(Value::as_str).unwrap_or_default();
    let fields = [
        ("author", latex(&names)),
        ("title", latex(&title)),
        ("year", year),
        ("eprint", ui::text(paper, "id").to_owned()),
        ("archivePrefix", "arXiv".to_owned()),
        ("primaryClass", primary.to_owned()),
        ("url", ui::text(paper, "abstract").to_owned()),
        ("doi", doi.to_owned()),
        ("journal", latex(ui::text(paper, "journal"))),
    ];
    let lines: Vec<String> = fields.iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| format!("  {name} = {{{value}}}")).collect();
    format!("@article{{{key},\n{}\n}}", lines.join(",\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn paper(authors: &[&str]) -> Value {
        json!({"id": "2301.12345", "title": "Deep Learning for Everything: A Survey", "authors": authors, "published": "2023-01-15T18:30:00Z",
            "categories": ["cs.CL", "cs.AI"], "doi": "10.1234/x", "journal": "Proc. of A & B 2023", "abstract": "https://arxiv.org/abs/2301.12345"})
    }

    #[test]
    fn three_authors_in_every_style() {
        let paper = paper(&["John Doe", "Jane Smith", "Bob Johnson"]);
        for (style, expected) in [
            ("acm", "Doe, John, Jane Smith, and Bob Johnson. 2023. Deep Learning for Everything: A Survey. arXiv preprint arXiv:2301.12345. DOI:https://doi.org/10.1234/x."),
            ("ieee", "J. Doe, J. Smith, and B. Johnson, \"Deep Learning for Everything: A Survey,\" arXiv preprint arXiv:2301.12345, Jan. 2023, doi: 10.1234/x."),
            ("chicago", "Doe, John, Jane Smith, and Bob Johnson. \"Deep Learning for Everything: A Survey.\" arXiv preprint arXiv:2301.12345 (2023). https://doi.org/10.1234/x"),
            ("harvard", "Doe, J., Smith, J. and Johnson, B. (2023) 'Deep Learning for Everything: A Survey', arXiv preprint arXiv:2301.12345. Available at: https://doi.org/10.1234/x."),
            ("mla", "Doe, John, Jane Smith, and Bob Johnson \"Deep Learning for Everything: A Survey.\" arXiv preprint arXiv:2301.12345, 15 Jan. 2023. Web."),
            ("turabian", "Doe, John, Jane Smith, and Bob Johnson. \"Deep Learning for Everything: A Survey.\" arXiv preprint arXiv:2301.12345 (2023). https://doi.org/10.1234/x."),
            ("apa", "Doe, J., Smith, J., & Johnson, B. (2023). Deep Learning for Everything: A Survey. arXiv preprint arXiv:2301.12345. https://doi.org/10.1234/x"),
        ] {
            assert_eq!(citation(&paper, style), expected);
        }
        assert_eq!(citation(&paper, "unknown"), citation(&paper, DEFAULT));
    }

    #[test]
    fn long_and_short_author_lists() {
        let start = |authors: &[&str], style| citation(&paper(authors), style).split(['"', '2', '(']).next().unwrap_or_default().trim_end().to_owned();
        let many: Vec<String> = (0..25).map(|n| format!("Ann B{n}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let four = ["Ann One", "Bob M. Two", "Cy Three", "Di Four"];
        assert_eq!([start(&four, "acm"), start(&four, "mla"), start(&four, "harvard")], ["One, Ann, et al.", "One, Ann, et al.", "One, A. et al."]);
        assert_eq!(start(&four, "ieee"), "A. One, B. M. Two, C. Three, et al.,");
        assert_eq!(start(&four, "chicago"), "One, Ann, Bob M. Two, Cy Three, and Di Four.");
        assert_eq!([start(&many[..11], "chicago"), start(&many[..11], "turabian")], ["B0, Ann, et al.", "B0, Ann et al."]);
        assert!(citation(&paper(&many), "apa").contains("B18, A., ... B24, A. (2023)"));
        assert_eq!([start(&four[..1], "apa"), start(&four[..2], "apa"), start(&four[..2], "mla")], ["One, A.", "One, A., & Two, B. M.", "One, Ann and Bob M. Two"]);
        assert_eq!([start(&[], "acm"), start(&["Платон"], "ieee"), start(&["Юрий Гагарин"], "apa")], ["Unknown.", "Платон,", "Гагарин, Ю."]);
    }

    #[test]
    fn bibtex_has_a_readable_key_and_only_known_fields() {
        let text = bibtex(&paper(&["John Doe", "François D'Alembert"]));
        assert!(text.starts_with("@article{doe2023deep,\n  author = {John Doe and François D'Alembert},\n"), "{text}");
        assert!(text.contains("journal = {Proc. of A \\& B 2023}") && text.contains("primaryClass = {cs.CL}") && text.ends_with("}\n}"), "{text}");
        let bare = bibtex(&json!({"id": "math.GT/0605123", "title": "Теория"}));
        assert_eq!(bare, "@article{unknownpaper,\n  author = {Unknown},\n  title = {Теория},\n  eprint = {math.GT/0605123},\n  archivePrefix = {arXiv}\n}");
    }

    #[test]
    fn a_paper_without_a_date_or_link() {
        let paper = json!({"id": "1", "title": "T", "authors": ["A B"], "published": "soon"});
        assert_eq!(citation(&paper, "acm"), "B, A. n.d. T. arXiv preprint arXiv:1.");
        assert_eq!(citation(&paper, "mla"), "B, A \"T.\" arXiv preprint arXiv:1, n.d. Web.");
        assert_eq!(citation(&paper, "apa"), "B, A. (n.d.). T. arXiv preprint arXiv:1");
    }
}
