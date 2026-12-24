//! Brand Icons: search the Simple Icons collection and copy, open or badge a logo.
//! The index and the drawings come from the `simple-icons` npm package at run time.
use crate::kit::{self, Catalog, IconFile, Loaded, Window};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const PACKAGE: &str = "simple-icons";
const RELEASES: &str = "https://github.com/simple-icons/simple-icons/releases";
const RELEASES_API: &str = "https://api.github.com/repos/simple-icons/simple-icons/releases?per_page=10";
const NEW_ISSUE: &str = "https://github.com/simple-icons/simple-icons/issues/new";
/// Where the index is in current, older and the oldest releases.
const INDEX_FILES: [&str; 3] = ["data/simple-icons.json", "_data/simple-icons.json", "distribution/icons.json"];
/// The icon font numbers its characters from here, in index order.
const FONT_START: u32 = 0xEA01;
const SIZES: [(&str, &str); 3] = [("small", "Small"), ("medium", "Medium"), ("large", "Large")];
const IMAGE_BUDGET: usize = 1_300_000;

struct Icon {
    title: String,
    slug: String,
    /// Six hexadecimal digits.
    hex: String,
    source: String,
    guidelines: String,
    license: String,
    license_url: String,
    aliases: Vec<String>,
    code: u32,
    /// Lower-case names to search.
    keys: Vec<String>,
}

struct Pack {
    package: String,
    version: String,
    icons: Vec<Icon>,
}

impl Pack {
    fn find(&self, slug: &str) -> Option<&Icon> {
        self.icons.iter().find(|icon| icon.slug == slug)
    }

    /// The folder for this pack's drawings; a scoped package name contains a slash.
    fn folder(&self) -> String {
        let name: String =
            self.package.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        format!("{name}@{}", self.version)
    }

    fn file(&self, icon: &Icon) -> IconFile {
        let url = kit::npm_file(&self.package, &self.version, &format!("icons/{}.svg", icon.slug));
        IconFile { name: icon.slug.clone(), url }
    }
}

static PACKS: Catalog<Pack> = Catalog::new("catalog", kit::DAY, parse_store);

// ---------------------------------------------------------------- The index

/// Which npm release the "Release Version" setting means.
fn wanted_release(setting: &str) -> Result<(String, String), String> {
    let setting = setting.trim();
    let named = match setting.split_once(':') {
        Some(("npm", rest)) => rest,
        Some(_) => return Err("Release Version must be an npm version such as simple-icons@14".into()),
        None => setting,
    };
    // A leading @ belongs to a scoped name, not to a version.
    let (name, version) = match named.char_indices().skip(1).find(|(_, c)| *c == '@') {
        Some((at, _)) => (&named[..at], &named[at + 1..]),
        None if named.is_empty() => (PACKAGE, "latest"),
        None if named == "latest" || named.starts_with(|c: char| c.is_ascii_digit() || "^~".contains(c)) => {
            (PACKAGE, named)
        }
        None => (named, "latest"),
    };
    let parts: Vec<&str> = name.strip_prefix('@').map_or_else(|| vec![name], |scoped| scoped.split('/').collect());
    let version = if version.is_empty() { "latest" } else { version };
    let valid = parts.len() == 1 + usize::from(name.starts_with('@'))
        && parts.iter().all(|part| kit::safe_name(part))
        && version.len() <= 60
        && version.bytes().all(|b| b.is_ascii_alphanumeric() || b".-+^~*".contains(&b));
    if valid {
        Ok((name.into(), version.into()))
    } else {
        Err("Release Version must be an npm version such as simple-icons@14".into())
    }
}

fn plain_letter(c: char) -> Option<&'static str> {
    Some(match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' => "a",
        'ç' | 'ć' | 'č' => "c",
        'đ' | 'ď' => "d",
        'è'..='ë' | 'ē' | 'ė' | 'ę' | 'ě' => "e",
        'ğ' | 'ģ' => "g",
        'ħ' => "h",
        'ì'..='ï' | 'ī' | 'į' | 'ı' => "i",
        'ĸ' | 'ķ' => "k",
        'ŀ' | 'ł' | 'ļ' | 'ľ' => "l",
        'ñ' | 'ń' | 'ň' | 'ņ' => "n",
        'ò'..='ö' | 'ø' | 'ō' | 'ő' => "o",
        'ř' => "r",
        'ß' => "ss",
        'ś' | 'š' | 'ş' | 'ș' => "s",
        'ŧ' | 'ť' | 'ţ' | 'ț' => "t",
        'ù'..='ü' | 'ū' | 'ů' | 'ű' | 'ų' => "u",
        'ý' | 'ÿ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        _ => return None,
    })
}

/// File names in releases whose index does not list them. The rule changed in versions 4 and 5.
fn slug_of(title: &str, major: u32) -> String {
    let title = title.to_lowercase();
    let last = title.chars().count().saturating_sub(1);
    let mut slug = String::new();
    for (i, c) in title.chars().enumerate() {
        match c {
            '+' => slug.push_str("plus"),
            '.' | '&' => {
                let word = if c == '.' { "dot" } else { "and" };
                if major < 4 {
                    slug.push_str(if i > 0 { "-" } else { "" });
                    slug.push_str(word);
                    slug.push_str(if i < last { "-" } else { "" });
                } else {
                    slug.push_str(word);
                }
            }
            '-' if major < 5 => slug.push('-'),
            c if c.is_ascii_alphanumeric() => slug.push(c),
            c => slug.push_str(plain_letter(c).unwrap_or_default()),
        }
    }
    slug
}

