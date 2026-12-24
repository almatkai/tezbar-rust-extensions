//! Selfh.st Icons: logos of self-hosted software as PNG, WebP and SVG, with light and dark versions.
use crate::shared::{self, Catalog, Draw, Step, Window};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const TITLE: &str = "Selfh.st Icons";
const INDEX: &str = "https://raw.githubusercontent.com/selfhst/icons/main/index.json";
const FILES: &str = "https://cdn.jsdelivr.net/gh/selfhst/icons";
const SITE: &str = "https://selfh.st/icons/";
const FORMATS: [(&str, &str); 3] = [("png", "PNG"), ("webp", "WebP"), ("svg", "SVG")];
/// Suffix of the file, name, and the letter that marks it in the saved list.
const VARIANTS: [(&str, &str, char); 3] = [("", "Standard", ' '), ("light", "Light", 'l'), ("dark", "Dark", 'd')];
/// Setting values are upstream's; "system" means the standard icon.
const THEMES: [(&str, &str); 3] = [("system", "Standard"), ("light", "Light"), ("dark", "Dark")];

static ICONS: Catalog = Catalog::new("icons");

/// Keeps `[name, file name, versions, category and tags]`. Versions is a set of letters:
/// p, w and s for the formats, l and d for the light and dark versions.
fn parse(index: &Value) -> Vec<Value> {
    let icon = |entry: &Value| {
        let file = ui::text(entry, "Reference");
        let usable = !file.is_empty() && file.len() <= 120;
        let usable = usable && file.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
        let marks = [("PNG", 'p'), ("WebP", 'w'), ("SVG", 's'), ("Light", 'l'), ("Dark", 'd')];
        let versions: String = marks.iter().filter(|(key, _)| entry[*key] == "Yes").map(|(_, mark)| *mark).collect();
        let name = ui::clean_line(ui::text(entry, "Name"), 200);
        let notes = [ui::text(entry, "Category"), ui::text(entry, "Tags")];
        let notes = notes.into_iter().filter(|note| !note.is_empty()).collect::<Vec<_>>().join(", ");
        usable.then(|| json!([if name.is_empty() { file } else { &name }, file, versions, ui::clean_line(&notes, 300)]))
    };
    shared::list(index).iter().filter_map(icon).collect()
}

async fn fetch() -> Result<Value, String> {
    let icons = parse(&web::Request::get(INDEX).json().await?);
    if icons.is_empty() {
        return Err("The icon list has changed and could not be read".into());
    }
    Ok(Value::Array(icons))
}

fn part(icon: &Value, at: usize) -> &str {
    icon[at].as_str().unwrap_or_default()
}

fn has(icon: &Value, mark: char) -> bool {
    part(icon, 2).contains(mark)
}

fn has_format(icon: &Value, format: &str) -> bool {
    format.chars().next().is_some_and(|mark| has(icon, mark))
}

/// The wanted version if the icon has it, otherwise the standard one.
fn available<'a>(icon: &Value, variant: &'a str) -> &'a str {
    match variant {
        "light" if has(icon, 'l') => variant,
        "dark" if has(icon, 'd') => variant,
        _ => "",
    }
}

fn file(icon: &Value, variant: &str, format: &str) -> String {
    let dash = if variant.is_empty() { "" } else { "-" };
    format!("{}{dash}{variant}.{format}", part(icon, 1))
}

fn url(file: &str, format: &str) -> String {
    format!("{FILES}/{format}/{file}")
}

/// Spaces, dashes and underscores do not matter: "homeassistant" finds "Home Assistant".
fn squeeze(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace() && !matches!(c, '-' | '_')).flat_map(char::to_lowercase).collect()
}

