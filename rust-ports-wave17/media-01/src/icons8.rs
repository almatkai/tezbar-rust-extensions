//! Icons8: search icons, keep pinned and recent ones, recolour and save them.
use crate::{
    pictures,
    shared::{self, account_key, blocking, cached, entered, field, int, pages, push, query, show, top, wanted, Step},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const KEY_PAGE: &str = "https://developers.icons8.com";
const TITLE: &str = "Search Icons";
const SHOWN: usize = 100;
const MOST_KEPT: usize = 1000;
const SIZES: [&str; 5] = ["32", "64", "128", "256", "512"];

// ---- Options for saving ----

const NAMED: [(&str, &str); 20] = [
    ("black", "#000000"), ("white", "#ffffff"), ("gray", "#808080"), ("grey", "#808080"), ("silver", "#c0c0c0"), ("red", "#ff0000"),
    ("maroon", "#800000"), ("orange", "#ffa500"), ("gold", "#ffd700"), ("yellow", "#ffff00"), ("lime", "#00ff00"), ("green", "#008000"),
    ("teal", "#008080"), ("cyan", "#00ffff"), ("blue", "#0000ff"), ("navy", "#000080"), ("purple", "#800080"), ("magenta", "#ff00ff"),
    ("pink", "#ffc0cb"), ("brown", "#a52a2a"),
];

/// `#rrggbb` from a hex value with or without `#`, `rgb(1, 2, 3)` or a common English name.
fn color(raw: &str) -> Option<String> {
    let raw = raw.trim().to_lowercase();
    if let Some((_, hex)) = NAMED.iter().find(|(name, _)| *name == raw) {
        return Some((*hex).to_owned());
    }
    if let Some(parts) = raw.strip_prefix("rgb(").and_then(|rest| rest.strip_suffix(')')) {
        let parts: Vec<u8> = parts.split(',').map(|part| part.trim().parse().ok()).collect::<Option<_>>()?;
        let [red, green, blue] = parts[..] else { return None };
        return Some(format!("#{red:02x}{green:02x}{blue:02x}"));
    }
    let hex = raw.strip_prefix('#').unwrap_or(&raw);
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        3 => Some(hex.chars().fold(String::from("#"), |out, c| format!("{out}{c}{c}"))),
        6 => Some(format!("#{hex}")),
        _ => None,
    }
}

fn channels(color: &str) -> Option<[u8; 3]> {
    let number = u32::from_str_radix(color.strip_prefix('#')?, 16).ok()?;
    let [_, red, green, blue] = number.to_be_bytes();
    Some([red, green, blue])
}

#[derive(Clone, Debug, PartialEq)]
struct Options {
    folder: String,
    color: String,
    /// Empty when transparent.
    background: String,
    padding: i64,
    size: String,
    format: String,
}

impl Options {
    fn read(saved: &Value) -> Self {
        let one_of = |name: &str, all: &[&str], standard: &str| {
            let value = ui::text(saved, name);
            if all.contains(&value) { value } else { standard }.to_owned()
        };
        let folder = ui::text(saved, "folder");
        Self {
            folder: if folder.is_empty() { "~/Downloads" } else { folder }.to_owned(),
            color: color(ui::text(saved, "color")).unwrap_or_else(|| "#000000".into()),
            background: color(ui::text(saved, "background")).unwrap_or_default(),
            padding: int(&saved["padding"]).unwrap_or_default().clamp(-50, 50),
            size: one_of("size", &SIZES, "256"),
            format: one_of("format", &["png", "jpg", "webp"], "png"),
        }
    }