fn aliases(icon: &Value) -> Vec<String> {
    let aliases = &icon["aliases"];
    let translations = |value: &Value| -> Vec<String> {
        value.as_object().into_iter().flat_map(|l| l.values()).filter_map(Value::as_str).map(str::to_owned).collect()
    };
    let mut all = kit::strings(&aliases["aka"]);
    for other in kit::list(&aliases["dup"]) {
        all.extend(other["title"].as_str().map(str::to_owned));
        all.extend(translations(&other["loc"]));
    }
    all.extend(translations(&aliases["loc"]));
    let mut unique: Vec<String> = Vec::new();
    for name in all {
        if !name.is_empty() && !unique.contains(&name) {
            unique.push(name);
        }
    }
    unique
}

fn parse_store(value: &Value) -> Result<Pack, String> {
    let (package, version) = (ui::text(value, "package"), ui::text(value, "version"));
    let major = version.split('.').next().and_then(|m| m.parse().ok()).unwrap_or(u32::MAX);
    let mut icons = Vec::new();
    for (code, raw) in (FONT_START..).zip(kit::list(&value["icons"])) {
        let title = ui::text(raw, "title");
        let slug = match ui::text(raw, "slug") {
            "" => slug_of(title, major),
            slug => slug.to_owned(),
        };
        if title.is_empty() || !kit::safe_name(&slug) {
            continue;
        }
        let hex = ui::text(raw, "hex");
        let valid = hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit());
        let aliases = aliases(raw);
        let mut keys = vec![title.to_lowercase(), slug.clone()];
        keys.extend(aliases.iter().map(|a| a.to_lowercase()));
        let license = ui::text(&raw["license"], "type");
        let license_url = match ui::text(&raw["license"], "url") {
            "" if license.is_empty() => String::new(),
            "" => format!("https://spdx.org/licenses/{license}"),
            url => url.into(),
        };
        icons.push(Icon {
            title: title.into(),
            hex: if valid { hex.to_uppercase() } else { "000000".into() },
            source: ui::text(raw, "source").into(),
            guidelines: ui::text(raw, "guidelines").into(),
            license: license.into(),
            license_url,
            code,
            slug,
            aliases,
            keys,
        });
    }
    if icons.is_empty() || !kit::safe_name(version) {
        return Err("This release has no icon index that can be read".into());
    }
    Ok(Pack { package: package.into(), version: version.into(), icons })
}

async fn download_index(package: &str, version: &str) -> Result<Value, String> {
    for path in INDEX_FILES {
        let reply = web::Request::get(kit::npm_file(package, version, path)).timeout(20).send().await?;
        if reply.status == 404 {
            continue;
        }
        let mut index = reply.success()?.json()?;
        return Ok(if index["icons"].is_array() { index["icons"].take() } else { index });
    }
    Err(format!("{package}@{version} does not contain an icon index"))
}

async fn pack(ctx: &ExtensionContext, payload: &Value, force: bool) -> Result<Loaded<Pack>, String> {
    let (package, wanted) = wanted_release(ui::text(&payload["preferences"], "releaseVersion"))?;
    let key = format!("{package}@{wanted}");
    PACKS
        .load(ctx, &key, force, |previous| async move {
            let version = kit::npm_version(&package, &wanted).await?;
            if let Some(previous) = previous.filter(|p| p["version"] == *version) {
                return Ok(previous);
            }
            let icons = download_index(&package, &version).await?;
            let value = json!({"package": package, "version": version, "icons": icons});
            if let Ok(pack) = parse_store(&value) {
                kit::keep_only(ctx, &pack.folder()).await;
            }
            Ok(value)
        })
        .await
}

// ---------------------------------------------------------------- Searching

fn compact(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Whether `typed` is the start of `key` with at most `allowed` letters wrong, missing or extra.
fn nearly(typed: &[char], key: &str, allowed: usize) -> bool {
    let key: Vec<char> = key.chars().take(typed.len() + allowed).collect();
    let mut row: Vec<usize> = (0..=key.len()).collect();
    for (i, t) in typed.iter().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, k) in key.iter().enumerate() {
            let changed = corner + usize::from(t != k);
            corner = row[j + 1];
            row[j + 1] = changed.min(corner + 1).min(row[j] + 1);
        }
    }
    row.iter().any(|distance| *distance <= allowed)
}