fn matching<'a>(icons: &'a [Value], query: &str) -> Vec<&'a Value> {
    let query = squeeze(query);
    let mut found: Vec<&Value> =
        icons.iter().filter(|icon| [0, 1, 3].iter().any(|at| squeeze(part(icon, *at)).contains(&query))).collect();
    if !query.is_empty() {
        found.sort_by_cached_key(|icon| {
            shared::closeness(&squeeze(part(icon, 0)), &query).min(shared::closeness(&squeeze(part(icon, 1)), &query))
        });
    }
    found
}

// ---------------------------------------------------------------- Preferences

struct Preferences {
    theme: String,
    format: String,
    folder: String,
    hours: i64,
}

impl Preferences {
    fn of(store: &Value) -> Self {
        let choice = |key: &str, options: &[(&str, &str)]| {
            let known = options.iter().find(|(id, _)| *id == store[key]).unwrap_or(&options[0]);
            known.0.to_owned()
        };
        Self {
            theme: choice("theme", &THEMES),
            format: choice("defaultFormat", &FORMATS),
            folder: Some(ui::text(store, "downloadLocation")).filter(|f| !f.is_empty()).unwrap_or("~/Downloads").into(),
            hours: store["refreshInterval"].as_i64().filter(|hours| *hours > 0).unwrap_or(24),
        }
    }

    fn variant(&self) -> &str {
        if self.theme == "system" { "" } else { &self.theme }
    }
}

async fn preferences(ctx: &ExtensionContext) -> Preferences {
    Preferences::of(&sdk::read_store(ctx, "preferences").await.unwrap_or_default())
}

/// The form's values as they are stored, or what is wrong with them.
fn checked(form: &Value) -> Result<Value, String> {
    let hours = ui::text(form, "refreshInterval").trim().parse::<i64>();
    let hours = hours.ok().filter(|hours| (1..=8760).contains(hours));
    let folder = ui::text(form, "downloadLocation").trim();
    shared::expand(folder)?;
    Ok(json!({
        "theme": ui::text(form, "theme"),
        "defaultFormat": ui::text(form, "defaultFormat"),
        "downloadLocation": folder,
        "refreshInterval": hours.ok_or("The refresh interval must be a whole number of hours from 1 to 8760")?,
    }))
}

fn choice(id: &str, title: &str, value: &str, options: &[(&str, &str)]) -> Value {
    let item = |(value, title): &(&str, &str)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]);
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "value": value}), options.iter().map(item).collect())
}

async fn form(ctx: &ExtensionContext, state: &mut Value) -> Value {
    let now = preferences(ctx).await;
    let mut view = ui::View::default();
    view.submit("Save Preferences", "save-preferences", Value::Null);
    let field = |id: &str, title: &str, value: &str, info: &str| {
        ui::node("Form.TextField", json!({"id": id, "title": title, "value": value, "info": info}), vec![])
    };
    let fields = vec![
        choice("theme", "Version", &now.theme, &THEMES),
        choice("defaultFormat", "File Type", &now.format, &FORMATS),
        field("downloadLocation", "Download Folder", &now.folder, "A full path, or one that starts with ~"),
        field("refreshInterval", "Refresh Interval", &now.hours.to_string(), "Hours between updates of the icon list"),
    ];
    shared::finish(view, state, "Preferences", ui::node("Form", json!({}), fields))
}

// ---------------------------------------------------------------- Screens

/// Actions for one file. The first names it only when several files are on offer.
fn file_actions(view: &mut ui::View, icon: &Value, variant: &str, format: &str, folder: &str) -> Vec<String> {
    let name = file(icon, variant, format);
    let url = url(&name, format);
    let kind = FORMATS.iter().find(|(id, _)| *id == format).map_or("", |f| f.1);
    let mut save = shared::download(&url, &name);
    save["folder"] = json!(folder);
    vec![
        view.action(&format!("Download {kind}"), "save", save),
        view.action(&format!("Copy {kind} URL"), "copy", url.as_str()),
        view.action("Open in Browser", "open", url),
    ]
}

