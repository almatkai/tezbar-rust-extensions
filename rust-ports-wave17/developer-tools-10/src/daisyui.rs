//! daisyUI: the theme colours and the components with an example in HTML and JSX. Everything is
//! read from daisyUI itself, so it is as new as the library.
use crate::kit::{self, After, App, Fact, Fault, Row, View};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SERVICE: &str = "daisyUI";
const THEME: &str = "https://cdn.jsdelivr.net/npm/daisyui@5/theme";
const DOCS: &str = "https://raw.githubusercontent.com/saadeghi/daisyui/master/packages/docs/src";
const SUMMARY: &str = "https://daisyui.com/llms.txt";
const TEXT: usize = 2 * 1024 * 1024;

const FAMILIES: [&str; 9] = ["primary", "secondary", "accent", "neutral", "base", "info", "success", "warning", "error"];

struct Daisy;

/// `--color-primary: oklch(45% 0.24 277.023);` as ("primary", "oklch(…)").
fn colours(css: &str) -> Vec<(String, String)> {
    let read = |rule: &str| {
        let (name, value) = rule.rsplit("--color-").next().filter(|_| rule.contains("--color-"))?.split_once(':')?;
        kit::plain_name(name.trim()).then(|| (name.trim().to_owned(), ui::clean_line(value, 100)))
    };
    css.split([';', '{', '}']).filter_map(read).take(200).collect()
}

