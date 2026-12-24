//! Open Props variables and colors, read from the CSS files of the current npm release.
use crate::shared::{self, Memory, Place, ACT, DAY, MORE, REFRESH, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const PACKAGE: &str = "https://unpkg.com/open-props@";
const SITE: &str = "https://open-props.style/";
const PAGE: usize = 100;
/// unpkg can be slow with a file it has not served for a while.
const WAIT: u64 = 60;

/// The heading, and the file of the package without `.min.css`.
const FILES: &[(&str, &str)] = &[
    ("Animations", "animations"),
    ("Aspects", "aspects"),
    ("Borders", "borders"),
    ("Colors", "colors"),
    ("Durations", "durations"),
    ("Easings", "easings"),
    ("Gradients", "gradients"),
    ("Masks (Edges)", "masks.edges"),
    ("Masks (Corner Cuts)", "masks.corner-cuts"),
    ("Media", "media"),
    ("Shadows", "shadows"),
    ("Sizes", "sizes"),
    ("Typography", "fonts"),
    ("Z-Index", "zindex"),
    ("Brand Colors", "brand-colors"),
    ("Palette Colors", "palette"),
];

#[derive(Debug, PartialEq)]
struct Variable {
    group: String,
    name: String,
    value: String,
}

struct Catalog {
    version: String,
    variables: Vec<Variable>,
}

// ---------------------------------------------------------------- Reading CSS

/// The text without comments and without blocks for special conditions, such as dark mode,
/// where the same names get other values.
fn without_conditions(css: &str) -> String {
    let mut plain = String::with_capacity(css.len());
    let mut rest = css;
    while let Some((before, after)) = rest.split_once("/*") {
        plain.push_str(before);
        rest = after.split_once("*/").map_or("", |(_, after)| after);
    }
    plain.push_str(rest);
    let mut out = String::with_capacity(plain.len());
    let mut rest = plain.as_str();
    while let Some(at) = ["@media", "@supports"].iter().filter_map(|word| rest.find(word)).min() {
        out.push_str(&rest[..at]);
        let mut depth = 0;
        let end = rest[at..].char_indices().find_map(|(index, c)| {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                ';' if depth == 0 => return Some(index + 1),
                _ => {}
            }
            (c == '}' && depth == 0).then_some(index + 1)
        });
        rest = end.map_or("", |end| &rest[at + end..]);
    }
    out.push_str(rest);
    out
}

