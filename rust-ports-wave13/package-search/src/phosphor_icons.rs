//! Phosphor Icons: browse the icon family in six weights and copy an icon as a name, SVG or markup.
//! The catalog and the drawings come from the `@phosphor-icons/core` npm package at run time.
use crate::kit::{self, Catalog, IconFile, Loaded, Window};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const PACKAGE: &str = "@phosphor-icons/core";
/// Drawings as plain strokes are only in the repository, not in the npm package.
const RAW: &str = "https://raw.githubusercontent.com/phosphor-icons/core/main/raw";
const WEIGHTS: [(&str, &str); 6] = [
    ("thin", "Thin"),
    ("light", "Light"),
    ("regular", "Regular"),
    ("bold", "Bold"),
    ("fill", "Fill"),
    ("duotone", "Duotone"),
];
/// Icon images in one view; the app limits a view's size.
const IMAGE_BUDGET: usize = 1_300_000;

struct Icon {
    name: String,
    component: String,
    /// Lower-case names, categories and tags.
    words: Vec<String>,
}

struct Icons {
    version: String,
    all: Vec<Icon>,
}

static ICONS: Catalog<Icons> = Catalog::new("catalog", 7 * kit::DAY, parse_store);

fn parse_store(value: &Value) -> Result<Icons, String> {
    let all: Vec<_> = kit::list(&value["icons"])
        .iter()
        .map(|icon| Icon {
            name: ui::text(icon, "name").into(),
            component: ui::text(icon, "component").into(),
            words: kit::strings(&icon["words"]),
        })
        .filter(|icon| kit::safe_name(&icon.name))
        .collect();
    let version = ui::text(value, "version");
    if all.is_empty() || !kit::safe_name(version) {
        return Err("The Phosphor catalog has changed and could not be read".into());
    }
    Ok(Icons { version: version.into(), all })
}

// ---------------------------------------------------------------- The catalog module

#[derive(Debug, PartialEq)]
enum Token {
    Word(String),
    Text(String),
    Mark(char),
}

/// Splits the catalog's JavaScript into words, strings and punctuation, without comments.
fn tokens(source: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '/' if chars.peek() == Some(&'*') => {
                let mut last = ' ';
                chars.next();
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            '"' | '\'' => {
                let mut text = String::new();
                while let Some(next) = chars.next() {
                    match next {
                        '\\' => text.extend(chars.next()),
                        end if end == c => break,
                        other => text.push(other),
                    }
                }
                out.push(Token::Text(text));
            }
            c if c.is_alphanumeric() || matches!(c, '_' | '$') => {
                let mut word = String::from(c);
                while let Some(next) = chars.next_if(|n| n.is_alphanumeric() || matches!(n, '_' | '$' | '.')) {
                    word.push(next);
                }
                out.push(Token::Word(word));
            }
            c if c.is_whitespace() => {}
            c => out.push(Token::Mark(c)),
        }
    }
    out
}