/// Close matches first. Spelling mistakes count only when nothing matches as typed.
fn matching<'a>(icons: &'a [Icon], query: &str) -> (Vec<&'a Icon>, bool) {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (icons.iter().collect(), true);
    }
    let (short, word) = (compact(&query), format!(" {query}"));
    let mut found: Vec<((u8, usize), &Icon)> = icons
        .iter()
        .filter_map(|icon| {
            let rank = |key: &String| {
                let rank = if *key == query {
                    0
                } else if key.starts_with(&query) {
                    1
                } else if key.contains(&word) {
                    2
                } else if key.contains(&query) {
                    3
                } else if !short.is_empty() && compact(key).contains(&short) {
                    4
                } else {
                    return None;
                };
                Some((rank, key.chars().count()))
            };
            Some((icon.keys.iter().filter_map(rank).min()?, icon))
        })
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    if !found.is_empty() {
        return (found.into_iter().map(|(_, icon)| icon).collect(), true);
    }
    let typed: Vec<char> = short.chars().collect();
    let allowed = match typed.len() {
        0..=3 => return (vec![], false),
        4..=7 => 1,
        _ => 2,
    };
    let near = icons.iter().filter(|icon| icon.keys.iter().any(|key| nearly(&typed, &compact(key), allowed)));
    (near.collect(), false)
}

/// The same order for the whole session, and another one next time.
fn shuffle(icons: &mut [&Icon], seed: u64) {
    let place = |icon: &Icon| {
        icon.slug.bytes().fold(seed ^ 0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3).rotate_left(23)
        })
    };
    icons.sort_by_key(|icon| place(icon));
}

// ---------------------------------------------------------------- Colours and markup

/// How light a colour looks, from 0 for black to 1 for white.
fn brightness(hex: &str) -> f64 {
    let channel = |at: usize| {
        let value = hex.get(at..at + 2).and_then(|h| u8::from_str_radix(h, 16).ok()).unwrap_or_default();
        (f64::from(value) / 255.0).powf(2.2)
    };
    0.2126 * channel(0) + 0.7152 * channel(2) + 0.0722 * channel(4)
}

fn coloured(svg: &str, hex: &str) -> String {
    svg.replacen("<svg ", &format!("<svg fill=\"#{hex}\" "), 1)
}

/// The brand colour, or a neutral one where the brand colour would vanish in the theme.
fn image(svg: &str, hex: &str) -> Value {
    let bright = brightness(hex);
    let light = if bright > 0.8 { "57606A" } else { hex };
    let dark = if bright < 0.04 { "E6EDF3" } else { hex };
    kit::themed(kit::data_uri(&coloured(svg, light)), kit::data_uri(&coloured(svg, dark)))
}

/// The logo on a plate that contrasts with it, readable in either theme.
fn preview(svg: &str, hex: &str) -> Option<String> {
    let body = svg.get(svg.find("<svg")?..)?;
    let inner = body.get(body.find('>')? + 1..body.rfind("</svg>")?)?;
    let plate = if brightness(hex) > 0.6 { "24292F" } else { "FFFFFF" };
    Some(kit::data_uri(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"240\" height=\"240\" viewBox=\"0 0 40 40\">\
         <rect width=\"40\" height=\"40\" rx=\"6\" fill=\"#{plate}\"/>\
         <g transform=\"translate(8 8)\" fill=\"#{hex}\">{inner}</g></svg>"
    )))
}

fn path_of(svg: &str) -> Option<&str> {
    svg.split_once(" d=\"")?.1.split_once('"').map(|(path, _)| path)
}

fn badge_url(icon: &Icon) -> String {
    let label = icon.title.replace('-', "--").replace('_', "__");
    let ink = if brightness(&icon.hex) > 0.45 { "black" } else { "white" };
    format!(
        "https://img.shields.io/badge/{}-{}?logo={}&logoColor={ink}",
        sdk::encode_component(&label),
        icon.hex,
        icon.slug
    )
}

fn markdown_label(title: &str) -> String {
    title.replace('\\', "\\\\").replace('[', "\\[").replace(']', "\\]")
}

fn html_attribute(text: &str) -> String {
    text.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

/// How long ago something happened, in the largest fitting unit.
fn ago(time: &str) -> String {
    let Ok(then) = DateTime::parse_from_rfc3339(time) else { return "Date unknown".into() };
    let days = (Utc::now() - then.with_timezone(&Utc)).num_days();
    let (count, unit) = match days {
        i64::MIN..=0 => return "Today".into(),
        1..=60 => (days, "day"),
        61..=700 => (days / 30, "month"),
        _ => (days / 365, "year"),
    };
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

/// Release notes end each line with `(#123) (@author)`, which only links on GitHub.
fn without_credits(line: &str) -> &str {
    let mut line = line.trim_end();
    while let Some((before, last)) = line.rsplit_once(" (") {
        let credit = last.strip_suffix(')').is_some_and(|name| {
            name.starts_with(['#', '@']) && !name.contains([' ', ')'])
        });
        if !credit {
            break;
        }
        line = before;
    }
    line
}

// ---------------------------------------------------------------- Screens

const ACTIONS: [&str; 10] = [
    "OpenWith",
    "MakeBadge",
    "CopySvg",
    "CopyColor",
    "CopyTitle",
    "CopySlug",
    "CopyPath",
    "CopyCdn",
    "CopyJsdelivr",
    "CopyUnpkg",
];

struct Settings<'a>(&'a Value);

impl Settings<'_> {
    fn on(&self, name: &str, default: bool) -> bool {
        self.0["preferences"][name].as_bool().unwrap_or(default)
    }

    fn text(&self, name: &str) -> &str {
        ui::text(&self.0["preferences"], name)
    }

    fn paste(&self) -> bool {
        self.on("usePasteInsteadOfCopy", false)
    }

    fn verb(&self) -> &'static str {
        if self.paste() { "Paste" } else { "Copy" }
    }

    /// The drawing as it leaves the extension.
    fn finished(&self, svg: &str, hex: &str) -> String {
        if self.text("defaultLoadSvgAction") == "PureSvg" { svg.into() } else { coloured(svg, hex) }
    }
}