/// `oklch(45% 0.24 277.023)` as `#rrggbb`. Colours that a screen cannot show are cut off, as
/// browsers do.
fn hex(colour: &str) -> Option<String> {
    let inside = colour.trim().strip_prefix("oklch(")?.strip_suffix(')')?;
    let mut numbers = inside.split_whitespace().map(|part| match part.strip_suffix('%') {
        Some(percent) => percent.parse::<f64>().ok().map(|n| n / 100.0),
        None => part.trim_end_matches("deg").parse::<f64>().ok(),
    });
    let (light, chroma, hue) = (numbers.next()??, numbers.next()??, numbers.next()??.to_radians());
    let (a, b) = (chroma * hue.cos(), chroma * hue.sin());
    // Björn Ottosson's published matrices from OKLab to linear sRGB.
    let l = (light + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let m = (light - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let s = (light - 0.089_484_177_5 * a - 1.291_485_548_0 * b).powi(3);
    let channel = |linear: f64| {
        let curved = if linear <= 0.003_130_8 { 12.92 * linear } else { 1.055 * linear.powf(1.0 / 2.4) - 0.055 };
        format!("{:02x}", (curved.clamp(0.0, 1.0) * 255.0).round() as u8)
    };
    let red = channel(4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s);
    let green = channel(-1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s);
    let blue = channel(-0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701_0 * s);
    Some(format!("#{red}{green}{blue}"))
}

fn capital(word: &str) -> String {
    word.chars().take(1).flat_map(char::to_uppercase).chain(word.chars().skip(1)).collect()
}

fn family(name: &str) -> &str {
    name.split('-').next().unwrap_or_default()
}

/// What a colour is for.
fn purpose(name: &str) -> String {
    if let Some(on) = name.strip_suffix("-content") {
        return format!("For text and icons on top of the {on} color");
    }
    match name {
        "primary" => "The main color of your brand".into(),
        "secondary" => "A second color of your brand".into(),
        "accent" => "A third color of your brand, to set something apart".into(),
        "neutral" => "For parts of the page without a color of their own".into(),
        "base-100" => "The background of the page".into(),
        "base-200" => "One shade darker than the page, for raised areas".into(),
        "base-300" => "Two shades darker than the page, for raised areas".into(),
        "info" => "For messages that inform".into(),
        "success" => "For messages about something that worked".into(),
        "warning" => "For messages that ask for care".into(),
        "error" => "For errors and for actions that destroy something".into(),
        _ => String::new(),
    }
}

/// The colours of both themes, one row for each name.
async fn palette() -> Result<Vec<Value>, Fault> {
    let (light_url, dark_url) = (format!("{THEME}/light.css"), format!("{THEME}/dark.css"));
    let (light, dark) = tokio::join!(kit::fetch_text(&light_url, SERVICE, TEXT), kit::fetch_text(&dark_url, SERVICE, TEXT));
    let dark: HashMap<String, String> = colours(&dark?).into_iter().collect();
    let mut rows = vec![];
    for (name, light) in colours(&light?) {
        let dark = dark.get(&name).cloned().unwrap_or_default();
        rows.push(json!({"name": name, "light": light, "dark": dark, "light_hex": hex(&light), "dark_hex": hex(&dark), "section": capital(family(&name))}));
    }
    if rows.is_empty() {
        return Err(kit::unreadable(SERVICE));
    }
    // Colours of a family stay in the order of the theme file.
    rows.sort_by_key(|row| FAMILIES.iter().position(|known| *known == family(kit::text(row, "name"))).unwrap_or(FAMILIES.len()));
    Ok(rows)
}

/// The menu of the documentation: headlines, and components below them.
fn components(menu: &str) -> Option<Vec<Value>> {
    let menu: Value = serde_yaml::from_str(menu).ok()?;
    let (mut section, mut found) = ("Components".to_owned(), vec![]);
    for entry in kit::array(&menu["sidebar"]["components"][0]["items"]).iter().take(1000) {
        let name = kit::line(&entry["name"]);
        let id = entry["href"].as_str().and_then(|href| href.strip_prefix("/components/")).map(|id| id.trim_end_matches('/'));
        match id {
            Some(id) if kit::plain_name(id) && !name.is_empty() => found.push(json!({"id": id, "name": name, "section": section})),
            None if !name.is_empty() && entry["href"].is_null() => section = name,
            _ => {}
        }
    }
    (!found.is_empty()).then_some(found)
}

/// One sentence about each component, by its id, from daisyUI's summary of itself.
fn sentences(summary: &str) -> HashMap<String, String> {
    let read = |part: &str| {
        let (_, after) = part.split_once("https://daisyui.com/components/")?;
        let id = after.split('/').next().filter(|id| kit::plain_name(id))?;
        let sentence = part.lines().skip(1).map(str::trim).find(|line| !line.is_empty() && !line.starts_with(['[', '#', '`', '-']))?;
        Some((id.to_owned(), ui::clean_line(&sentence.replace('`', ""), 300)))
    };
    let mut found = HashMap::new();
    for (id, sentence) in summary.split("\n### ").filter_map(read) {
        found.entry(id).or_insert(sentence);
    }
    found
}

/// The first example of a documentation page. `$$` marks where a prefix could go.
fn example(page: &str) -> Option<String> {
    let (_, after) = page.split_once("```html")?;
    let (code, _) = after.split_once('\n')?.1.split_once("```")?;
    let code = ui::bounded(&code.replace("$$", ""), 100_000);
    Some(code.trim_matches('\n').trim_end().to_owned()).filter(|code| !code.trim().is_empty())
}

/// Elements that HTML writes without an end and JSX must close.
const VOID: [&str; 14] = ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr", "param"];

fn camel(name: &str) -> String {
    let mut parts = name.split(['-', ':']);
    parts.next().unwrap_or_default().chars().chain(parts.flat_map(|part| capital(part).chars().collect::<Vec<_>>())).collect()
}

fn jsx_name(name: &str) -> String {
    match name {
        "class" => "className",
        "for" => "htmlFor",
        "tabindex" => "tabIndex",
        "checked" => "defaultChecked",
        "readonly" => "readOnly",
        "maxlength" => "maxLength",
        "minlength" => "minLength",
        "autocomplete" => "autoComplete",
        "autofocus" => "autoFocus",
        "colspan" => "colSpan",
        "rowspan" => "rowSpan",
        "srcset" => "srcSet",
        "popovertarget" => "popoverTarget",
        "popovertargetaction" => "popoverTargetAction",
        "onclick" => "onClick",
        "onchange" => "onChange",
        "oninput" => "onInput",
        "onsubmit" => "onSubmit",
        _ if name.starts_with("aria-") || name.starts_with("data-") => name,
        _ => return camel(name),
    }
    .to_owned()
}

/// `a: b; --c: d` as the object that JSX wants.
fn jsx_style(style: &str) -> String {
    let pairs = style.split(';').filter_map(|rule| rule.split_once(':')).map(|(name, value)| {
        let (name, value) = (name.trim(), json!(value.trim()));
        if name.starts_with("--") { format!("{}: {value}", json!(name)) } else { format!("{}: {value}", camel(name)) }
    });
    format!("{{{{ {} }}}}", pairs.collect::<Vec<_>>().join(", "))
}

/// Splits the inside of a tag into its name and its attributes with their raw values.
fn attributes(tag: &str) -> Vec<(&str, Option<&str>)> {
    let (mut found, mut rest) = (vec![], tag.trim_start());
    while !rest.is_empty() {
        let end = rest.find(|c: char| c == '=' || c.is_whitespace()).unwrap_or(rest.len());
        let (name, after) = rest.split_at(end);
        let after = after.trim_start();
        let (value, next) = match after.strip_prefix('=').map(str::trim_start) {
            None => (None, after),
            Some(value) => match value.chars().next().filter(|quote| matches!(quote, '"' | '\'')) {
                Some(quote) => {
                    let (inside, next) = value[1..].split_once(quote).unwrap_or((&value[1..], ""));
                    (Some(inside), next)
                }
                None => {
                    let (inside, next) = value.split_at(value.find(char::is_whitespace).unwrap_or(value.len()));
                    (Some(inside), next)
                }
            },
        };
        if !name.is_empty() {
            found.push((name, value));
        }
        rest = next.trim_start();
    }
    found
}

fn jsx_attribute(name: &str, value: Option<&str>) -> String {
    let title = jsx_name(name);
    match value {
        None => title,
        Some(_) if title == "defaultChecked" || title == "autoFocus" => title,
        Some(style) if name == "style" => format!("style={}", jsx_style(style)),
        Some(code) if name.starts_with("on") => format!("{title}={{() => {{ {} }}}}", code.trim().trim_end_matches(';')),
        // JSX knows no escapes in a quoted value, so the other kind of quote is used.
        Some(value) if value.contains('"') => format!("{title}={{{}}}", json!(value)),
        Some(value) => format!("{title}=\"{value}\""),
    }
}

/// Where a tag that starts at the beginning of `text` ends; quotes may hold a ">".
fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    text.char_indices().find_map(|(at, c)| {
        match (quote, c) {
            (Some(open), _) if open == c => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(at),
            _ => {}
        }
        None
    })
}

/// An HTML example as JSX: other attribute names, closed elements, one element at the top.
fn jsx(html: &str) -> String {
    let (mut out, mut rest, mut depth, mut tops) = (String::new(), html, 0usize, 0usize);
    while let Some(c) = rest.chars().next() {
        if let Some((comment, after)) = rest.strip_prefix("<!--").and_then(|rest| rest.split_once("-->")) {
            out.push_str(&format!("{{/* {} */}}", comment.trim().replace("*/", "* /")));
            rest = after;
            continue;
        }
        let is_tag = rest.strip_prefix('<').is_some_and(|after| after.starts_with(|c: char| c == '/' || c.is_ascii_alphabetic()));
        let Some(end) = tag_end(rest).filter(|_| is_tag) else {
            match c {
                '{' | '}' => out.push_str(&format!("{{\"{c}\"}}")),
                _ => out.push(c),
            }
            rest = &rest[c.len_utf8()..];
            continue;
        };
        let inside = &rest[1..end];
        rest = &rest[end + 1..];
        if inside.starts_with('/') {
            depth = depth.saturating_sub(1);
            out.push_str(&format!("<{inside}>"));
            continue;
        }
        tops += usize::from(depth == 0);
        let closed = inside.ends_with('/');
        let inside = inside.trim_end_matches('/').trim_end();
        let (name, more) = inside.split_at(inside.find(char::is_whitespace).unwrap_or(inside.len()));
        let closed = closed || VOID.contains(&name.to_ascii_lowercase().as_str());
        depth += usize::from(!closed);
        let parts: Vec<String> = std::iter::once(name.to_owned()).chain(attributes(more).into_iter().map(|(name, value)| jsx_attribute(name, value))).collect();
        out.push_str(&format!("<{}{}>", parts.join(" "), if closed { " /" } else { "" }));
    }
    if tops > 1 {
        let inner: Vec<String> = out.lines().map(|line| if line.trim().is_empty() { String::new() } else { format!("  {line}") }).collect();
        return format!("<>\n{}\n</>", inner.join("\n"));
    }
    out
}

fn page_of(id: &str) -> String {
    format!("https://daisyui.com/components/{id}/")
}

fn picture(id: &str) -> String {
    format!("https://img.daisyui.com/images/components/{id}.webp")
}

fn colour_list(screen: &Value, view: &mut View) -> (String, Value) {
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for row in chosen(screen) {
        let part = |key: &str| kit::text(row, key);
        let (name, about) = (part("name"), purpose(part("name")));
        let variable = format!("--color-{name}");
        let mut actions = vec![kit::copy(view, "Copy Color Name", name, "Color name copied")];
        for (title, key) in [("Copy Light Hex", "light_hex"), ("Copy Dark Hex", "dark_hex"), ("Copy Light OKLCH", "light"), ("Copy Dark OKLCH", "dark")] {
            if !part(key).is_empty() {
                actions.push(kit::copy(view, title, part(key), "Color copied"));
            }
        }
        actions.push(kit::copy(view, "Copy CSS Variable", &variable, "CSS variable copied"));
        actions.push(kit::refresh(view));
        let tint = if part("light_hex").is_empty() { "secondaryText" } else { part("light_hex") };
        let mut item = Row { id: name, title: name, icon: kit::icon("●", tint), keywords: vec![variable.clone()], actions, ..Row::default() }.build();
        let tags = |hex: &str, raw: &str| [hex, raw].into_iter().filter(|text| !text.is_empty()).map(|text| (text.to_owned(), hex.to_owned())).collect();
        let facts = vec![Fact::Label("CSS Variable", variable), Fact::Line, Fact::Tags("Light Theme", tags(part("light_hex"), part("light"))), Fact::Tags("Dark Theme", tags(part("dark_hex"), part("dark")))];
        kit::aside(&mut item, &format!("# {name}\n\n{about}"), facts);
        match sections.last_mut().filter(|(title, _)| title == part("section")) {
            Some((_, items)) => items.push(item),
            None => sections.push((part("section").into(), vec![item])),
        }
    }
    let sections = sections.into_iter().map(|(title, items)| ui::section(&title, items)).collect();
    ("daisyUI Colors".into(), kit::list(sections, json!({"searchBarPlaceholder": "Search colors", "isShowingDetail": true})))
}

fn component_grid(screen: &Value, view: &mut View) -> (String, Value) {
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for row in chosen(screen) {
        let part = |key: &str| kit::text(row, key);
        let (id, name) = (part("id"), part("name"));
        let actions = vec![
            view.action("View Details", "push", json!({"kind": "component", "item": row})),
            kit::open(view, "Open Documentation", &page_of(id)),
            kit::copy(view, "Copy Component Name", name, "Component name copied"),
            kit::refresh(view),
        ];
        let props = json!({"id": id, "title": name, "subtitle": part("about"), "content": picture(id), "keywords": [id, part("section")], "actionIds": actions});
        let item = ui::node("Grid.Item", props, vec![]);
        match sections.last_mut().filter(|(title, _)| title == part("section")) {
            Some((_, items)) => items.push(item),
            None => sections.push((part("section").into(), vec![item])),
        }
    }
    let sections = sections.into_iter().map(|(title, items)| ui::node("Grid.Section", json!({"title": title}), items)).collect();
    let props = json!({"columns": 4, "aspectRatio": "16/9", "fit": "fill", "searchBarPlaceholder": "Search components"});
    ("daisyUI Components".into(), ui::node("Grid", props, sections))
}

/// The rows of the section chosen in the menu. A section that no longer exists shows all.
fn chosen(screen: &Value) -> impl Iterator<Item = &Value> {
    let rows = kit::array(&screen["rows"]);
    let section = rows.iter().any(|row| row["section"] == screen["section"]).then(|| &screen["section"]);
    rows.iter().filter(move |row| section.is_none_or(|section| row["section"] == *section))
}

fn component_page(screen: &Value, view: &mut View) -> (String, Value) {
    let (item, html, react) = (&screen["item"], kit::text(screen, "html"), kit::text(screen, "jsx"));
    let (id, name) = (kit::text(item, "id"), kit::text(item, "name"));
    let mut markdown = format!("## {}\n\n{}\n\n", ui::escape_markdown(name), ui::escape_markdown(kit::text(item, "about")));
    let mut actions = vec![kit::open(view, "Open in Browser", &page_of(id))];
    if html.is_empty() {
        markdown.push_str("*The documentation has no example for this component.*");
    } else {
        markdown.push_str(&format!("#### HTML\n\n{}\n\n#### JSX\n\n{}", kit::fenced("html", html), kit::fenced("jsx", react)));
        actions.push(kit::copy(view, "Copy HTML", html, "HTML copied"));
        actions.push(kit::copy(view, "Copy JSX", react, "JSX copied"));
    }
    markdown.push_str(&format!("\n\n![{}]({})\n", ui::escape_markdown(name), picture(id)));
    actions.push(kit::copy(view, "Copy URL", &page_of(id), "URL copied"));
    actions.push(kit::refresh(view));
    (name.into(), kit::detail(&markdown, vec![], actions))
}

/// Where the chosen section is remembered; the two lists have different ones.
fn memory(screen: &Value) -> &'static str {
    if screen["kind"] == "colors" { "color-section" } else { "component-section" }
}