    /// Checks a submitted form.
    fn from_form(payload: &Value) -> Result<Self, String> {
        let folder = entered(payload, "downloadPath");
        if !shared::expand_home(&folder).is_dir() {
            return Err("There is no folder at that download path".into());
        }
        let background = entered(payload, "backgroundColor");
        let clear = matches!(background.to_lowercase().as_str(), "" | "transparent" | "none" | "clear");
        const HELP: &str = "Use a color like #1e90ff, rgb(30, 144, 255) or blue";
        let background = if clear { String::new() } else { color(&background).ok_or(HELP)? };
        let padding = entered(payload, "padding");
        let padding = if padding.is_empty() { Some(0) } else { padding.parse().ok() };
        let saved = json!({
            "folder": folder,
            "color": color(&entered(payload, "iconColor")).ok_or(HELP)?,
            "background": background,
            "padding": padding.filter(|p: &i64| (-50..=50).contains(p)).ok_or("The padding must be a whole number from -50 to 50")?,
            "size": entered(payload, "imageSize"),
            "format": entered(payload, "imageFormat"),
        });
        Ok(Self::read(&saved))
    }

    fn save(&self) -> Value {
        json!({"folder": self.folder, "color": self.color, "background": self.background, "padding": self.padding, "size": self.size, "format": self.format})
    }
}

// ---- Icons ----

/// The part of an icon that is kept: `{id, name, common, platform, colored}`.
fn trim(icon: &Value) -> Option<Value> {
    let (id, common, platform) = (show(&icon["id"]), show(&icon["commonName"]), show(&icon["platform"]));
    let name = Some(show(&icon["name"])).filter(|name| !name.is_empty()).unwrap_or_else(|| common.clone());
    (!id.is_empty() && !common.is_empty() && !platform.is_empty())
        .then(|| json!({"id": id, "name": name, "common": common, "platform": platform, "colored": icon["isColor"] == true}))
}

fn image(icon: &Value, size: &str, color: &str) -> Result<String, String> {
    let mut url = Url::parse("https://img.icons8.com/").map_err(|_| "Invalid address")?;
    if let Ok(mut path) = url.path_segments_mut() {
        path.pop_if_empty().push(ui::text(icon, "platform")).push(size);
        if icon["colored"] != true {
            path.push(color.trim_start_matches('#'));
        }
        path.push(&format!("{}.png", ui::text(icon, "common")));
    }
    Ok(url.into())
}

/// Black and white icons would be invisible in one of the two themes of the app.
fn visible(color: &str) -> &str {
    if matches!(color, "#000000" | "#ffffff") { "#808080" } else { color }
}

fn page(icon: &Value) -> Result<String, String> {
    let mut url = Url::parse("https://icons8.com/icon").map_err(|_| "Invalid address")?;
    if let Ok(mut path) = url.path_segments_mut() {
        path.push(ui::text(icon, "id")).push(ui::text(icon, "common"));
    }
    Ok(url.into())
}

/// The value of an attribute in the first tag, and where the whole attribute is.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<(&'a str, std::ops::Range<usize>)> {
    let mut from = 0;
    while let Some(found) = tag.get(from..)?.find(name) {
        let start = from + found;
        from = start + name.len();
        let before = tag.get(..start)?.ends_with(char::is_whitespace);
        let Some(value) = tag.get(from..)?.strip_prefix('=').filter(|_| before) else { continue };
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let inner = value.get(1..)?;
        let end = inner.find(quote)?;
        return Some((inner.get(..end)?, start..from + 1 + 1 + end + 1));
    }
    None
}