fn support_actions(view: &mut ui::View) -> Vec<String> {
    let request = |labels: &str, template: &str| format!("{NEW_ISSUE}?labels={labels}&template={template}.yml");
    vec![
        view.action("View Release Notes", "releases", Value::Null),
        view.action("Request a New Icon", "open", request("new+icon", "icon_request")),
        view.action("Report an Outdated Icon", "open", request("update+icon%2Fdata", "icon_update")),
    ]
}

fn icon_action(view: &mut ui::View, settings: &Settings, pack: &Pack, icon: &Icon, id: &str) -> String {
    let verb = settings.verb();
    let slug = icon.slug.as_str();
    let mut give = |what: &str, text: String| view.action(&format!("{verb} {what}"), "give", text);
    let file = |site: &str| format!("https://{site}/{}@{}/icons/{slug}.svg", pack.package, pack.version);
    match id {
        "OpenWith" => view.action("Open With\u{2026}", "openwith", slug),
        "MakeBadge" => view.action("Make Badge", "badge", slug),
        "CopySvg" => view.action(&format!("{verb} SVG"), "svg", slug),
        "CopyPath" => view.action(&format!("{verb} SVG Path"), "path", slug),
        "CopyColor" => give("Color", icon.hex.clone()),
        "CopyTitle" => give("Title", icon.title.clone()),
        "CopySlug" => give("Slug", slug.into()),
        "CopyCdn" => give("CDN Link", format!("https://cdn.simpleicons.org/{slug}")),
        "CopyJsdelivr" => give("jsDelivr Link", file("cdn.jsdelivr.net/npm")),
        _ => give("unpkg Link", file("unpkg.com")),
    }
}

async fn grid(ctx: &ExtensionContext, settings: &Settings<'_>, state: &mut Value, loaded: &Loaded<Pack>) -> Value {
    let pack = &loaded.data;
    let query = ui::text(state, "query").to_owned();
    let mut view = ui::View::default();
    let suggested = &state["suggestions"];
    let from_ai = suggested["query"] == *query && suggested["slugs"].is_array();
    let (mut found, exact) = if from_ai {
        (kit::strings(&suggested["slugs"]).iter().filter_map(|slug| pack.find(slug)).collect(), true)
    } else {
        matching(&pack.icons, &query)
    };
    if query.trim().is_empty() && settings.on("shuffleOnStart", false) {
        shuffle(&mut found, state["seed"].as_u64().unwrap_or_default());
    }
    let window = Window::of(state, found.len());
    let page = &found[window.start..window.end];
    let drawings = kit::icon_files(ctx, &pack.folder(), page.iter().map(|icon| pack.file(icon)).collect()).await;

    let mut budget = IMAGE_BUDGET;
    let tiles: Vec<Value> = page
        .iter()
        .map(|icon| {
            let slug = icon.slug.as_str();
            let actions = vec![
                view.action("See Details", "detail", slug),
                icon_action(&mut view, settings, pack, icon, "CopySvg"),
                icon_action(&mut view, settings, pack, icon, "CopyColor"),
            ];
            let picture = drawings.get(slug).map(|svg| image(svg, &icon.hex)).filter(|picture| {
                let size = picture.to_string().len();
                let fits = size <= budget;
                budget = budget.saturating_sub(if fits { size } else { 0 });
                fits
            });
            let picture = picture.unwrap_or_else(|| json!({"source": pack.file(icon).url}));
            ui::node(
                "Grid.Item",
                json!({
                    "id": slug,
                    "title": icon.title,
                    "content": {"value": picture, "tooltip": icon.title},
                    "actionIds": actions,
                }),
                vec![],
            )
        })
        .collect();

    let mut root_actions = vec![];
    if !exact && settings.on("enableAiSearch", true) && !query.trim().is_empty() {
        root_actions.push(view.action("Search With AI", "ai", query.as_str()));
    }
    root_actions.extend(window.actions(&mut view));
    root_actions.extend(support_actions(&mut view));
    root_actions.push(view.action("Refresh Catalog", "refresh", Value::Null));
    let children = if tiles.is_empty() {
        let hint = if from_ai {
            "AI found no matching brand either"
        } else if settings.on("enableAiSearch", true) {
            "Try another spelling, or press Enter to search with AI"
        } else {
            "Try another spelling"
        };
        vec![ui::empty("Grid.EmptyView", "No icons found", hint, &[])]
    } else {
        let noun = match (from_ai, exact) {
            (true, _) => "AI suggestions",
            (_, false) => "similar names",
            _ => "icons",
        };
        vec![ui::node("Grid.Section", json!({"title": window.title(noun)}), tiles)]
    };
    let size = ui::text(state, "size").to_owned();
    let columns = match size.as_str() {
        "large" => 3,
        "medium" => 5,
        _ => 8,
    };
    let props = json!({
        "columns": columns,
        "searchBarPlaceholder": "Search brands",
        "searchText": query,
        "filtering": false,
        "__hasServerSearch": true,
        "__hasMore": window.more(),
        "searchBarAccessory": view.dropdown("Icon size", &size, "size", SIZES.into_iter()),
        "actionIds": root_actions,
    });
    let title = format!("Brand Icons {}", pack.version);
    kit::finish(view, state, &title, ui::node("Grid", props, children))
}

