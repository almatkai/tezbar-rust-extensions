//! Which documentation page a few typed letters mean.
use serde_json::{json, Value};
use tezbar_port_kit::ui;

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub path: String,
    pub title: String,
    pub kind: String,
    pub icon: String,
    pub summary: String,
    pub score: f64,
}

impl Hit {
    pub fn read(value: &Value) -> Option<Self> {
        let path = ui::clean_line(ui::text(value, "path"), 400);
        if path.is_empty() || path.starts_with('/') || path.contains(['\\', '?', '#']) || path.split('/').any(|part| part == "..") {
            return None;
        }
        let title = ui::clean_line(ui::text(value, "title"), 200);
        Some(Self {
            title: if title.is_empty() { path.clone() } else { title },
            kind: ui::clean_line(ui::text(value, "nodeType"), 60),
            icon: ui::clean_line(ui::text(value, "icon"), 200),
            summary: ui::clean_line(ui::text(value, "summary"), 400),
            score: value["score"].as_f64().filter(|s| s.is_finite()).unwrap_or(0.0),
            path,
        })
    }

    pub fn save(&self) -> Value {
        json!({"path": self.path, "title": self.title, "nodeType": self.kind, "icon": self.icon})
    }

    /// The kind shown beside the title. Shelf pages have no node type of their own.
    pub fn label(&self) -> &str {
        let guide = ["shelf/index", "shelf/customize", "shelf/config_file"].contains(&self.path.as_str());
        if self.kind.is_empty() && self.path.starts_with("shelf/") && !guide { "Shelf tool" } else { &self.kind }
    }

    /// How likely this sort of page is the one that was meant, up to 1.
    pub fn weight(&self) -> f64 {
        let path = self.path.as_str();
        let reference = ["nodes/", "vex/", "expressions/", "commands/", "hom/"];
        match path {
            _ if path.starts_with("examples/") || path.contains("/examples/") => 0.55,
            _ if path == "index" || path.ends_with("/index") => 0.6,
            _ if path.starts_with("shelf/") => 0.7,
            // A trailing dash marks the page of an older version of a node.
            _ if path.ends_with('-') => 0.8,
            _ if path.starts_with("nodes/sop/") => 1.0,
            _ if reference.iter().any(|start| path.starts_with(start)) => 0.97,
            _ => 0.9,
        }
    }
}

/// A page prepared for matching: everything that does not depend on the query.
pub struct Page {
    pub hit: Hit,
    path: String,
    title: String,
    leaf: String,
    packed: String,
    order: usize,
    /// Letters and word starts of the title and the last part of the path.
    names: Option<[Letters; 2]>,
}

impl Page {
    pub fn new(hit: Hit) -> Self {
        let path = hit.path.to_lowercase();
        let title = hit.title.to_lowercase();
        let last = hit.path.rsplit('/').next().unwrap_or_default();
        let area = path.split('/').next().unwrap_or_default();
        let areas = ["nodes", "vex", "hom", "expressions", "commands"];
        let place = areas.iter().position(|a| *a == area);
        let index = path.ends_with("/index");
        let words: Vec<&str> = hit.title.split_whitespace().collect();
        // Nobody abbreviates the version in "Copy to Points 2.0".
        let version = words.len() > 1 && words.last().is_some_and(|w| w.chars().all(|c| c.is_ascii_digit() || c == '.'));
        let named = words[..words.len() - usize::from(version)].join(" ");
        Self {
            leaf: path.rsplit('/').next().unwrap_or_default().to_owned(),
            packed: title.split_whitespace().collect(),
            order: place.unwrap_or(9) + if index { 10 } else { 0 },
            names: (place.is_some() && !index).then(|| [Letters::new(&named), Letters::new(last)]),
            path,
            title,
            hit,
        }
    }

    fn score(&self, query: &str, tight: &str, words: &[&str]) -> u32 {
        if self.path == query {
            1000
        } else if self.leaf == tight || self.packed == tight {
            900
        } else if self.leaf.starts_with(tight) || self.packed.starts_with(tight) {
            700
        } else if self.path.starts_with(query) {
            600
        } else if self.title.contains(query) {
            400
        } else if self.path.contains(query) {
            300
        } else if words.len() > 1 && words.iter().all(|word| self.title.contains(word) || self.path.contains(word)) {
            200
        } else {
            0
        }
    }
}

struct Letters(Vec<(char, bool)>);