/// Applies color, background and padding to the code of an icon.
fn configure(svg: &str, colored: bool, options: &Options) -> Result<String, String> {
    const ODD: &str = "Icons8 sent an SVG that Tezbar could not change";
    let start = svg.find("<svg").ok_or(ODD)? + 4;
    let end = start + svg.get(start..).and_then(|rest| rest.find('>')).ok_or(ODD)?;
    let (mut tag, rest) = (svg.get(start..end).ok_or(ODD)?.to_owned(), svg.get(end..).ok_or(ODD)?);
    if !colored {
        if let Some((_, place)) = attribute(&tag, "fill") {
            tag.replace_range(place, "");
        }
        tag = format!(" fill=\"{}\"{tag}", options.color);
    }
    let mut ground = String::new();
    if options.padding != 0 || !options.background.is_empty() {
        if tag.ends_with('/') {
            return Err(ODD.into());
        }
        let numbers = |text: &str| -> Vec<f64> { text.split([' ', ',']).filter_map(|n| n.trim().trim_end_matches("px").parse().ok()).filter(|n: &f64| n.is_finite()).collect() };
        let side = |name| attribute(&tag, name).and_then(|(value, _)| numbers(value).first().copied());
        let area = match attribute(&tag, "viewBox") {
            Some((value, _)) => numbers(value),
            None => vec![0.0, 0.0, side("width").ok_or(ODD)?, side("height").ok_or(ODD)?],
        };
        let [x, y, width, height] = area[..] else { return Err(ODD.into()) };
        // A padding of 20 makes the drawing 20 % smaller: the visible area grows around it.
        let scale = 1.0 - options.padding as f64 / 100.0;
        let (wide, high) = (width / scale, height / scale);
        let round = |n: f64| (n * 10_000.0).round() / 10_000.0 + 0.0;
        let [x, y, wide, high] = [x - (wide - width) / 2.0, y - (high - height) / 2.0, wide, high].map(round);
        if let Some((_, place)) = attribute(&tag, "viewBox") {
            tag.replace_range(place, "");
        }
        tag.push_str(&format!(" viewBox=\"{x} {y} {wide} {high}\""));
        if !options.background.is_empty() {
            ground = format!("<rect x=\"{x}\" y=\"{y}\" width=\"{wide}\" height=\"{high}\" fill=\"{}\"/>", options.background);
        }
    }
    let inner = rest.get(1..).ok_or(ODD)?;
    Ok(format!("{}{tag}>{ground}{inner}", svg.get(..start).ok_or(ODD)?))
}

// ---- The service ----

async fn get(address: &str, parameters: &[(&str, &str)], token: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let mut url = Url::parse_with_params(address, parameters).map_err(|_| "Invalid address")?;
    let place = account_key(token, url.as_str());
    url.query_pairs_mut().append_pair("token", token);
    cached(&place, fresh, async {
        let reply = web::Request::get(url).limit(16 * 1024 * 1024).timeout(15).send().await?;
        if matches!(reply.status, 401 | 403) {
            return Err("Icons8 did not accept the API key. Check it in the extension settings.".into());
        }
        reply.success()?.json()
    })
    .await
}

async fn styles(token: &str, fresh: bool) -> Result<Vec<(String, String)>, String> {
    let data = get("https://api-icons.icons8.com/publicApi/platforms", &[("limit", "588")], token, fresh).await?;
    let mut styles: Vec<(String, String)> = shared::list(&data["docs"])
        .iter()
        .filter(|style| int(&style["iconsCount"]).is_some_and(|count| count > 0))
        .map(|style| (show(&style["apiCode"]), show(&style["title"])))
        .filter(|(code, title)| !code.is_empty() && !title.is_empty())
        .collect();
    styles.sort_by_key(|(_, title)| title.to_lowercase());
    styles.dedup();
    Ok(styles)
}

async fn details(token: &str, icon: &Value, fresh: bool) -> Result<Value, String> {
    let data = get("https://api-icons.icons8.com/publicApi/icons/icon", &[("id", ui::text(icon, "id"))], token, fresh).await?;
    if data["icon"].is_object() { Ok(data["icon"].clone()) } else { Err("Icons8 sent an answer Tezbar could not read".into()) }
}

async fn svg(token: &str, icon: &Value, options: &Options) -> Result<String, String> {
    let details = details(token, icon, false).await?;
    let code = ui::text(&details, "svg").trim();
    let code = if code.contains("<svg") { Some(code.to_owned()) } else { STANDARD.decode(code).ok().and_then(|bytes| String::from_utf8(bytes).ok()) };
    let code = code.filter(|code| code.contains("<svg")).ok_or("Icons8 did not send the SVG of this icon. Your plan may not include it.")?;
    configure(&code, icon["colored"] == true, options)
}

// ---- Pinned and recent icons ----

async fn kept(ctx: &ExtensionContext) -> Result<Value, String> {
    sdk::read_store(ctx, "icons").await.map_err(|_| "Your pinned icons could not be read".into())
}

fn without(icons: &Value, id: &str) -> Vec<Value> {
    shared::list(icons).iter().filter(|icon| icon["id"] != id).cloned().collect()
}

fn in_style(icon: &Value, style: &str) -> bool {
    style.is_empty() || icon["platform"] == style
}