fn icon_metadata(icon: &Icon) -> Value {
    let kind = "Detail";
    let mut rows = vec![kit::label(kind, "Title", &icon.title)];
    if !icon.aliases.is_empty() {
        rows.push(kit::tags(kind, "Also known as", icon.aliases.iter().take(40).map(|a| (a.as_str(), None))));
    }
    let colour = format!("#{}", icon.hex);
    rows.push(kit::label(kind, "Slug", &icon.slug));
    rows.push(kit::tags(kind, "Brand color", [(colour.as_str(), Some(colour.as_str()))].into_iter()));
    rows.push(kit::separator(kind));
    for (title, target) in [("Source", &icon.source), ("Guidelines", &icon.guidelines)] {
        if !target.is_empty() {
            rows.push(kit::link(kind, title, target, target));
        }
    }
    if !icon.license_url.is_empty() {
        let name = if icon.license == "custom" { &icon.license_url } else { &icon.license };
        rows.push(kit::link(kind, "License", name, &icon.license_url));
    }
    ui::node("Detail.Metadata", json!({}), rows)
}

async fn detail(ctx: &ExtensionContext, settings: &Settings<'_>, state: &mut Value, pack: &Pack, icon: &Icon) -> Value {
    let drawing = kit::icon_file(ctx, &pack.folder(), pack.file(icon)).await;
    let mut view = ui::View::default();
    let chosen = Some(settings.text("defaultDetailAction"))
        .filter(|id| ACTIONS.contains(id))
        .unwrap_or(ACTIONS[0]);
    let mut actions: Vec<String> = std::iter::once(chosen)
        .chain(ACTIONS.into_iter().filter(|id| *id != chosen))
        .map(|id| icon_action(&mut view, settings, pack, icon, id))
        .collect();
    if settings.on("displaySimpleIconsFontFeatures", true) {
        let verb = settings.verb();
        let character = char::from_u32(icon.code).map(String::from).unwrap_or_default();
        for (what, text) in [
            ("Font Character", character),
            ("HTML Code", format!("&#{};", icon.code)),
            ("UTF Code", format!("\\u{{{:X}}}", icon.code)),
        ] {
            actions.push(view.action(&format!("{verb} {what}"), "give", text));
        }
    }
    actions.extend(support_actions(&mut view));
    let picture = match &drawing {
        Ok(svg) => preview(svg, &icon.hex)
            .map_or_else(|| "The icon file could not be drawn.".into(), |uri| format!("![Icon]({uri})")),
        Err(reason) => {
            actions.push(view.action("Refresh", "detail", icon.slug.as_str()));
            format!("The icon could not be loaded. {reason}\n\nPress Refresh to try again.")
        }
    };
    let back = view.callback("back", Value::Null);
    let markdown = format!("# {}\n\n{picture}", ui::escape_markdown(&icon.title));
    let mut root = ui::node(
        "Detail",
        json!({"markdown": markdown, "actionIds": actions, "backActionId": back}),
        vec![],
    );
    root["metadata"] = icon_metadata(icon);
    kit::finish(view, state, &icon.title, root)
}

fn badge(settings: &Settings, state: &mut Value, icon: &Icon) -> Value {
    let url = badge_url(icon);
    let verb = settings.verb();
    let markdown = format!("![{}]({url})", markdown_label(&icon.title));
    let html = format!("<img alt=\"{}\" src=\"{}\">", html_attribute(&icon.title), html_attribute(&url));
    let mut view = ui::View::default();
    let actions = vec![
        view.action(&format!("{verb} Markdown"), "give", markdown.as_str()),
        view.action(&format!("{verb} HTML"), "give", html.as_str()),
        view.action(&format!("{verb} Badge URL"), "give", url.as_str()),
        view.action("Open Badge", "open", url.as_str()),
    ];
    let back = view.callback("detail", icon.slug.as_str());
    let body = format!("# Badge for {}\n\n{markdown}\n\n```text\n{markdown}\n```", ui::escape_markdown(&icon.title));
    let props = json!({"markdown": body, "actionIds": actions, "backActionId": back});
    kit::finish(view, state, "Badge", ui::node("Detail", props, vec![]))
}