/// Reads `--name: value` declarations and `@custom-media --name (condition)` rules. Quotes and brackets can hold a `;` or `}`.
fn declarations(css: &str) -> Vec<(String, String)> {
    let css = without_conditions(css);
    let mut found: Vec<(String, String)> = vec![];
    let mut rest = css.as_str();
    while let Some(at) = rest.find("--") {
        let before = rest[..at].trim_end();
        let media = before.ends_with("@custom-media");
        let starts = media || before.is_empty() || before.ends_with(['{', ';', '}']);
        rest = &rest[at..];
        let length = rest.find(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_')).unwrap_or(rest.len());
        let (name, after) = rest.split_at(length);
        let body = if media { Some(after) } else { after.trim_start().strip_prefix(':') };
        let Some(body) = body.filter(|_| starts && length > 2) else {
            rest = after;
            continue;
        };
        let (mut quote, mut depth) = (None, 0_i32);
        let end = body.char_indices().find_map(|(index, c)| {
            match (quote, c) {
                (Some(q), _) if q == c => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(c),
                (None, '(') => depth += 1,
                (None, ')') => depth -= 1,
                (None, ';' | '}') if depth <= 0 => return Some(index),
                _ => {}
            }
            None
        });
        let end = end.unwrap_or(body.len());
        let value = ui::clean_line(&body[..end], 4000);
        if !value.is_empty() && !found.iter().any(|(known, _)| known == name) {
            found.push((name.to_owned(), value));
        }
        // The delimiter stays, because the next name is recognised by it.
        rest = &body[end..];
    }
    found
}

fn has_variables(bytes: &[u8]) -> bool {
    !declarations(&String::from_utf8_lossy(bytes)).is_empty()
}

// ---------------------------------------------------------------- Downloads

static VARIABLES: Memory<Catalog> = Memory::new();
static COLORS: Memory<Catalog> = Memory::new();

fn has_version(bytes: &[u8]) -> bool {
    read_version(bytes).is_some()
}

fn read_version(bytes: &[u8]) -> Option<String> {
    let version = serde_json::from_slice::<Value>(bytes).ok()?["version"].as_str()?.to_owned();
    let plain = version.len() <= 40 && version.starts_with(|c: char| c.is_ascii_digit());
    (plain && version.bytes().all(|b| b.is_ascii_alphanumeric() || b"-.+".contains(&b))).then_some(version)
}

async fn file(ctx: &ExtensionContext, version: &str, name: &str) -> Result<shared::Stored, String> {
    let address = format!("{version}/{name}.min.css");
    // A released file never changes, so it is kept for a year and not asked for again on refresh.
    let place = Place { folder: "css", name: &address, max_age: 365 * DAY };
    shared::fetch(ctx, place, false, web::Request::get(format!("{PACKAGE}{address}")).follow().timeout(WAIT), has_variables).await
}

async fn version(ctx: &ExtensionContext, force: bool) -> Result<(String, Option<String>), String> {
    let request = web::Request::get(format!("{PACKAGE}1/?meta")).follow().timeout(WAIT);
    let place = Place { folder: "version", name: "1", max_age: DAY };
    let stored = shared::fetch(ctx, place, force, request, has_version).await?;
    let version = read_version(&stored.bytes).ok_or("The package version could not be read")?;
    Ok((version, stored.notice))
}

async fn all_variables(ctx: &ExtensionContext, force: bool) -> Result<(Catalog, Option<String>), String> {
    let (version, mut notice) = version(ctx, force).await?;
    let mut running = tokio::task::JoinSet::new();
    for (at, (group, name)) in FILES.iter().enumerate() {
        let (ctx, version) = (ctx.clone(), version.clone());
        running.spawn(async move { (at, *group, file(&ctx, &version, name).await) });
    }
    let mut parts = vec![];
    let mut problem = None;
    while let Some(done) = running.join_next().await {
        match done {
            Ok((at, group, Ok(stored))) => parts.push((at, group, declarations(&String::from_utf8_lossy(&stored.bytes)))),
            Ok((_, group, Err(reason))) => problem = Some((group, reason)),
            Err(_) => {}
        }
    }
    if let Some((group, reason)) = problem {
        if parts.is_empty() {
            return Err(reason);
        }
        notice = Some(format!("{group} did not load. {reason}"));
    }
    parts.sort_by_key(|(at, _, _)| *at);
    let variables = parts
        .into_iter()
        .flat_map(|(_, group, found)| found.into_iter().map(move |(name, value)| Variable { group: group.into(), name, value }))
        .collect();
    Ok((Catalog { version, variables }, notice))
}

async fn all_colors(ctx: &ExtensionContext, force: bool) -> Result<(Catalog, Option<String>), String> {
    let (version, notice) = version(ctx, force).await?;
    let stored = file(ctx, &version, "colors").await?;
    let variables: Vec<Variable> = declarations(&String::from_utf8_lossy(&stored.bytes))
        .into_iter()
        .filter_map(|(name, value)| {
            let (group, _) = name.strip_prefix("--")?.rsplit_once('-')?;
            is_color(&value).then(|| Variable { group: capitalised(group), name: name.clone(), value })
        })
        .collect();
    if variables.is_empty() {
        return Err("The color file has no colors".into());
    }
    Ok((Catalog { version, variables }, notice))
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

fn is_color(value: &str) -> bool {
    value.strip_prefix('#').is_some_and(|hex| matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Exact names first, then names that start with the words, then the rest.
fn matches<'a>(variables: &'a [Variable], query: &str) -> Vec<&'a Variable> {
    let query = query.to_lowercase();
    let bare = query.trim_start_matches("var(").trim_end_matches(')').trim_start_matches('-').trim();
    if bare.is_empty() {
        return variables.iter().collect();
    }
    let rank = |variable: &Variable| {
        let name = variable.name.trim_start_matches('-').to_lowercase();
        let all = format!("{} {} {}", name, variable.value.to_lowercase(), variable.group.to_lowercase());
        if name == bare {
            Some(0)
        } else if name.starts_with(bare) {
            Some(1)
        } else if bare.split_whitespace().all(|word| all.contains(word)) {
            Some(2)
        } else {
            None
        }
    };
    let mut found: Vec<(i32, &Variable)> = variables.iter().filter_map(|v| Some((rank(v)?, v))).collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, variable)| variable).collect()
}