/// Changes what is kept. `kind` is `pinned` or `recent`.
fn keep(store: &mut Value, verb: &str, data: &Value) {
    let icon = &data["icon"];
    let id = ui::text(icon, "id");
    let kind = if data["kind"] == "recent" { "recent" } else { "pinned" };
    match verb {
        "used" if shared::list(&store["pinned"]).iter().any(|known| known["id"] == id) => {}
        "used" | "pin" => {
            let list = if verb == "pin" { "pinned" } else { "recent" };
            let recent = without(&store["recent"], id);
            store["recent"] = json!(recent);
            let mut icons = without(&store[list], id);
            icons.insert(0, icon.clone());
            icons.truncate(MOST_KEPT);
            store[list] = json!(icons);
        }
        "forget" => store[kind] = json!(without(&store[kind], id)),
        "swap" => {
            let place = |id: &Value| shared::list(&store["pinned"]).iter().position(|known| known["id"] == *id);
            if let (Some(a), Some(b)) = (place(&icon["id"]), place(&data["with"])) {
                if let Some(icons) = store["pinned"].as_array_mut() {
                    icons.swap(a, b);
                }
            }
        }
        "clear" => {
            let style = ui::text(data, "style");
            store[kind] = shared::list(&store[kind]).iter().filter(|icon| !in_style(icon, style)).cloned().collect();
        }
        _ => {}
    }
}

async fn change(ctx: &ExtensionContext, verb: &str, data: Value) -> Result<(), String> {
    let verb = verb.to_owned();
    sdk::update_store(ctx, "icons", move |store| {
        if !store.is_object() {
            *store = json!({});
        }
        keep(store, &verb, &data);
        Ok(())
    })
    .await?;
    Ok(())
}

async fn options(ctx: &ExtensionContext) -> Options {
    Options::read(&sdk::read_store(ctx, "options").await.unwrap_or_default())
}

// ---- Screens ----

fn icon_actions(view: &mut ui::View, icon: &Value, options: &Options, listed: bool) -> Vec<String> {
    let mut actions = vec![];
    if listed {
        actions.push(view.action("View Icon", "view", icon.clone()));
    }
    actions.extend([
        view.action("Open in Browser", "visit", icon.clone()),
        view.action("Configure Icon", "push", json!({"configure": icon})),
        view.action("Download SVG Icon", "save-svg", icon.clone()),
        view.action(&format!("Download {} Icon", options.format.to_uppercase()), "save-image", icon.clone()),
        view.action("Copy SVG Code", "copy-svg", icon.clone()),
        view.action("Copy Image URL", "copy-url", icon.clone()),
    ]);
    actions
}

