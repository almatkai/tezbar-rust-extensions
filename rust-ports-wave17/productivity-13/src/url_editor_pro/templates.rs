//! Templates such as `{{protocol}}://{{host}}{{path:*}}`, which make variants of an address.
use super::address::Parts;
use serde::{Deserialize, Serialize};

/// Longer paths get no more levels than this.
const MOST_LEVELS: usize = 100;
pub const MOST_VARIANTS: usize = 300;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub description: String,
    pub templates: Vec<String>,
    pub enabled: bool,
}

pub fn defaults() -> Vec<Group> {
    let group = |id: &str, name: &str, description: &str, templates: &[&str]| Group {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        templates: templates.iter().map(|template| (*template).to_owned()).collect(),
        enabled: true,
    };
    vec![
        group("shorten-url", "Shorten URL", "Only the host, and every shorter path", &["{{protocol}}://{{host}}", "{{protocol}}://{{host}}{{path:*}}"]),
        group("remove-query", "Remove Query Parameters", "The address without its query", &["{{protocol}}://{{host}}{{path}}", "{{protocol}}://{{host}}{{path:*}}"]),
        group("path-only", "Path Hierarchy", "Every level of the path", &["{{protocol}}://{{host}}{{path:*}}"]),
    ]
}

enum Token<'a> {
    Text(&'a str),
    /// Name and modifiers.
    Variable(&'a str, Vec<&'a str>),
}

/// The next variable: where it starts, what is in it, and where it ends.
fn variable(template: &str) -> Option<(usize, &str, usize)> {
    for (at, _) in template.match_indices("{{") {
        let inner = &template[at + 2..];
        let end = inner.find('}')?;
        if end > 0 && inner[end..].starts_with("}}") {
            return Some((at, &inner[..end], at + end + 4));
        }
    }
    None
}

fn tokens(template: &str) -> Vec<Token<'_>> {
    let (mut found, mut rest) = (vec![], template);
    while let Some((at, inner, end)) = variable(rest) {
        found.push(Token::Text(&rest[..at]));
        let mut parts = inner.split(':').map(str::trim);
        found.push(Token::Variable(parts.next().unwrap_or_default(), parts.collect()));
        rest = &rest[end..];
    }
    found.push(Token::Text(rest));
    found
}

/// Why a template cannot be used.
pub fn complaint(template: &str) -> Option<&'static str> {
    if template.trim().is_empty() {
        return Some("cannot be empty");
    }
    if template.matches("{{").count() != template.matches("}}").count() {
        return Some("has unmatched braces");
    }
    let blank = template.contains("{{}}") || tokens(template).iter().any(|token| matches!(token, Token::Variable("", _)));
    blank.then_some("has an empty variable")
}

/// The first `level` parts of a path. -1 is the whole path, -2 leaves out the last part.
fn shortened(segments: &[&str], level: i64) -> String {
    let all = i64::try_from(segments.len()).unwrap_or(i64::MAX);
    let kept = if level < 0 { all.saturating_add(level).saturating_add(1) } else { level }.clamp(0, all);
    format!("/{}", segments[..usize::try_from(kept).unwrap_or_default()].join("/"))
}

fn rendered(tokens: &[Token], parts: &Parts, url: &str, segments: &[&str], path: &str) -> String {
    let value = |name: &str, modifiers: &[&str]| match name {
        "url" => url.to_owned(),
        "protocol" => parts.scheme.clone(),
        "host" | "hostname" => parts.host.clone(),
        "port" => parts.port.clone().unwrap_or_default(),
        "query" => parts.query_text(),
        "hash" => parts.hash_text(),
        "path" => {
            let whole = |text: &&&str| text.strip_prefix('-').unwrap_or(text).bytes().all(|b| b.is_ascii_digit());
            match modifiers.iter().filter(whole).find_map(|level| level.parse().ok()) {
                Some(level) if !modifiers.contains(&"*") => shortened(segments, level),
                _ => path.to_owned(),
            }
        }
        _ => String::new(),
    };
    tokens
        .iter()
        .map(|token| match token {
            Token::Text(text) => (*text).to_owned(),
            Token::Variable(name, modifiers) => value(name, modifiers),
        })
        .collect()
}

/// The addresses one template gives, and whether they are the levels of the path.
fn render(template: &str, parts: &Parts, url: &str) -> (Vec<String>, bool) {
    let tokens = tokens(template);
    let segments: Vec<&str> = parts.path.split('/').filter(|part| !part.is_empty()).collect();
    if !tokens.iter().any(|token| matches!(token, Token::Variable(_, modifiers) if modifiers.contains(&"*"))) {
        let path = if parts.path.is_empty() { "/" } else { &parts.path };
        return (vec![rendered(&tokens, parts, url, &segments, path)], false);
    }
    let levels = segments.len().clamp(1, MOST_LEVELS);
    let level = |level: usize| rendered(&tokens, parts, url, &segments, &shortened(&segments, i64::try_from(level).unwrap_or(1)));
    ((1..=levels).map(level).collect(), true)
}

