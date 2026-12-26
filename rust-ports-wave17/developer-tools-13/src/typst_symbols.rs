//! Typst symbols and emoji by name. The table comes from the original's own file at a fixed
//! revision; it is fetched once and kept in the extension's folder.
use crate::{files::{self, Public}, kit::{self, text, After, App, Fault, Page, Row, View}, script};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

const SOURCE: Public = Public {
    name: "typst-symbols.ts",
    path: "typst-symbols/src/symbols.ts",
    limit: 2 * 1024 * 1024,
    good: |raw| symbols(raw).is_some_and(|all| all.len() >= 500),
};
/// Longer queries are only looked up as they are.
const FUZZY: usize = 32;

/// Whether anything of the text can be seen.
fn visible(text: &str) -> bool {
    text.chars().any(|c| !c.is_whitespace() && !c.is_control() && !matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fffd}'))
}

fn symbols(raw: &str) -> Option<Vec<Value>> {
    let (_, list) = raw.split_once("SymbolList: Command[] =")?;
    let list = script::read(list)?;
    let one = |entry: &Value| {
        let (command, preview) = (text(entry, "command"), text(entry, "preview"));
        let about = kit::strings(&entry["descriptions"]);
        let latex: Vec<&String> = about.iter().filter(|name| name.starts_with('\\')).collect();
        (!command.is_empty()).then(|| json!({"command": command, "title": if visible(preview) { preview } else { command }, "about": about.join("; "), "latex": latex}))
    };
    Some(kit::array(&list).iter().filter_map(one).collect())
}

/// How many letters have to change until `needle` is somewhere in `hay`.
fn distance(needle: &[char], hay: &str) -> usize {
    let mut column: Vec<usize> = (0..=needle.len()).collect();
    let mut best = needle.len();
    for c in hay.chars() {
        let mut before = 0; // a match may start anywhere
        for (at, wanted) in needle.iter().enumerate() {
            let changed = before + usize::from(*wanted != c);
            before = column[at + 1];
            column[at + 1] = changed.min(before + 1).min(column[at] + 1);
        }
        best = best.min(column[needle.len()]);
    }
    best
}

/// Exact names, names that start with the query, names that contain it, then similar ones.
fn found(all: &[Value], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (0..all.len()).collect();
    }
    let needle: Vec<char> = query.chars().collect();
    let mut hits: Vec<(usize, usize, usize)> = vec![];
    for (at, symbol) in all.iter().enumerate() {
        let command = text(symbol, "command").to_lowercase();
        let latex: Vec<String> = kit::strings(&symbol["latex"]).iter().map(|name| name.to_lowercase()).collect();
        let in_latex = query.starts_with('\\') && latex.iter().any(|name| name.contains(&query));
        let names = if in_latex { &latex[..] } else { std::slice::from_ref(&command) };
        let size = command.chars().count();
        let title = text(symbol, "title").to_lowercase();
        if names.contains(&query) || (!in_latex && title == query) {
            hits.push((0, 0, at));
        } else if names.iter().any(|name| name.starts_with(&query)) {
            hits.push((1, size, at));
        } else if names.iter().any(|name| name.contains(&query)) {
            hits.push((2, size, at));
        } else if needle.len() <= FUZZY {
            // A name counts for more than a description.
            let about = text(symbol, "about").to_lowercase();
            let fields = latex.iter().map(|name| (0, name)).chain([(1, &command), (2, &title), (3, &about)]);
            let near = fields.map(|(rank, field)| (distance(&needle, field), rank)).filter(|(errors, _)| errors * 5 <= needle.len() * 2).min();
            hits.extend(near.map(|(errors, rank)| (3 + errors * 4 + rank, size, at)));
        }
    }
    hits.sort_unstable();
    hits.into_iter().map(|(_, _, at)| at).collect()
}

struct Typst;

impl App for Typst {
    fn home(&self, _: &Value) -> Value {
        kit::listing("symbols", json!({}))
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let raw = files::public(&ctx.paths.data_dir, &SOURCE).await?;
        screen["rows"] = symbols(&raw).ok_or_else(|| kit::unreadable("The file server"))?.into();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let all = kit::array(&screen["rows"]);
        let found = found(all, text(screen, "query"));
        let shown = kit::shown(screen);
        let mut children = vec![];
        for at in found.iter().take(shown) {
            let (symbol, id) = (&all[*at], at.to_string());
            let command = text(symbol, "command");
            let actions = vec![kit::copy(view, "Copy to Clipboard", command, "Copied to Clipboard")];
            children.push(Row { id: &id, title: text(symbol, "title"), subtitle: text(symbol, "about"), accessories: vec![kit::note(command)], actions, ..Row::default() }.build());
        }
        if children.is_empty() {
            children.push(kit::nothing(screen, "No Symbols", "", &[]));
        }
        Page::new("Search Symbols", kit::searchable(screen, "Search Typst Symbols", found.len() > shown, children))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Typst, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &str = "type X = {};\nconst SymbolList: Command[] = [\n\
        { command: \"alpha\", preview: \"α\", descriptions: [\"alpha\", \"Greek Small Letter Alpha\", \"\\\\alpha\"], example: \"alpha\" },\n\
        { command: \"alpha.alt\", preview: \"ϰ\", descriptions: [\"alternate\"], example: \"x\", variants: [{ command: \"a\", example: \"b\" }] },\n\
        { command: \"in\", preview: \"∈\", descriptions: [\"Element Of\", \"\\\\in\", \"\\\\isin\"], example: \"in\" },\n\
        { command: \"zwj\", preview: \"\u{200d}\", descriptions: [\"Joiner\"], example: \"zwj\" }, { descriptions: [] },\n];\nexport default SymbolList;";

    #[test]
    fn the_table_is_read() {
        let all = symbols(RAW).unwrap();
        let shown: Vec<(&str, &str)> = all.iter().map(|one| (text(one, "command"), text(one, "title"))).collect();
        assert_eq!(shown, [("alpha", "α"), ("alpha.alt", "ϰ"), ("in", "∈"), ("zwj", "zwj")]);
        assert_eq!((text(&all[0], "about"), &all[2]["latex"]), ("alpha; Greek Small Letter Alpha; \\alpha", &json!(["\\in", "\\isin"])));
        assert!(symbols("<html>").is_none());
    }

    #[test]
    fn better_matches_come_first() {
        let all = symbols(RAW).unwrap();
        let names = |query: &str| -> Vec<String> { found(&all, query).into_iter().map(|at| text(&all[at], "command").to_owned()).collect() };
        assert_eq!(names("").len(), 4);
        assert_eq!(names("Alpha"), ["alpha", "alpha.alt"]);
        assert_eq!(names("α"), ["alpha"]);
        assert_eq!(names("\\in")[0], "in");
        assert_eq!(names("\\is")[0], "in");
        assert_eq!(names("alpah")[0], "alpha");
        assert_eq!(names("greek")[0], "alpha");
        assert!(names("qqqqqq").is_empty() && names(&"Ж🦔".repeat(5000)).is_empty());
    }

    #[test]
    fn distances_count_changed_letters() {
        for (needle, hay, expected) in [("abc", "xxabcxx", 0), ("abc", "xxabxx", 1), ("abc", "", 3), ("", "abc", 0), ("мир", "мор", 1)] {
            assert_eq!(distance(&needle.chars().collect::<Vec<_>>(), hay), expected, "{needle} {hay}");
        }
    }
}