async fn releases(settings: &Settings<'_>, state: &mut Value) -> Value {
    let mut request = web::Request::get(RELEASES_API)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    let token = settings.text("githubToken").trim();
    if !token.is_empty() {
        request = request.bearer(token);
    }
    let answer = match request.send().await {
        Err(reason) => Err((reason, false)),
        Ok(reply) if reply.status == 401 => {
            Err(("GitHub rejected the token in this extension's settings.".to_owned(), true))
        }
        Ok(reply) if matches!(reply.status, 403 | 429) => {
            Err(("GitHub's request limit is used up. Wait an hour, or add a GitHub token in the settings.".into(), true))
        }
        Ok(reply) => reply.success().and_then(|r| r.json()).map_err(|reason| (reason, false)),
    };
    let mut view = ui::View::default();
    let back = view.callback("back", Value::Null);
    let open = view.action("View on GitHub", "open", RELEASES);
    let mut root = match answer {
        Ok(found) if !kit::list(&found).is_empty() => {
            let mut markdown = String::new();
            for release in kit::list(&found).iter().take(10) {
                let name = Some(ui::text(release, "name").trim())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| ui::text(release, "tag_name"));
                markdown.push_str(&format!("## {}\n\n", ui::escape_markdown(name)));
                markdown.push_str(&format!("{}\n\n", ago(ui::text(release, "created_at"))));
                for line in ui::bounded(ui::text(release, "body"), 20_000).lines() {
                    let line = without_credits(line);
                    markdown.push_str(&format!("{}{line}\n", if line.starts_with("## ") { "#" } else { "" }));
                }
                markdown.push('\n');
            }
            ui::node("Detail", json!({"markdown": markdown, "actionIds": [open]}), vec![])
        }
        other => {
            let (reason, about_token) = other.err().unwrap_or_else(|| ("GitHub listed no releases.".into(), false));
            let mut actions = vec![view.action("Refresh", "releases", Value::Null)];
            if about_token {
                actions.push(view.action("Open Settings", "settings", Value::Null));
            }
            actions.push(open);
            kit::trouble("Could not load the release notes", &reason, actions)
        }
    };
    root["props"]["backActionId"] = json!(back);
    kit::finish(view, state, "Release Notes", root)
}

/// Saves the drawing and lists the installed programs that could open it.
async fn open_with(ctx: &ExtensionContext, settings: &Settings<'_>, state: &mut Value, pack: &Pack, icon: &Icon) -> CoreResult {
    let svg = kit::icon_file(ctx, &pack.folder(), pack.file(icon)).await?;
    let folder = ctx.paths.data_dir.join("exports");
    let file = folder.join(format!("{}.svg", icon.slug));
    let text = settings.finished(&svg, &icon.hex);
    let written = async {
        tokio::fs::create_dir_all(&folder).await?;
        tokio::fs::write(&file, text).await
    };
    written.await.map_err(|_| "The SVG file could not be saved")?;
    let path = file.to_str().ok_or("The SVG file has an unusable path")?;

    let apps = ctx.host("host.apps.list", json!({})).await?;
    let mut apps: Vec<(&str, &str)> = kit::list(&apps)
        .iter()
        .map(|app| (ui::text(app, "name"), ui::text(app, "path")))
        .filter(|(name, path)| !name.is_empty() && !path.is_empty())
        .collect();
    apps.sort_by_key(|(name, _)| name.to_lowercase());
    apps.dedup();

    let mut view = ui::View::default();
    let default = view.action("Open", "openfile", path);
    let reveal = view.action("Show in Folder", "reveal", path);
    let own = vec![
        ui::list_item("default", "Default program", "Opens the SVG as a double-click would", None, vec![default]),
        ui::list_item("reveal", "Show in folder", "Copy or move the SVG file yourself", None, vec![reveal]),
    ];
    let rows = apps
        .iter()
        .take(1000)
        .enumerate()
        .map(|(i, (name, app))| {
            let open = view.action("Open With This Program", "openapp", json!({"path": path, "appPath": app}));
            ui::list_item(&format!("app-{i}"), name, "", None, vec![open])
        })
        .collect();
    let back = view.callback("detail", icon.slug.as_str());
    let props = json!({
        "searchBarPlaceholder": "Search programs",
        "searchText": "",
        "backActionId": back,
    });
    let root = ui::node("List", props, vec![ui::section("SVG file", own), ui::section("Programs", rows)]);
    Ok(kit::finish(view, state, &format!("Open {}", icon.title), root))
}

async fn give(ctx: &ExtensionContext, settings: &Settings<'_>, text: &str) -> CoreResult {
    if !settings.paste() {
        return ui::copy_text(ctx, text, "Copied to clipboard").await;
    }
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text")?;
    Ok(ui::hud("Pasted"))
}