#[derive(Debug, PartialEq)]
pub struct Variant {
    pub url: String,
    pub origin: String,
}

/// All variants that the enabled groups give. An address that several templates give appears once.
pub fn variants(groups: &[Group], parts: &Parts, url: &str) -> Vec<Variant> {
    let mut found = Vec::<Variant>::new();
    for group in groups.iter().filter(|group| group.enabled) {
        for template in &group.templates {
            let (urls, levels) = render(template, parts, url);
            let origin = if levels { format!("{} · path hierarchy ({} levels)", group.name, urls.len()) } else { format!("{} · {template}", group.name) };
            for url in urls.into_iter().filter(|url| !url.is_empty()) {
                // As in the original the last template names itself.
                if let Some(known) = found.iter_mut().find(|known| known.url == url) {
                    known.origin.clone_from(&origin);
                } else if found.len() < MOST_VARIANTS {
                    found.push(Variant { url, origin: origin.clone() });
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::super::address::split;
    use super::*;

    fn urls(template: &str, url: &str) -> Vec<String> {
        render(template, &split(url).unwrap(), url).0
    }

    /// The results of the original's `renderTemplate` for the same input.
    #[test]
    fn templates_give_what_the_original_gives() {
        let url = "https://example.com:8080/a/b/c?x=1&y=2#top";
        for (template, expected) in [
            ("{{protocol}}://{{host}}", vec!["https://example.com"]),
            ("{{ protocol }}://{{hostname}}:{{port}}{{path}}", vec!["https://example.com:8080/a/b/c"]),
            ("{{path:2}}", vec!["/a/b"]),
            ("{{path:9}}", vec!["/a/b/c"]),
            ("{{path:0}}", vec!["/"]),
            ("{{path:-1}}", vec!["/a/b/c"]),
            ("{{path:-2}}", vec!["/a/b"]),
            ("{{path:-9}}", vec!["/"]),
            ("{{path:x}}", vec!["/a/b/c"]),
            ("{{host}}{{path:*}}{{query}}", vec!["example.com/a?x=1&y=2", "example.com/a/b?x=1&y=2", "example.com/a/b/c?x=1&y=2"]),
            ("{{url}} {{hash}} {{nothing}}.", vec!["https://example.com:8080/a/b/c?x=1&y=2#top #top ."]),
            ("no variable {{", vec!["no variable {{"]),
        ] {
            assert_eq!(urls(template, url), expected, "{template}");
        }
        assert_eq!(urls("{{host}}{{path:*}}", "https://a.b"), ["a.b/"]);
        assert_eq!(urls("{{host}}{{path}}", "https://a.b"), ["a.b/"]);
    }

    #[test]
    fn escapes_and_repeated_parameters_stay() {
        assert_eq!(urls("{{path:1}}{{query}}", "https://a.b/%D0%B9%20x/2?t=1&t=&u"), ["/%D0%B9%20x?t=1&t=&u"]);
        assert_eq!(urls("{{path}}", "https://a.b/Привет"), ["/Привет"]);
    }

    #[test]
    fn variants_appear_once() {
        let url = "https://a.b/x/y?q=1";
        let found = variants(&defaults(), &split(url).unwrap(), url);
        let shown: Vec<&str> = found.iter().map(|variant| variant.url.as_str()).collect();
        assert_eq!(shown, ["https://a.b", "https://a.b/x", "https://a.b/x/y"]);
        assert_eq!((found[0].origin.as_str(), found[2].origin.as_str()), ("Shorten URL · {{protocol}}://{{host}}", "Path Hierarchy · path hierarchy (2 levels)"));
        let off: Vec<Group> = defaults().into_iter().map(|group| Group { enabled: false, ..group }).collect();
        assert!(variants(&off, &split(url).unwrap(), url).is_empty());
        let long = format!("https://a.b/{}", "x/".repeat(2000));
        assert_eq!(variants(&defaults(), &split(&long).unwrap(), &long).len(), MOST_LEVELS + 2);
    }

    #[test]
    fn templates_are_checked() {
        for (template, part) in [(" ", "empty"), ("{{a}", "unmatched"), ("{{ }}", "empty variable"), ("{{}}", "empty variable"), ("{{:2}}", "empty variable")] {
            assert!(complaint(template).unwrap().contains(part), "{template}");
        }
        assert_eq!((complaint("{{host}}"), complaint("fixed")), (None, None));
    }
}