// ---------------------------------------------------------------- Screens

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut force = false;
    match op {
        RUN => *state = json!({"query": shared::typed(payload), "shown": PAGE}),
        SEARCH => {
            state["query"] = json!(shared::typed(payload));
            state["shown"] = json!(PAGE);
        }
        MORE => state["shown"] = json!(state["shown"].as_u64().unwrap_or(0).saturating_add(PAGE as u64)),
        REFRESH => force = true,
        ACT => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if verb == "refresh" {
                    force = true;
                } else if let Some(done) = shared::common(ctx, &verb, &data).await {
                    return done;
                }
            }
        }
        _ => {}
    }
    let colors = command == "search-colors";
    let key = ctx.paths.data_dir.display().to_string();
    let loaded = if colors {
        COLORS.load(&key, force, all_colors(ctx, force)).await
    } else {
        VARIABLES.load(&key, force, all_variables(ctx, force)).await
    };
    Ok(screen(colors, loaded, state))
}

fn screen(colors: bool, loaded: Result<shared::Loaded<Catalog>, String>, state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let shown = usize::try_from(state["shown"].as_u64().unwrap_or(PAGE as u64)).unwrap_or(PAGE);
    let kind = if colors { "Grid" } else { "List" };
    let title = if colors { "Open Props Colors" } else { "Open Props Variables" };
    let mut view = ui::View::default();
    let mut children = vec![];
    let mut more = false;
    match &loaded {
        Err(reason) => {
            let site = view.action("Open Open Props", "open", SITE);
            let mut empty = shared::trouble(&mut view, "Open Props did not load", reason, &[site]);
            empty["type"] = json!(format!("{kind}.EmptyView"));
            children.push(empty);
        }
        Ok(loaded) => {
            let found = matches(&loaded.data.variables, &query);
            more = found.len() > shown;
            if let Some(reason) = loaded.notice.as_ref().filter(|_| !colors) {
                children.push(shared::stale_row(&mut view, reason));
            }
            if found.is_empty() {
                let refresh = view.action("Refresh", "refresh", Value::Null);
                let kind = format!("{kind}.EmptyView");
                children.push(ui::empty(&kind, "Nothing found", "Try part of a name, such as blue or shadow.", &[refresh]));
            }
            let mut sections: Vec<(&str, Vec<Value>)> = vec![];
            for variable in found.into_iter().take(shown) {
                let item = item(&mut view, variable, colors);
                match sections.iter_mut().find(|(group, _)| *group == variable.group) {
                    Some((_, items)) => items.push(item),
                    None => sections.push((&variable.group, vec![item])),
                }
            }
            let section = |(group, items)| ui::node(&format!("{kind}.Section"), json!({"title": group}), items);
            children.extend(sections.into_iter().map(section));
        }
    }
    let version = loaded.as_ref().map_or("", |loaded| &loaded.data.version);
    let placeholder = if version.is_empty() { "Search Open Props".to_owned() } else { format!("Search Open Props {version}") };
    let mut root = shared::search_list(kind, &query, &placeholder, children);
    root["props"]["__hasMore"] = json!(more);
    if colors {
        root["props"]["columns"] = json!(7);
    }
    let mut reply = view.finish(state, title, root);
    // A grid has no place for a row of text, so an older copy is announced instead.
    if let Some(reason) = loaded.ok().and_then(|loaded| loaded.notice).filter(|_| colors) {
        reply = shared::with_toast(reply, "Showing a saved copy", &reason, false);
    }
    reply
}