/// Asks the AI chosen in the app for brands, and keeps only those that exist in the pack.
async fn ask_ai(ctx: &ExtensionContext, state: &mut Value, pack: &Pack, query: &str) -> Result<(), String> {
    let prompt = format!(
        "Simple Icons is a collection of brand logos. List up to 40 brands in it that fit this search: {}\n\
         Answer only with their Simple Icons slugs, lower-case, separated by commas. \
         A slug is the brand name without spaces and punctuation, for example: dotnet, visualstudiocode.",
        serde_json::to_string(query).unwrap_or_default()
    );
    let answer = ctx.host("host.ai.ask", json!({"prompt": prompt, "options": {}})).await?;
    let answer = answer.as_str().or_else(|| answer["text"].as_str()).ok_or("The AI gave no answer")?;
    let by_name: HashMap<String, &str> = pack
        .icons
        .iter()
        .flat_map(|icon| icon.keys.iter().map(|key| (compact(key), icon.slug.as_str())))
        .collect();
    let mut slugs: Vec<&str> = Vec::new();
    for name in answer.split([',', '\n']) {
        if let Some(slug) = by_name.get(&compact(&name.to_lowercase())) {
            if !slugs.contains(slug) && slugs.len() < 100 {
                slugs.push(slug);
            }
        }
    }
    state["suggestions"] = json!({"query": query, "slugs": slugs});
    Window::reset(state);
    Ok(())
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let settings = Settings(payload);
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(reply) = kit::common(ctx, &verb, &data).await {
        return reply;
    }
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "give" => return give(ctx, &settings, text).await,
        "releases" => return Ok(releases(&settings, state).await),
        "openfile" => {
            ui::checked(sdk::open(ctx, text).await?, "No program is set for SVG files")?;
            return Ok(ui::hud("Opened"));
        }
        "reveal" => {
            let reply = ctx.host("host.shell.reveal", json!({"path": text})).await?;
            ui::checked(reply, "The folder could not be opened")?;
            return Ok(sdk::unchanged());
        }
        "openapp" => {
            ui::checked(ctx.host("host.shell.openWithApp", data).await?, "The program could not be started")?;
            return Ok(ui::hud("Opened"));
        }
        "size" => {
            let chosen = ui::text(&payload["formValues"], "value");
            if let Some((size, _)) = SIZES.iter().find(|(id, _)| *id == chosen) {
                state["size"] = json!(size);
                kit::remember(ctx, "size", size).await;
            }
        }
        "more" => Window::grow(state),
        "jump" => Window::jump(state, &data),
        _ => {}
    }
    let loaded = match pack(ctx, payload, verb == "refresh").await {
        Ok(loaded) => loaded,
        Err(reason) => return Ok(unavailable(state, &reason)),
    };
    let current = &loaded.data;
    if matches!(verb.as_str(), "detail" | "badge" | "openwith" | "svg" | "path") {
        let icon = current.find(text).ok_or("This icon is not in the loaded release")?;
        return match verb.as_str() {
            "detail" => Ok(detail(ctx, &settings, state, current, icon).await),
            "badge" => Ok(badge(&settings, state, icon)),
            "openwith" => open_with(ctx, &settings, state, current, icon).await,
            _ => {
                let svg = kit::icon_file(ctx, &current.folder(), current.file(icon)).await?;
                if verb == "svg" {
                    give(ctx, &settings, &settings.finished(&svg, &icon.hex)).await
                } else {
                    give(ctx, &settings, path_of(&svg).ok_or("This icon has no path")?).await
                }
            }
        };
    }
    if verb == "ai" {
        if let Err(reason) = ask_ai(ctx, state, current, text).await {
            return Ok(ui::toast("AI search failed", &reason, false));
        }
    }
    let reply = grid(ctx, &settings, state, &loaded).await;
    Ok(match loaded.notice.as_ref().filter(|_| verb == "refresh") {
        Some(reason) => kit::with_toast(reply, "Showing the saved catalog", reason, false),
        None => reply,
    })
}