async fn show(ctx: &ExtensionContext, state: &mut Value, draw: Draw) -> Value {
    let wishes = preferences(ctx).await;
    let loaded = match ICONS.load(ctx, wishes.hours, draw.force, fetch()).await {
        Ok(loaded) => loaded,
        Err(reason) => return shared::trouble(state, TITLE, &reason),
    };
    let query = ui::text(shared::top(state), "q").to_owned();
    let variant = shared::top(state)["variant"].as_str().unwrap_or(wishes.variant()).to_owned();
    let format = shared::top(state)["format"].as_str().unwrap_or(&wishes.format).to_owned();
    let found = matching(shared::list(&loaded.data), &query);
    let window = Window::of(state, found.len());
    let mut view = ui::View::default();
    let mut tiles = Vec::new();
    for icon in &found[window.start..window.end] {
        let shown = available(icon, &variant);
        let format = if has_format(icon, &format) { format.as_str() } else { "png" };
        let mut ids = file_actions(&mut view, icon, shown, format, &wishes.folder);
        ids.push(view.action("Show All Files", "push", json!({"icon": part(icon, 1)})));
        ids.push(view.action("Copy Name", "copy", part(icon, 0)));
        let picture = json!({"source": url(&file(icon, shown, "png"), "png")});
        tiles.push(shared::tile(part(icon, 1), part(icon, 0), "", picture, ids));
    }
    let next = FORMATS.iter().position(|(id, _)| *id == format).map_or(0, |at| (at + 1) % FORMATS.len());
    let mut props = shared::searchable(state, "Search by name or tag");
    props["columns"] = json!(7);
    props["actionIds"] = json!([
        view.action(&format!("Switch to {}", FORMATS[next].1), "format", FORMATS[next].0),
        view.action("Preferences", "push", json!({"form": true})),
        view.action("Visit selfh.st", "open", SITE),
    ]);
    let menu = VARIANTS.map(|(id, name, _)| (id, name));
    props["searchBarAccessory"] = view.dropdown("Version", &variant, "variant", menu.into_iter());
    window.apply(&mut view, &mut props);
    let children = if tiles.is_empty() {
        vec![ui::empty("Grid.EmptyView", "No icons found", "Try another name", &[])]
    } else {
        vec![shared::shelf(&window.title("icons"), tiles)]
    };
    draw.reply(shared::finish(view, state, TITLE, ui::node("Grid", props, children)), loaded.stale.as_deref())
}