fn item(view: &mut ui::View, variable: &Variable, colors: bool) -> Value {
    let (name, value) = (variable.name.as_str(), variable.value.as_str());
    let call = format!("var({name})");
    let ids = vec![
        view.action("Paste Variable", "paste", name),
        view.action("Paste as var()", "paste", call.as_str()),
        view.action("Copy Variable", "copy", name),
        view.action("Copy as var()", "copy", call),
        view.action("Paste Value", "paste", value),
        view.action("Copy Value", "copy", value),
        view.action("Refresh", "refresh", Value::Null),
    ];
    if colors {
        let props = json!({"id": name, "title": name.trim_start_matches('-'), "subtitle": value, "content": {"color": value}, "actionIds": ids});
        return ui::node("Grid.Item", props, vec![]);
    }
    let mut row = ui::list_item(name, name, &ui::clean_line(value, 300), None, ids);
    row["props"]["icon"] = if is_color(value) { json!({"source": "Circle", "tintColor": value}) } else { json!("Code") };
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(css: &str) -> Vec<(String, String)> {
        declarations(css)
    }

    #[test]
    fn declarations_are_read() {
        let css = ":where(html){--gray-0:#f8f9fa;--gray-1: #f1f3f5 ;--font:\"A;b}\",serif;--shadow:0 1px hsl(var(--c)/var(--d));--last:url(a;b)}\
            @media (prefers-color-scheme:dark){:where(html){--gray-0:#000;--only-dark:1}}/* --no: 1; */.a{--after:2}";
        let expected = [
            ("--gray-0", "#f8f9fa"),
            ("--gray-1", "#f1f3f5"),
            ("--font", "\"A;b}\",serif"),
            ("--shadow", "0 1px hsl(var(--c)/var(--d))"),
            ("--last", "url(a;b)"),
            ("--after", "2"),
        ];
        assert_eq!(pairs(css), expected.map(|(n, v)| (n.to_owned(), v.to_owned())));
        for bad in ["", "--", "--a", "--a:", "@media", "@media {", "/* open", "a{--имя:🙂", "<html>--x--</html>"] {
            pairs(bad);
        }
        assert_eq!(pairs("a{--имя:🙂"), [("--имя".to_owned(), "🙂".to_owned())]);
        assert!(!has_variables(b"<html>Not found</html>"));
    }

    #[test]
    fn media_conditions_are_read() {
        let css = "@custom-media --OSdark        (prefers-color-scheme: dark);@custom-media --md-only (width >= 1px) and (width < 2px);";
        let expected = [("--OSdark", "(prefers-color-scheme: dark)"), ("--md-only", "(width >= 1px) and (width < 2px)")];
        assert_eq!(pairs(css), expected.map(|(n, v)| (n.to_owned(), v.to_owned())));
    }

    #[test]
    fn keyframes_between_variables_are_kept_out() {
        let css = ":where(html){--animation-spin:spin 2s linear infinite}@keyframes spin{to{transform:rotate(1turn)}}";
        assert_eq!(pairs(css).len(), 1);
    }

    #[test]
    fn versions_and_colors_are_checked() {
        assert_eq!(read_version(br#"{"version":"1.7.23"}"#).as_deref(), Some("1.7.23"));
        for bad in [&b"{}"[..], b"x", br#"{"version":"../x"}"#, br#"{"version":"1/../../x"}"#] {
            assert_eq!(read_version(bad), None);
        }
        assert!(is_color("#fff") && is_color("#f8f9fa") && !is_color("#zzz") && !is_color("red") && !is_color("#é1"));
    }

    #[test]
    fn exact_names_come_first() {
        let variable = |name: &str, value: &str| Variable { group: "G".into(), name: name.into(), value: value.into() };
        let all = [variable("--size-10", "1rem"), variable("--font-size-1", "2rem"), variable("--size-1", "3rem")];
        let find = |query: &str| matches(&all, query).iter().map(|v| v.name.as_str()).collect::<Vec<_>>();
        assert_eq!(find("size-1"), ["--size-1", "--size-10", "--font-size-1"]);
        assert_eq!(find("var(--size-1)"), ["--size-1", "--size-10", "--font-size-1"]);
        assert_eq!(find("2rem font"), ["--font-size-1"]);
        assert_eq!(find("--").len(), 3);
        assert!(find("цвет 🙂").is_empty());
    }
}