impl Letters {
    fn new(name: &str) -> Self {
        let mut letters = vec![];
        let mut before = ' ';
        for c in name.chars() {
            if c.is_ascii_alphanumeric() {
                let start = !before.is_ascii_alphanumeric() || (c.is_ascii_uppercase() && !before.is_ascii_uppercase());
                letters.push((c.to_ascii_lowercase(), start));
            }
            before = c;
        }
        Self(letters)
    }

    /// How well `query` abbreviates this name. The first letter has to start a word; tight
    /// runs, covering much of the name and landing on word starts all count.
    fn abbreviated(&self, query: &[char]) -> Option<f64> {
        let mut best: Option<f64> = None;
        for (start, (letter, opens)) in self.0.iter().enumerate() {
            if !opens || Some(letter) != query.first() {
                continue;
            }
            let (mut matched, mut openings, mut end) = (0, 0, start);
            for (index, (letter, opens)) in self.0.iter().enumerate().skip(start) {
                if query.get(matched) == Some(letter) {
                    matched += 1;
                    openings += usize::from(*opens);
                    end = index + 1;
                }
            }
            if matched < query.len() {
                break;
            }
            let length = query.len() as f64;
            let value = length / (end - start) as f64 * length / self.0.len() as f64 * (1.0 + openings as f64 / length);
            best = Some(best.map_or(value, |old| old.max(value)));
        }
        best
    }
}

/// The best pages for `query`, by title and path only.
pub fn titles<'a>(pages: impl Iterator<Item = &'a Page>, query: &str, limit: usize) -> Vec<&'a Hit> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return vec![];
    }
    let words: Vec<&str> = query.split_whitespace().collect();
    let tight = words.concat();
    let letters: Vec<char> = tight.chars().collect();
    let abbreviation = words.len() == 1 && letters.len() > 2;
    let (mut found, mut guessed) = (vec![], vec![]);
    for page in pages {
        let score = page.score(&query, &tight, &words);
        if score > 0 {
            found.push((score, page));
        }
        if let Some(names) = page.names.as_ref().filter(|_| abbreviation) {
            let value = names.iter().filter_map(|name| name.abbreviated(&letters)).fold(0.0, f64::max);
            if value > 0.0 {
                guessed.push((value * page.hit.weight(), &page.hit));
            }
        }
    }
    found.sort_by(|(a, first), (b, second)| {
        b.cmp(a)
            .then(second.hit.weight().total_cmp(&first.hit.weight()))
            .then(first.order.cmp(&second.order))
            .then(first.path.len().cmp(&second.path.len()))
    });
    // An abbreviation only counts when the letters did not name a page.
    let named = found.first().is_some_and(|(score, _)| *score >= 600);
    let mut hits: Vec<&Hit> = vec![];
    if !named {
        guessed.sort_by(|(a, _), (b, _)| b.total_cmp(a));
        hits.extend(guessed.into_iter().take(limit).map(|(_, hit)| hit));
    }
    for (_, page) in found {
        if hits.len() >= limit {
            break;
        }
        if named || !hits.iter().any(|hit| hit.path == page.hit.path) {
            hits.push(&page.hit);
        }
    }
    hits
}

/// Whether the query is a whole title with more words before or after it.
fn names_page(query: &str, title: &str) -> bool {
    let (query, title) = (query.to_lowercase(), title.to_lowercase());
    let query: Vec<&str> = query.split_whitespace().collect();
    let title: Vec<&str> = title.split_whitespace().collect();
    !title.is_empty() && query.len() > title.len() && (query.starts_with(&title) || query.ends_with(&title))
}

/// Title matches, then up to six pages that contain the words in their text.
pub fn combine(titles: Vec<&Hit>, mut bodies: Vec<Hit>, query: &str) -> Vec<Hit> {
    bodies.sort_by(|a, b| (b.score * b.weight()).total_cmp(&(a.score * a.weight())));
    bodies.truncate(6);
    let typed = query.to_lowercase();
    let mut hits: Vec<Hit> = vec![];
    // "box size" means the Box page, which the text search ranks first.
    if !titles.iter().any(|hit| hit.title.to_lowercase().starts_with(&typed)) {
        hits.extend(bodies.iter().find(|hit| names_page(query, &hit.title)).cloned());
    }
    for hit in titles.into_iter().chain(&bodies) {
        if !hits.iter().any(|known| known.path == hit.path) {
            hits.push(hit.clone());
        }
    }
    hits
}