impl App for Daisy {
    fn home(&self, command: &str, _: &Value) -> Value {
        json!({"kind": if command == "daisyui-colors" { "colors" } else { "components" }, "section": "all"})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "component" {
            let url = format!("{DOCS}/routes/(routes)/components/{}/+page.md", kit::text(&screen["item"], "id"));
            let html = example(&kit::fetch_text(&url, SERVICE, TEXT).await?).unwrap_or_default();
            screen["jsx"] = json!(jsx(&html));
            screen["html"] = json!(html);
            return Ok(());
        }
        screen["section"] = json!(kit::saved(ctx, memory(screen)).await.as_str().unwrap_or("all"));
        if screen["kind"] == "colors" {
            screen["rows"] = json!(palette().await?);
            return Ok(());
        }
        let menu_url = format!("{DOCS}/lib/data/navigation.yaml");
        let (menu, summary) = tokio::join!(kit::fetch_text(&menu_url, SERVICE, TEXT), kit::fetch_text(SUMMARY, SERVICE, TEXT));
        let rows = components(&menu?).ok_or_else(|| kit::unreadable(SERVICE))?;
        // Without the summary the list still works.
        let about = sentences(&summary.unwrap_or_default());
        let described = rows.iter().map(|row| {
            let id = kit::text(row, "id");
            json!({"id": id, "name": row["name"], "section": row["section"], "about": about.get(id)})
        });
        screen["rows"] = described.collect();
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let rows = kit::array(&screen["rows"]);
        if screen["kind"] == "component" || rows.is_empty() {
            return None;
        }
        let mut sections: Vec<(String, String)> = vec![];
        for section in rows.iter().map(|row| kit::text(row, "section")) {
            if !sections.iter().any(|(known, _)| known == section) {
                sections.push((section.into(), section.into()));
            }
        }
        let title = if screen["kind"] == "colors" { "Color Categories" } else { "Component Categories" };
        let all = vec![("all".to_owned(), "All Sections".to_owned())];
        Some(kit::choices(view, "Filter by Section", kit::text(screen, "section"), vec![("", all), (title, sections)]))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match kit::text(screen, "kind") {
            "colors" => colour_list(screen, view),
            "component" => component_page(screen, view),
            _ => component_grid(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "choose" {
            let section = json!(ui::clean_line(kit::text(&payload["formValues"], "value"), 200));
            screen["section"] = section.clone();
            kit::change(ctx, memory(screen), move |_| section).await?;
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Daisy, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_converted() {
        for (oklch, expected) in [
            ("oklch(100% 0 0)", "#ffffff"),
            ("oklch(0% 0 0)", "#000000"),
            ("oklch(25.33% 0.016 252.42)", "#1d232a"),
            ("oklch(98% 0 0)", "#f8f8f8"),
            ("oklch(76% 0.177 163.223)", "#00d390"),
            ("oklch(0.65 0.241 354.308deg)", "#f43098"),
        ] {
            assert_eq!(hex(oklch).as_deref(), Some(expected), "{oklch}");
        }
        for bad in ["", "red", "oklch(1% 2)", "oklch(a b c)", "oklch(1% 2 3"] {
            assert_eq!(hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_theme_file_is_read() {
        let css = ":root{color-scheme: light;\n--color-base-100: oklch(100% 0 0);--radius-box: 1rem;\n--color-primary-content:oklch(93% 0.034 272.788)}";
        assert_eq!(colours(css), [("base-100".into(), "oklch(100% 0 0)".into()), ("primary-content".into(), "oklch(93% 0.034 272.788)".into())]);
    }

    #[test]
    fn the_menu_and_the_summary_are_read() {
        let menu = "sidebar:\n  components:\n    - name: C\n      items:\n        - name: Actions\n          icon: '<svg/>'\n        - name: Button\n          href: /components/button/\n        - {}\n        - name: Кнопка\n          href: /components/../x/\n        - name: Layout\n        - name: Join\n          href: /components/join/\n";
        let found = components(menu).unwrap();
        assert_eq!(found, [json!({"id": "button", "name": "Button", "section": "Actions"}), json!({"id": "join", "name": "Join", "section": "Layout"})]);
        assert!(components("a: [").is_none() && components("5").is_none());
        let summary = "# x\n### Button\nUse `btn` to act.\n\n[docs](https://daisyui.com/components/button/)\n### Rules\nnone\n";
        assert_eq!(sentences(summary).get("button").map(String::as_str), Some("Use btn to act."));
    }

    #[test]
    fn the_first_example_is_taken() {
        let page = "---\n---\n<b>x</b>\n\n```html\n<button class=\"$$btn sm:$$btn-sm\">Да</button>\n```\n```html\n2\n```";
        assert_eq!(example(page).as_deref(), Some("<button class=\"btn sm:btn-sm\">Да</button>"));
        assert_eq!((example(""), example("```html"), example("```html\n\n```")), (None, None, None));
    }

    #[test]
    fn html_becomes_jsx() {
        for (html, expected) in [
            ("<button class=\"btn\">Да 🚀</button>", "<button className=\"btn\">Да 🚀</button>"),
            ("<input type=\"radio\" checked=\"checked\" disabled tabindex='0'>", "<input type=\"radio\" defaultChecked disabled tabIndex=\"0\" />"),
            ("<label for=\"a\"><br/>x</label>", "<label htmlFor=\"a\"><br />x</label>"),
            ("<div style=\"--value:70; font-size: 2px\"></div>", "<div style={{ \"--value\": \"70\", fontSize: \"2px\" }}></div>"),
            ("<b><!-- a > b -->{x}</b>", "<b>{/* a > b */}{\"{\"}x{\"}\"}</b>"),
            ("<button onclick=\"m.showModal()\">a</button>", "<button onClick={() => { m.showModal() }}>a</button>"),
            ("<svg viewBox=\"0 0 1 1\"><path stroke-width=\"2\" d=\"M1>2\"/></svg>", "<svg viewBox=\"0 0 1 1\"><path strokeWidth=\"2\" d=\"M1>2\" /></svg>"),
            ("<a data-x-y=\"1\" aria-label='say \"hi\"'></a>", "<a data-x-y=\"1\" aria-label={\"say \\\"hi\\\"\"}></a>"),
            ("<a>1</a>\n<a>2</a>", "<>\n  <a>1</a>\n  <a>2</a>\n</>"),
            ("a < b", "a < b"),
            ("<", "<"),
            ("<a", "<a"),
            ("", ""),
        ] {
            assert_eq!(jsx(html), expected, "{html}");
        }
    }
}