async fn draw_list(ctx: &ExtensionContext, payload: &Value, state: &mut Value, token: &str, fresh: bool) -> CoreResult {
    let (style, text) = (ui::text(&top(state), "style").to_owned(), query(state));
    let mut choices = vec![(String::new(), "All Styles".to_owned())];
    match styles(token, fresh).await {
        Ok(styles) => choices.extend(styles),
        Err(reason) if reason.contains("API key") => return Ok(shared::needs_key(state, "Icons8 did not accept your API key", &reason, KEY_PAGE)),
        // The styles are only a filter; the search may still work.
        Err(_) => {}
    }
    let options = options(ctx).await;
    let mut view = ui::View::default();
    let menu = shared::menu(&mut view, "Icon Styles", &style, "set", json!({"$": "style", "pages": 1}), &choices);
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let small = shared::preference(payload, "gridSize") != "medium";
    let (columns, size) = if small { (8, "128") } else { (5, "256") };
    let props = json!({"columns": columns, "searchBarAccessory": menu, "searchBarPlaceholder": "Search icons"});
    let store = match kept(ctx).await {
        Ok(store) => store,
        Err(reason) => return Ok(shared::notice(state, view, "Your icons could not be opened", &reason, &[refresh], Some(menu))),
    };
    let tile = |kind: &str, icon: &Value, actions: &[String]| -> Result<Value, String> {
        let (id, name) = (format!("{kind}-{}", ui::text(icon, "id")), ui::text(icon, "name"));
        Ok(shared::tile(&id, name, "", &image(icon, size, visible(&options.color))?, "🖼️", actions))
    };
    let pinned: Vec<&Value> = shared::list(&store["pinned"]).iter().filter(|icon| in_style(icon, &style)).collect();

    if text.is_empty() {
        let rows = usize::try_from(int(&json!(shared::preference(payload, "numRecentRows"))).unwrap_or(2).clamp(0, 4)).unwrap_or(2);
        let recent: Vec<&Value> = shared::list(&store["recent"]).iter().filter(|icon| in_style(icon, &style)).take(rows * columns).collect();
        if pinned.is_empty() && recent.is_empty() {
            return Ok(shared::notice(state, view, "Search Icons8", "Type what the icon should show. Pinned and recent icons appear here.", &[refresh], Some(menu)));
        }
        let mut sections = vec![];
        for (kind, title, icons) in [("pinned", "Pinned Icons", &pinned), ("recent", "Recent Icons", &recent)] {
            let mut tiles = vec![];
            for (index, icon) in icons.iter().enumerate() {
                let mut actions = icon_actions(&mut view, icon, &options, true);
                let mine = json!({"icon": icon, "kind": kind, "style": style});
                if kind == "pinned" {
                    let before = index.checked_sub(1).and_then(|index| icons.get(index));
                    for (title, other) in [("Move Back", before), ("Move Forward", icons.get(index + 1))] {
                        if let Some(other) = other {
                            actions.push(view.action(title, "swap", json!({"icon": icon, "with": other["id"]})));
                        }
                    }
                } else {
                    actions.push(view.action("Pin Icon", "pin", mine.clone()));
                }
                actions.push(view.action(if kind == "pinned" { "Unpin Icon" } else { "Remove from Recent" }, "forget", mine.clone()));
                actions.push(view.action(if kind == "pinned" { "Clear Pinned Icons" } else { "Clear Recent Icons" }, "clear", mine));
                actions.push(refresh.clone());
                tiles.push(tile(kind, icon, &actions)?);
            }
            if !tiles.is_empty() {
                sections.push(ui::node("Grid.Section", json!({"title": title}), tiles));
            }
        }
        return Ok(shared::finish(state, view, TITLE, ui::node("Grid", props, sections)));
    }

    let amount = shared::preference(payload, "numResults");
    let amount = if ["256", "512", "1024", "2048"].contains(&amount.as_str()) { amount.as_str() } else { "512" };
    let mut parameters = vec![("term", text.as_str()), ("amount", amount)];
    if !style.is_empty() {
        parameters.push(("platform", style.as_str()));
    }
    let parameters = parameters.as_slice();
    let load = |page: i64| async move {
        let data = get("https://search.icons8.com/api/iconsets/v5/search", parameters, token, fresh && page == 1).await?;
        let all = data["icons"].as_array().ok_or("Icons8 sent an answer Tezbar could not read")?;
        let start = usize::try_from(page - 1).unwrap_or_default() * SHOWN;
        let rows: Vec<Value> = all.iter().skip(start).take(SHOWN).filter_map(trim).collect();
        Ok(json!({"rows": rows, "more": all.len() > start + SHOWN}))
    };
    let result = match pages(wanted(state), load).await {
        Ok(result) => result,
        Err(reason) => return Ok(shared::notice(state, view, "The search did not work", &reason, &[refresh], Some(menu))),
    };
    if result.rows.is_empty() {
        return Ok(shared::notice(state, view, "No icons found", "Try another word or style.", &[refresh], Some(menu)));
    }
    let mut tiles = vec![];
    let mut seen = std::collections::BTreeSet::new();
    for icon in &result.rows {
        if !seen.insert(ui::text(icon, "id")) {
            continue;
        }
        let mut actions = icon_actions(&mut view, icon, &options, true);
        let is_pinned = pinned.iter().any(|known| known["id"] == icon["id"]);
        let (title, verb) = if is_pinned { ("Unpin Icon", "forget") } else { ("Pin Icon", "pin") };
        actions.push(view.action(title, verb, json!({"icon": icon, "kind": "pinned"})));
        actions.push(refresh.clone());
        tiles.push(tile("found", icon, &actions)?);
    }
    let mut reply = shared::finish(state, view, TITLE, ui::node("Grid", props, tiles));
    result.attach(state, &mut reply);
    Ok(reply)
}