pub enum Scope {
    All,
    History,
    Under(&'static str),
}

impl Scope {
    /// Splits `sop: copy` into the part of the docs and the words.
    pub fn split(query: &str) -> (Self, &str) {
        let Some((key, words)) = query.split_once(':') else { return (Self::All, query.trim()) };
        let scope = match key.trim().to_ascii_lowercase().as_str() {
            "h" | "history" => Self::History,
            "v" | "vex" => Self::Under("vex/functions/"),
            "vop" => Self::Under("nodes/vop/"),
            "sop" => Self::Under("nodes/sop/"),
            "lop" => Self::Under("nodes/lop/"),
            "dop" => Self::Under("nodes/dop/"),
            "cop" => Self::Under("nodes/cop/"),
            "obj" => Self::Under("nodes/obj/"),
            "rop" | "out" => Self::Under("nodes/out/"),
            "chop" => Self::Under("nodes/chop/"),
            "top" => Self::Under("nodes/top/"),
            "apex" => Self::Under("nodes/apex/"),
            "e" | "exp" | "expr" => Self::Under("expressions/"),
            "py" | "hom" => Self::Under("hom/"),
            "hs" | "hscript" => Self::Under("commands/"),
            "ex" | "example" => Self::Under("examples/"),
            _ => return (Self::All, query.trim()),
        };
        (scope, words.trim())
    }

    pub fn contains(&self, path: &str) -> bool {
        match self {
            Self::Under(start) => path.starts_with(start),
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages() -> Vec<Page> {
        [
            ("nodes/lop/copytopoints", "Copy to Points"),
            ("nodes/sop/copytopoints", "Copy to Points 2.0"),
            ("nodes/sop/copytopoints-", "Copy to Points"),
            ("nodes/sop/adaptiveprune", "Adaptive Prune"),
            ("hom/hou/loadPreferences", "hou.loadPreferences"),
            ("vex/functions/point", "point"),
            ("nodes/sop/index", "Geometry nodes"),
            ("shelf/box", "Box"),
            ("nodes/sop/box", "Box"),
        ]
        .into_iter()
        .filter_map(|(path, title)| Hit::read(&json!({"path": path, "title": title})))
        .map(Page::new)
        .collect()
    }

    fn found(query: &str) -> Vec<String> {
        titles(pages().iter(), query, 30).into_iter().map(|hit| hit.path.clone()).collect()
    }

    #[test]
    fn names_come_before_parts() {
        assert_eq!(found("box"), ["nodes/sop/box", "shelf/box"]);
        assert_eq!(found("Copy to Points")[..2], ["nodes/sop/copytopoints", "nodes/lop/copytopoints"]);
        assert_eq!(found("points copy").len(), 3);
        assert_eq!(found("hom/hou/loadpreferences"), ["hom/hou/loadPreferences"]);
    }

    #[test]
    fn abbreviations_start_at_words() {
        assert_eq!(found("adpr"), ["nodes/sop/adaptiveprune", "hom/hou/loadPreferences"]);
        assert_eq!(found("cptp")[0], "nodes/sop/copytopoints");
        assert!(found("zz").is_empty());
        assert!(found("привет 😀").is_empty());
        assert!(found("  ").is_empty());
    }

    #[test]
    fn text_matches_follow() {
        let pages = pages();
        let body = |path: &str, title: &str, score: f64| Hit::read(&json!({"path": path, "title": title, "score": score})).unwrap();
        let bodies = vec![body("examples/x", "Example", 9.0), body("nodes/sop/box", "Box", 8.0)];
        let hits = combine(titles(pages.iter(), "box size", 30), bodies, "box size");
        assert_eq!(hits.iter().map(|h| h.path.as_str()).collect::<Vec<_>>(), ["nodes/sop/box", "examples/x"]);
    }

    #[test]
    fn scopes_and_bad_paths() {
        assert!(matches!(Scope::split("V: point"), (Scope::Under("vex/functions/"), "point")));
        assert!(matches!(Scope::split("h:"), (Scope::History, "")));
        assert!(matches!(Scope::split("std::sort"), (Scope::All, "std::sort")));
        for path in ["", "../x", "/x", "a\\b", "a?b", "a/../b"] {
            assert!(Hit::read(&json!({"path": path})).is_none(), "{path}");
        }
        assert_eq!(Hit::read(&json!({"path": "shelf/box"})).unwrap().label(), "Shelf tool");
    }
}