/// Reads the icon list out of `dist/index.mjs`: small enumerations, then one object per icon.
fn parse_module(source: &str) -> Vec<Value> {
    let tokens = tokens(source);
    let word = |i: usize| match tokens.get(i) {
        Some(Token::Word(w)) => Some(w.as_str()),
        _ => None,
    };
    let text = |i: usize| match tokens.get(i) {
        Some(Token::Text(t)) => Some(t.as_str()),
        _ => None,
    };
    let mark = |i: usize, c: char| tokens.get(i) == Some(&Token::Mark(c));

    let mut groups: HashMap<String, String> = HashMap::new();
    let mut group = "";
    let mut icons: Vec<(String, String, Vec<String>)> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let Some(key) = word(i) else {
            i += 1;
            continue;
        };
        if mark(i + 1, '=') && mark(i + 2, '(') {
            group = key;
        } else if mark(i + 1, '=') {
            // `i.ARROWS = "arrows"` inside the enumeration `e` is what icons call `e.ARROWS`.
            if let (Some((_, member)), Some(value)) = (key.split_once('.'), text(i + 2)) {
                groups.insert(format!("{group}.{member}"), value.into());
            }
        } else if mark(i + 1, ':') {
            match (key, text(i + 2)) {
                ("name", Some(name)) => icons.push((name.into(), String::new(), vec![])),
                ("pascal_name", Some(name)) => {
                    if let Some(icon) = icons.last_mut() {
                        icon.1 = name.into();
                    }
                }
                ("alias" | "categories" | "tags", None) => {
                    let close = if key == "alias" { '}' } else { ']' };
                    i += 3;
                    while i < tokens.len() && !mark(i, close) {
                        let found = match &tokens[i] {
                            Token::Text(t) => Some(t),
                            Token::Word(w) => groups.get(w),
                            Token::Mark(_) => None,
                        };
                        if let (Some(found), Some(icon)) = (found, icons.last_mut()) {
                            icon.2.push(found.to_lowercase());
                        }
                        i += 1;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    icons
        .into_iter()
        .filter(|(name, component, _)| {
            kit::safe_name(name) && !component.is_empty() && component.chars().all(char::is_alphanumeric)
        })
        .map(|(name, component, mut words)| {
            words.push(component.to_lowercase());
            words.push(name.to_lowercase());
            words.sort();
            words.dedup();
            json!({"name": name, "component": component, "words": words})
        })
        .collect()
}

async fn icons(ctx: &ExtensionContext, force: bool) -> Result<Loaded<Icons>, String> {
    ICONS
        .load(ctx, PACKAGE, force, |previous| async move {
            let version = kit::npm_version(PACKAGE, "latest").await?;
            if let Some(previous) = previous.filter(|p| p["version"] == *version) {
                return Ok(previous);
            }
            let module = kit::npm_file(PACKAGE, &version, "dist/index.mjs");
            let source = web::Request::get(module).send().await?.success()?.text();
            let found = tokio::task::spawn_blocking(move || parse_module(&source))
                .await
                .map_err(|_| "Reading the Phosphor catalog was interrupted")?;
            kit::keep_only(ctx, &version).await;
            Ok(json!({"version": version, "icons": found}))
        })
        .await
}

/// Icons that match any of the words, those that match more of them first.
fn matching<'a>(icons: &'a [Icon], query: &str) -> Vec<&'a Icon> {
    let wanted: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if wanted.is_empty() {
        return icons.iter().collect();
    }
    let mut found: Vec<(usize, &Icon)> = icons
        .iter()
        .filter_map(|icon| {
            let score: usize = wanted
                .iter()
                .map(|w| {
                    if icon.name == *w {
                        4
                    } else if icon.name.contains(w.as_str()) {
                        3
                    } else {
                        2 * usize::from(icon.words.iter().any(|x| x.contains(w.as_str())))
                    }
                })
                .sum();
            (score > 0).then_some((score, icon))
        })
        .collect();
    found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    found.into_iter().map(|(_, icon)| icon).collect()
}

// ---------------------------------------------------------------- Drawings and markup

fn file_name(icon: &str, weight: &str) -> String {
    if weight == "regular" { icon.into() } else { format!("{icon}-{weight}") }
}

fn file(version: &str, icon: &str, weight: &str) -> IconFile {
    let name = file_name(icon, weight);
    IconFile { url: kit::npm_file(PACKAGE, version, &format!("assets/{weight}/{name}.svg")), name }
}

fn image(svg: &str) -> Value {
    let coloured = |colour: &str| kit::data_uri(&svg.replace("currentColor", colour));
    kit::themed(coloured("#1f2328"), coloured("#f0f3f6"))
}

fn html(icon: &str, weight: &str) -> String {
    let style = if weight == "regular" { "ph".to_owned() } else { format!("ph-{weight}") };
    format!("<i class=\"{style} ph-{icon}\"></i>")
}

fn component(tag: &str, weight: &str, size: &str) -> String {
    if weight == "regular" {
        format!("<{tag} {size} />")
    } else {
        format!("<{tag} weight=\"{weight}\" {size} />")
    }
}

// ---------------------------------------------------------------- Screen

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value, force: bool) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh Catalog", "refresh", Value::Null);
    let loaded = match icons(ctx, force).await {
        Ok(loaded) => loaded,
        Err(reason) => {
            let again = view.action("Refresh", "refresh", Value::Null);
            let root = kit::trouble("Could not load Phosphor Icons", &reason, vec![again]);
            return kit::finish(view, state, "Phosphor Icons", root);
        }
    };
    let as_list = payload["preferences"]["view"] == "list";
    let weight = ui::text(state, "weight").to_owned();
    let query = ui::text(state, "query").to_owned();
    let found = matching(&loaded.data.all, &query);
    let window = Window::of(state, found.len());
    let page = &found[window.start..window.end];
    let files = page.iter().map(|icon| file(&loaded.data.version, &icon.name, &weight)).collect();
    let drawings = kit::icon_files(ctx, &loaded.data.version, files).await;

    let mut budget = IMAGE_BUDGET;
    let mut tiles = Vec::with_capacity(page.len());
    for icon in page {
        let name = icon.name.as_str();
        let actions = vec![
            view.action("Copy Name", "copy", name),
            view.action("Copy SVG", "svg", name),
            view.action("Copy SVG With Strokes", "raw", name),
            view.action("Copy HTML", "copy", html(name, &weight)),
            view.action("Copy React", "copy", component(&icon.component, &weight, "size={32}")),
            view.action("Copy Vue", "copy", component(&format!("ph-{name}"), &weight, ":size=\"32\"")),
        ];
        let IconFile { name: key, url } = file(&loaded.data.version, name, &weight);
        let picture = drawings.get(&key).map(|svg| image(svg)).filter(|picture| {
            let size = picture.to_string().len();
            let fits = size <= budget;
            budget = budget.saturating_sub(if fits { size } else { 0 });
            fits
        });
        let picture = picture.unwrap_or_else(|| json!({"source": url}));
        tiles.push(if as_list {
            ui::node("List.Item", json!({"id": name, "title": name, "icon": picture, "actionIds": actions}), vec![])
        } else {
            let content = json!({"value": picture, "tooltip": name});
            ui::node("Grid.Item", json!({"id": name, "title": name, "content": content, "actionIds": actions}), vec![])
        });
    }
    let kind = if as_list { "List" } else { "Grid" };
    let children = if tiles.is_empty() {
        let kind = format!("{kind}.EmptyView");
        vec![ui::empty(&kind, "No icons found", "Try another name, category or tag", &[])]
    } else {
        vec![ui::node(&format!("{kind}.Section"), json!({"title": window.title("icons")}), tiles)]
    };
    let mut root_actions = window.actions(&mut view);
    root_actions.push(refresh);
    let props = json!({
        "columns": 6,
        "searchBarPlaceholder": "Search by name, category or tag",
        "searchText": query,
        "filtering": false,
        "__hasServerSearch": true,
        "__hasMore": window.more(),
        "searchBarAccessory": view.dropdown("Icon weight", &weight, "weight", WEIGHTS.into_iter()),
        "actionIds": root_actions,
    });
    let reply = kit::finish(view, state, "Phosphor Icons", ui::node(kind, props, children));
    match loaded.notice.as_ref().filter(|_| force) {
        Some(reason) => kit::with_toast(reply, "Showing the saved catalog", reason, false),
        None => reply,
    }
}