async fn draw_icon(ctx: &ExtensionContext, state: &mut Value, token: &str, icon: &Value, fresh: bool) -> CoreResult {
    let details = match details(token, icon, fresh).await {
        Ok(details) => details,
        Err(reason) => return Ok(shared::failed(state, "The icon could not be loaded", &reason)),
    };
    let options = options(ctx).await;
    let mut view = ui::View::default();
    let mut actions = icon_actions(&mut view, icon, &options, false);
    actions.push(view.action("Pin Icon", "pin", json!({"icon": icon})));
    let tags: Vec<String> = shared::list(&details["tags"]).iter().map(show).filter(|tag| !tag.is_empty()).take(10).collect();
    let yes = |value: &Value, yes: &str, no: &str| value.as_bool().map(|is| if is { yes } else { no }.to_owned()).unwrap_or_default();
    let mut facts = shared::labels("Detail", &[("Style", show(&details["platformName"])), ("Category", show(&details["categoryName"]))]);
    facts.extend(shared::tags("Detail", "Tags", &tags));
    facts.extend(shared::labels("Detail", &[
        ("Type", yes(&details["isFree"], "Free", "Premium")),
        ("Animated", yes(&details["isAnimated"], "Yes", "No")),
        ("Published", show(&details["publishedAt"]).chars().take(10).collect()),
        ("Color", if icon["colored"] == true { "Fixed".into() } else { options.color.clone() }),
    ]));
    let name = ui::text(icon, "name");
    let markdown = format!("# {}\n\n![]({})", ui::escape_markdown(name), image(icon, "256", visible(&options.color))?);
    Ok(shared::finish(state, view, name, shared::detail(&markdown, facts, &actions)))
}

async fn draw_form(ctx: &ExtensionContext, state: &mut Value, icon: &Value) -> Value {
    let options = options(ctx).await;
    let mut view = ui::View::default();
    let submit = view.submit("Save Options", "configured", icon.clone());
    let name = ui::text(icon, "name");
    let background = if options.background.is_empty() { "transparent" } else { &options.background };
    let mut fields = vec![
        field("TextField", "downloadName", "Download Name", state["names"][ui::text(icon, "id")].as_str().unwrap_or_default(), name),
        field("TextField", "downloadPath", "Download Path", &options.folder, "Full path of a folder"),
        shared::choice("imageSize", "Image Size", &options.size, &SIZES.map(|size| (size, size))),
        shared::choice("imageFormat", "Image Format", &options.format, &[("png", "PNG"), ("jpg", "JPG"), ("webp", "WEBP")]),
        field("TextField", "iconColor", "Icon Color", &options.color, "#1e90ff"),
        field("TextField", "backgroundColor", "Background Color", background, "transparent"),
        field("TextField", "padding", "Icon Padding", &options.padding.to_string(), "-50 to 50"),
        shared::remark("Note", "Padding changes only SVG files. The background is used for SVG and JPG files."),
    ];
    if icon["colored"] == true {
        fields.push(shared::remark("Color", "This icon has its own colors, which stay as they are."));
    }
    shared::finish(state, view, "Configure Icon", shared::form(&[submit], fields))
}