fn unavailable(state: &mut Value, reason: &str) -> Value {
    let mut view = ui::View::default();
    let actions = vec![
        view.action("Refresh", "refresh", Value::Null),
        view.action("Open Settings", "settings", Value::Null),
    ];
    kit::finish(view, state, "Brand Icons", kit::trouble("Could not load the icons", reason, actions))
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        kit::RUN => {
            let names = SIZES.map(|(id, _)| id);
            state["size"] = json!(kit::recall(ctx, "size", &names).await.as_deref().unwrap_or("small"));
            state["seed"] = json!(Utc::now().timestamp_millis().unsigned_abs());
            state["query"] = json!(kit::typed(payload));
            Window::reset(state);
        }
        kit::SEARCH => {
            state["query"] = json!(kit::typed(payload));
            Window::reset(state);
            tokio::time::sleep(kit::TYPING_PAUSE).await;
        }
        kit::MORE => Window::grow(state),
        kit::ACT => return act(ctx, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    Ok(match pack(ctx, payload, false).await {
        Ok(loaded) => grid(ctx, &Settings(payload), state, &loaded).await,
        Err(reason) => unavailable(state, &reason),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Pack {
        parse_store(&json!({"package": "simple-icons", "version": "16.0.0", "icons": [
            {"title": ".NET", "slug": "dotnet", "hex": "512BD4", "license": {"type": "CC0-1.0"}},
            {"title": "Visual Studio Code", "slug": "visualstudiocode", "hex": "oops"},
            {"title": "AFDIAN", "slug": "afdian", "hex": "946ce6", "aliases": {"loc": {"zh-CN": "爱发电"}}},
            {"title": "CBC", "slug": "cbc", "hex": "E60505", "aliases": {"aka": ["Canadian Broadcasting Company"],
                "dup": [{"title": "Radio Canada", "loc": {"fr": "Société"}}]}},
            {"title": "Bad", "slug": "../bad", "hex": "000000"},
            {"title": "GitHub", "slug": "github", "hex": "181717"},
            null
        ]}))
        .unwrap()
    }

    #[test]
    fn the_release_setting_accepts_names_versions_and_tags() {
        let ok = |s: &str| wanted_release(s).map(|(a, b)| format!("{a}|{b}")).unwrap();
        assert_eq!(ok(""), "simple-icons|latest");
        assert_eq!(ok("simple-icons"), "simple-icons|latest");
        assert_eq!(ok(" simple-icons@14 "), "simple-icons|14");
        assert_eq!(ok("npm:simple-icons@9.1.0"), "simple-icons|9.1.0");
        assert_eq!(ok("latest"), "simple-icons|latest");
        assert_eq!(ok("^13"), "simple-icons|^13");
        assert_eq!(ok("@me/icons@2"), "@me/icons|2");
        assert_eq!(ok("@me/icons"), "@me/icons|latest");
        for bad in ["git:repo", "a/b", "@me", "simple-icons@1/../x", "иконки", "a@b@c", "@a/b/c"] {
            assert!(wanted_release(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_index_keeps_font_codes_and_drops_unsafe_rows() {
        let pack = sample();
        let slugs: Vec<_> = pack.icons.iter().map(|i| i.slug.as_str()).collect();
        assert_eq!(slugs, ["dotnet", "visualstudiocode", "afdian", "cbc", "github"]);
        assert_eq!(pack.icons[4].code, FONT_START + 5);
        assert_eq!(pack.icons[1].hex, "000000");
        assert_eq!(pack.icons[2].hex, "946CE6");
        assert_eq!(pack.icons[0].license_url, "https://spdx.org/licenses/CC0-1.0");
        assert_eq!(pack.icons[3].aliases, ["Canadian Broadcasting Company", "Radio Canada", "Société"]);
        assert!(parse_store(&json!({"version": "1.0.0", "icons": []})).is_err());
    }

    #[test]
    fn older_releases_get_their_file_names() {
        assert_eq!(slug_of("Node.js", 16), "nodedotjs");
        assert_eq!(slug_of("Node.js", 3), "node-dot-js");
        assert_eq!(slug_of(".NET", 3), "dot-net");
        assert_eq!(slug_of("AT&T", 9), "atandt");
        assert_eq!(slug_of("C++", 9), "cplusplus");
        assert_eq!(slug_of("Škoda Groß", 9), "skodagross");
        assert_eq!(slug_of("Rolls-Royce", 4), "rolls-royce");
        assert_eq!(slug_of("Rolls-Royce", 5), "rollsroyce");
        assert_eq!(slug_of("", 3), "");
    }

    #[test]
    fn search_ranks_and_forgives_spelling() {
        let pack = sample();
        let find = |q: &str| {
            let (found, exact) = matching(&pack.icons, q);
            (found.iter().map(|i| i.slug.clone()).collect::<Vec<_>>(), exact)
        };
        assert_eq!(find("canad"), (vec!["cbc".into()], true));
        assert_eq!(find("爱发"), (vec!["afdian".into()], true));
        assert_eq!(find("visual-studio"), (vec!["visualstudiocode".into()], true));
        assert_eq!(find("gihub"), (vec!["github".into()], false));
        assert_eq!(find("vizual stdio code"), (vec!["visualstudiocode".into()], false));
        assert_eq!(find("🙂").0.len(), 0);
        assert_eq!(find("zzzzzzzzzz").0.len(), 0);
        assert_eq!(find("").0.len(), 5);
        assert!(find(&"ж".repeat(3000)).0.is_empty());
    }

    #[test]
    fn a_shuffle_is_stable_within_a_session() {
        let pack = sample();
        let order = |seed: u64| {
            let mut icons: Vec<_> = pack.icons.iter().collect();
            shuffle(&mut icons, seed);
            icons.iter().map(|i| i.code).collect::<Vec<_>>()
        };
        assert_eq!(order(7), order(7));
        assert!((0..20).any(|seed| order(seed) != order(7)));
    }

    #[test]
    fn drawings_are_coloured_and_readable() {
        let svg = "<svg role=\"img\" viewBox=\"0 0 24 24\"><title>X</title><path d=\"M0 0h2\"/></svg>";
        assert!(coloured(svg, "512BD4").starts_with("<svg fill=\"#512BD4\" role"));
        assert_eq!(path_of(svg), Some("M0 0h2"));
        assert_eq!(path_of("<svg></svg>"), None);
        assert!(image(svg, "512BD4")["source"].is_string());
        assert_ne!(image(svg, "000000")["source"]["light"], image(svg, "000000")["source"]["dark"]);
        assert!(image(svg, "FFFFFF")["source"]["light"].is_string());
        assert!(preview(svg, "FFFFFF").is_some());
        assert!(preview("no image", "FFFFFF").is_none());
    }

    #[test]
    fn badges_escape_their_label() {
        let mut pack = sample();
        let icon = &mut pack.icons[0];
        icon.title = "A-B_C [x] \"й\"".into();
        let url = badge_url(icon);
        assert!(url.starts_with("https://img.shields.io/badge/A--B__C%20%5Bx%5D%20%22%D0%B9%22-512BD4?logo=dotnet"), "{url}");
        assert!(url.ends_with("logoColor=white"));
        assert_eq!(markdown_label("a[b]"), "a\\[b\\]");
        assert_eq!(html_attribute("a\"<&"), "a&quot;&lt;&amp;");
    }

    #[test]
    fn release_notes_lose_only_the_credits() {
        assert_eq!(without_credits("- Turbopack (#15169) (@arelive)"), "- Turbopack");
        assert_eq!(without_credits("- X (formerly Twitter) (#1)"), "- X (formerly Twitter)");
        assert_eq!(without_credits("(#1)"), "(#1)");
        assert_eq!(ago("nonsense"), "Date unknown");
        assert!(ago("2020-01-01T00:00:00Z").ends_with("years ago"));
    }
}