/// Every version and format of one icon.
async fn versions(ctx: &ExtensionContext, state: &mut Value, draw: Draw) -> Value {
    let wishes = preferences(ctx).await;
    let loaded = match ICONS.load(ctx, wishes.hours, false, fetch()).await {
        Ok(loaded) => loaded,
        Err(reason) => return shared::trouble(state, TITLE, &reason),
    };
    let wanted = ui::text(shared::top(state), "icon").to_owned();
    let Some(icon) = shared::list(&loaded.data).iter().find(|icon| part(icon, 1) == wanted) else {
        return shared::trouble(state, TITLE, "This icon is no longer in the collection.");
    };
    let query = ui::text(shared::top(state), "q").to_owned();
    let mut view = ui::View::default();
    let mut shelves = Vec::new();
    for (variant, title, mark) in VARIANTS {
        if !variant.is_empty() && !has(icon, mark) {
            continue;
        }
        let mut tiles = Vec::new();
        for (format, kind) in FORMATS {
            if has_format(icon, format) && shared::has_words(&format!("{title} {kind}").to_lowercase(), &query) {
                let ids = file_actions(&mut view, icon, variant, format, &wishes.folder);
                let picture = json!({"source": url(&file(icon, variant, "png"), "png")});
                tiles.push(shared::tile(&file(icon, variant, format), kind, "", picture, ids));
            }
        }
        if !tiles.is_empty() {
            shelves.push(shared::shelf(title, tiles));
        }
    }
    if shelves.is_empty() {
        shelves.push(ui::empty("Grid.EmptyView", "No such file", "Clear the search to see all files", &[]));
    }
    let mut props = shared::searchable(state, "Search versions and formats");
    props["columns"] = json!(5);
    let title = part(icon, 0).to_owned();
    draw.reply(shared::finish(view, state, &title, ui::node("Grid", props, shelves)), None)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let mut draw = match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Draw(draw) => draw,
        Step::Act(verb, data) => {
            let mut draw = Draw::default();
            let chosen = ui::text(&payload["formValues"], "value");
            match verb.as_str() {
                "variant" if VARIANTS.iter().any(|v| v.0 == chosen) => shared::set(state, "variant", chosen),
                "format" => shared::set(state, "format", data),
                "save-preferences" => {
                    let new = checked(&payload["formValues"])?;
                    sdk::update_store(ctx, "preferences", move |store| {
                        *store = new;
                        Ok(())
                    })
                    .await?;
                    // Back to the grid, which starts again with the new defaults.
                    state["nav"] = json!([{}]);
                    draw = Draw::said("Preferences saved");
                }
                _ => {}
            }
            draw
        }
    };
    if shared::top(state)["form"] == true {
        return Ok(form(ctx, state).await);
    }
    Ok(if shared::top(state)["icon"].is_string() {
        draw.force = false;
        versions(ctx, state, draw).await
    } else {
        show(ctx, state, draw).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Value> {
        parse(&json!([
            {"Name": "Home Assistant", "Reference": "home-assistant", "PNG": "Yes", "WebP": "Yes", "SVG": "Yes",
             "Light": "Yes", "Dark": "No", "Category": "Self-Hosted", "Tags": "Automation"},
            {"Name": "Assistant", "Reference": "assistant", "PNG": "Yes", "SVG": "No"},
            {"Name": "Bad", "Reference": "../bad", "PNG": "Yes"}, {"Name": 5}
        ]))
    }

    #[test]
    fn missing_versions_fall_back_to_the_standard_icon() {
        let icons = sample();
        assert_eq!(icons.len(), 2);
        assert_eq!((available(&icons[0], "light"), available(&icons[0], "dark")), ("light", ""));
        assert_eq!(url(&file(&icons[0], "light", "svg"), "svg"), format!("{FILES}/svg/home-assistant-light.svg"));
        assert!(has_format(&icons[0], "webp") && !has_format(&icons[1], "svg"));
    }

    #[test]
    fn search_ignores_separators_and_reads_tags() {
        let icons = sample();
        let names = |q: &str| matching(&icons, q).iter().map(|i| part(i, 1).to_owned()).collect::<Vec<_>>();
        assert_eq!(names("homeassistant"), ["home-assistant"]);
        assert_eq!(names("Assis_tant"), ["assistant", "home-assistant"]);
        assert_eq!(names("automation"), ["home-assistant"]);
        assert_eq!(names("умный дом"), Vec::<String>::new());
    }

    #[test]
    fn preferences_have_defaults_and_are_checked() {
        let normal = Preferences::of(&Value::Null);
        assert_eq!((normal.variant(), normal.format.as_str(), normal.hours), ("", "png", 24));
        let form = |hours: &str, folder: &str| {
            checked(&json!({"theme": "dark", "defaultFormat": "svg", "downloadLocation": folder, "refreshInterval": hours}))
        };
        for (hours, folder) in [("0", "~/x"), ("-1", "~/x"), ("ж", "~/x"), ("1.5", "~/x"), ("24", ""), ("24", "x/y")] {
            assert!(form(hours, folder).is_err(), "{hours} {folder}");
        }
        let saved = Preferences::of(&form(" 6 ", "~/Icons").unwrap());
        assert_eq!((saved.variant(), saved.format.as_str(), saved.hours), ("dark", "svg", 6));
    }
}