async fn copy_svg(ctx: &ExtensionContext, state: &Value, name: &str, strokes: bool) -> CoreResult {
    let weight = ui::text(state, "weight");
    if !kit::safe_name(name) {
        return Err("This icon is no longer in the catalog".into());
    }
    let svg = if strokes {
        let url = format!("{RAW}/{weight}/{}.svg", file_name(name, weight));
        web::Request::get(url).send().await?.success()?.text()
    } else {
        let version = icons(ctx, false).await?.data.version.clone();
        kit::icon_file(ctx, &version, file(&version, name, weight)).await?
    };
    if !svg.contains("<svg") {
        return Err("The icon file is not an SVG image".into());
    }
    ui::copy_text(ctx, &svg, "Copied to clipboard").await
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let mut force = false;
    match op {
        kit::RUN => {
            let names = WEIGHTS.map(|(id, _)| id);
            let weight = kit::recall(ctx, "weight", &names).await;
            state["weight"] = json!(weight.as_deref().unwrap_or("regular"));
            state["query"] = json!(kit::typed(payload));
            Window::reset(state);
        }
        kit::SEARCH => {
            state["query"] = json!(kit::typed(payload));
            Window::reset(state);
            tokio::time::sleep(kit::TYPING_PAUSE).await;
        }
        kit::MORE => Window::grow(state),
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "svg" | "raw" => {
                    return copy_svg(ctx, state, data.as_str().unwrap_or_default(), verb == "raw").await
                }
                "weight" => {
                    let chosen = ui::text(&payload["formValues"], "value");
                    if let Some((weight, _)) = WEIGHTS.iter().find(|(id, _)| *id == chosen) {
                        state["weight"] = json!(weight);
                        kit::remember(ctx, "weight", weight).await;
                    }
                }
                "more" => Window::grow(state),
                "jump" => Window::jump(state, &data),
                "refresh" => force = true,
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(show(ctx, payload, state, force).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODULE: &str = r#"
        var t = /* @__PURE__ */ ((i) => (i.BOLD = "bold", i))(t || {}), e = /* x */ ((i) => (i.NATURE = "nature", i.HEALTH = "health & wellness", i))(e || {});
        const n = [
          { name: "acorn", pascal_name: "Acorn", categories: [e.NATURE], figma_category: a.X,
            tags: ["*new*", "nut"], codepoint: 60314, published_in: 2.1 },
          { name: "asclepius", pascal_name: "Asclepius",
            alias: { name: "caduceus", pascal_name: "Caduceus" },
            categories: [e.HEALTH], tags: ["staff \"rod\""] },
          { name: "../evil", pascal_name: "Evil", categories: [], tags: [] }
        ];
        export { n as icons };"#;

    fn sample() -> Icons {
        parse_store(&json!({"version": "2.1.1", "icons": parse_module(MODULE)})).unwrap()
    }

    #[test]
    fn the_module_gives_names_categories_and_tags() {
        let icons = sample().all;
        let names: Vec<_> = icons.iter().map(|i| (i.name.as_str(), i.component.as_str())).collect();
        assert_eq!(names, [("acorn", "Acorn"), ("asclepius", "Asclepius")]);
        assert!(icons[0].words.contains(&"nature".into()) && icons[0].words.contains(&"nut".into()));
        assert!(icons[1].words.contains(&"health & wellness".into()));
        assert!(icons[1].words.contains(&"caduceus".into()));
        assert!(icons[1].words.contains(&"staff \"rod\"".into()));
    }

    #[test]
    fn broken_modules_are_reported() {
        for bad in ["", "<html>", "\"unterminated", "/* open", "name: \"a\", tags: [", "alias: {"] {
            assert!(parse_store(&json!({"version": "1", "icons": parse_module(bad)})).is_err(), "{bad}");
        }
    }

    #[test]
    fn any_word_matches_and_better_matches_come_first() {
        let icons = sample().all;
        let names = |q: &str| matching(&icons, q).iter().map(|i| i.name.clone()).collect::<Vec<_>>();
        assert_eq!(names("staff ACORN"), ["acorn", "asclepius"]);
        assert_eq!(names("wellness"), ["asclepius"]);
        assert_eq!(names("  ").len(), 2);
        assert!(names("жёлудь 🌰").is_empty());
    }

    #[test]
    fn markup_names_the_weight_only_when_it_is_not_regular() {
        assert_eq!(html("acorn", "regular"), "<i class=\"ph ph-acorn\"></i>");
        assert_eq!(html("acorn", "bold"), "<i class=\"ph-bold ph-acorn\"></i>");
        assert_eq!(component("Acorn", "regular", "size={32}"), "<Acorn size={32} />");
        assert_eq!(component("ph-acorn", "fill", ":size=\"32\""), "<ph-acorn weight=\"fill\" :size=\"32\" />");
        assert!(file("2.1.1", "acorn", "duotone").url.ends_with("@2.1.1/assets/duotone/acorn-duotone.svg"));
        assert!(file("2.1.1", "acorn", "regular").url.ends_with("/assets/regular/acorn.svg"));
    }

    #[test]
    fn drawings_get_a_colour_for_each_theme() {
        let picture = image("<svg fill=\"currentColor\"></svg>");
        assert_ne!(picture["source"]["light"], picture["source"]["dark"]);
    }
}