/// The picture in the chosen format. Icons8 sends PNG; the others are converted.
fn convert(png: Vec<u8>, options: &Options) -> Result<Vec<u8>, String> {
    match options.format.as_str() {
        "jpg" => pictures::jpeg(&pictures::decode(&png)?, channels(&options.background).unwrap_or([255; 3]), 92),
        "webp" => pictures::webp(&pictures::decode(&png)?),
        _ => Ok(png),
    }
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let step = shared::step(ctx, op, payload, state, json!({"q": "", "style": ""})).await?;
    if let Step::Done(reply) = step {
        return Ok(reply);
    }
    let Some(token) = shared::key(payload, "apiKey") else {
        return Ok(shared::needs_key(state, "Add your Icons8 API key", "Icons8 needs an API key. Copy yours into the extension settings.", KEY_PAGE));
    };
    let mut fresh = false;
    let mut notice = Value::Null;
    match step {
        Step::Show { fresh: again } => fresh = again,
        Step::Verb(verb, data) => {
            let said = |title: &str| ui::toast(title, "", true);
            let options = options(ctx).await;
            let named = state["names"][ui::text(&data, "id")].as_str().filter(|name| !name.is_empty()).unwrap_or(ui::text(&data, "name")).to_owned();
            match verb.as_str() {
                "view" => push(state, json!({"icon": data})),
                "visit" => notice = ui::open_url(ctx, &page(&data)?).await?,
                "copy-url" => {
                    ui::copy_text(ctx, &image(&data, &options.size, &options.color)?, "").await?;
                    notice = said("Image URL copied");
                }
                "copy-svg" => {
                    ui::copy_text(ctx, &svg(&token, &data, &options).await?, "").await?;
                    notice = said("SVG code copied");
                }
                "save-svg" => {
                    let code = svg(&token, &data, &options).await?;
                    let path = shared::save(&options.folder, &named, "svg", code.into_bytes()).await?;
                    notice = ui::toast("SVG icon saved", &path.to_string_lossy(), true);
                }
                "save-image" => {
                    let png = shared::fetch_picture(&image(&data, &options.size, &options.color)?).await?;
                    let chosen = options.clone();
                    let bytes = blocking(move || convert(png, &chosen)).await?;
                    let path = shared::save(&options.folder, &named, &options.format, bytes).await?;
                    notice = ui::toast(&format!("{} icon saved", options.format.to_uppercase()), &path.to_string_lossy(), true);
                }
                "configured" => {
                    let new = Options::from_form(payload)?.save();
                    sdk::update_store(ctx, "options", move |store| {
                        *store = new;
                        Ok(())
                    })
                    .await?;
                    if !state["names"].is_object() {
                        state["names"] = json!({});
                    }
                    state["names"][ui::text(&data, "id")] = json!(shared::show(&json!(entered(payload, "downloadName"))));
                    shared::pop(state);
                    notice = said("Options saved");
                }
                "clear" => {
                    let recent = data["kind"] == "recent";
                    let (title, text) = if recent { ("Clear recent icons?", "The shown list of recent icons is emptied.") } else { ("Clear pinned icons?", "All icons in the shown list are unpinned.") };
                    if !shared::confirm(ctx, title, text, "Clear").await? {
                        return Ok(sdk::unchanged());
                    }
                    change(ctx, "clear", data.clone()).await?;
                }
                "pin" | "forget" | "swap" => {
                    change(ctx, &verb, data.clone()).await?;
                    if verb == "pin" {
                        notice = said("Icon pinned");
                    }
                }
                _ => {}
            }
            if matches!(verb.as_str(), "view" | "visit" | "copy-url" | "copy-svg" | "save-svg" | "save-image") {
                // The action itself worked; a list that cannot be written is reported when it is read.
                let _ = change(ctx, "used", json!({"icon": data})).await;
            }
        }
        Step::Done(_) => {}
    }
    let screen = top(state);
    let mut reply = if screen["configure"].is_object() {
        draw_form(ctx, state, &screen["configure"]).await
    } else if screen["icon"].is_object() {
        draw_icon(ctx, state, &token, &screen["icon"], fresh).await?
    } else {
        draw_list(ctx, payload, state, &token, fresh).await?
    };
    if notice["effects"].is_array() {
        reply["effects"] = notice["effects"].take();
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(change: Value) -> Options {
        Options::read(&change)
    }

    #[test]
    fn colors_are_read_in_every_usual_form() {
        for (raw, expected) in [("#FFF", "#ffffff"), ("1e90ff", "#1e90ff"), (" rgb(30, 144,255) ", "#1e90ff"), ("Blue", "#0000ff")] {
            assert_eq!(color(raw).as_deref(), Some(expected), "{raw}");
        }
        for bad in ["", "#", "#12", "#1234567", "rgb(1,2)", "rgb(1,2,300)", "синий", "#ggg", "red\"/>"] {
            assert_eq!(color(bad), None, "{bad}");
        }
        assert_eq!(channels("#1e90ff"), Some([30, 144, 255]));
        assert_eq!(channels(""), None);
    }

    #[test]
    fn saved_options_fall_back_to_the_standard() {
        let odd = options(json!({"size": "9999", "format": "exe", "padding": 900, "color": "x", "background": 5}));
        assert_eq!(odd, Options { padding: 50, ..options(json!(null)) });
        assert_eq!((odd.size.as_str(), odd.format.as_str(), odd.color.as_str(), odd.background.as_str()), ("256", "png", "#000000", ""));
        assert_eq!(options(odd.save()), odd);
    }

    #[test]
    fn svg_code_gets_color_background_and_padding() {
        let svg = r#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" fill='red' viewBox="0 0 48 48" width="48px"><path fill="none" d="M0 0"/></svg>"#;
        let plain = configure(svg, false, &options(json!({"color": "#123456"}))).unwrap();
        assert!(plain.contains(r##"<svg fill="#123456""##) && !plain.contains("'red'") && plain.contains(r#"<path fill="none""#), "{plain}");
        assert_eq!(configure(svg, true, &options(json!({}))).unwrap(), svg);
        let full = configure(svg, true, &options(json!({"padding": 20, "background": "white"}))).unwrap();
        assert!(full.contains(r##"viewBox="-6 -6 60 60"><rect x="-6" y="-6" width="60" height="60" fill="#ffffff"/><path"##), "{full}");
        assert_eq!(full.matches("viewBox").count(), 1);
        let zoomed = configure(r#"<svg width="10" height="20"></svg>"#, true, &options(json!({"padding": -25}))).unwrap();
        assert!(zoomed.contains(r#"viewBox="1 2 8 16""#), "{zoomed}");
        for bad in ["", "<svg", "<html>", "<svg/>"] {
            assert!(configure(bad, true, &options(json!({"padding": 5}))).is_err(), "{bad}");
        }
    }

    #[test]
    fn addresses_cannot_be_changed_by_a_name() {
        let icon = json!({"id": "a/b", "common": "../x?y", "platform": "ios", "colored": false});
        assert_eq!(image(&icon, "128", "#00ff00").unwrap(), "https://img.icons8.com/ios/128/00ff00/..%2Fx%3Fy.png");
        assert_eq!(page(&icon).unwrap(), "https://icons8.com/icon/a%2Fb/..%2Fx%3Fy");
        assert!(trim(&json!({"id": "1", "name": "A"})).is_none());
    }

    #[test]
    fn pinned_and_recent_icons_stay_apart() {
        let icon = |id: &str| json!({"id": id, "platform": if id == "3" { "ios" } else { "color" }});
        let mut store = json!({});
        for id in ["1", "2", "1", "3"] {
            keep(&mut store, "used", &json!({"icon": icon(id)}));
        }
        assert_eq!(store["recent"], json!([icon("3"), icon("1"), icon("2")]));
        keep(&mut store, "pin", &json!({"icon": icon("1")}));
        keep(&mut store, "pin", &json!({"icon": icon("2")}));
        keep(&mut store, "used", &json!({"icon": icon("1")}));
        assert_eq!((&store["pinned"], &store["recent"]), (&json!([icon("2"), icon("1")]), &json!([icon("3")])));
        keep(&mut store, "swap", &json!({"icon": icon("1"), "with": "2"}));
        assert_eq!(store["pinned"], json!([icon("1"), icon("2")]));
        keep(&mut store, "swap", &json!({"icon": icon("1"), "with": "gone"}));
        keep(&mut store, "clear", &json!({"kind": "pinned", "style": "ios"}));
        assert_eq!(store["pinned"], json!([icon("1"), icon("2")]));
        keep(&mut store, "forget", &json!({"kind": "pinned", "icon": icon("1")}));
        keep(&mut store, "clear", &json!({"kind": "recent", "style": ""}));
        assert_eq!(store, json!({"pinned": [icon("2")], "recent": []}));
    }
}
