//! Fontshare: search the free font catalog and its font pairings, preview text, download families.
//! Previews are drawn from the font files, which are fetched from Fontshare when they are shown.
use crate::shared::{self, Budget, Catalog, Draw, Step, Want, Window};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

mod draw;
#[cfg(any(target_os = "macos", test))]
mod install;

const TITLE: &str = "Fontshare";
const API: &str = "https://api.fontshare.com/v2";
const SITE: &str = "https://www.fontshare.com";
const LICENSES: [(&str, &str); 2] = [("itf_ffl", "ITF Free Font License"), ("sil_ofl", "SIL Open Font License")];
const DEFAULT_TEXT: &str = "Bright vixens jump; dozy fowl quack";
const LONGEST_TEXT: usize = 100;
/// Pages of cards are short because each card carries the outlines of its text.
const CARDS: usize = 12;
const CARD_SIDE: f64 = 330.0;
const MOST_ENTRIES: usize = 2000;
const ARCHIVE_LIMIT: usize = 128 * 1024 * 1024;

static FONTS: Catalog = Catalog::new("fonts");
static PAIRS: Catalog = Catalog::new("pairs");

// ---------------------------------------------------------------- Catalog

fn slug(text: &str) -> bool {
    !text.is_empty() && text.len() <= 100 && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

/// The address of a font file. The service gives it without scheme and ending.
fn font_url(file: &Value) -> Option<String> {
    let path = file.as_str()?.strip_prefix("//cdn.fontshare.com/")?;
    let plain = path.bytes().all(|b| b.is_ascii_alphanumeric() || b"/-_".contains(&b));
    plain.then(|| format!("https://cdn.fontshare.com/{path}.ttf"))
}

/// Trimmed names without repetitions, in their first order.
fn distinct<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for name in names.map(|name| ui::clean_line(name, 200)).filter(|name| !name.is_empty()) {
        if !found.contains(&name) {
            found.push(name);
        }
    }
    found
}

/// Plain text of an HTML fragment, with its paragraphs.
fn plain(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some((before, after)) = rest.split_once('<') {
        out += before;
        let (tag, next) = after.split_once('>').unwrap_or((after, ""));
        let tag = tag.trim_end_matches('/').trim().to_lowercase();
        if matches!(tag.as_str(), "br" | "/p" | "/div" | "/h1" | "/h2" | "/h3" | "/li") {
            out.push('\n');
        }
        rest = next;
    }
    out += rest;
    for (code, character) in [("&nbsp;", " "), ("&quot;", "\""), ("&#39;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")] {
        out = out.replace(code, character);
    }
    let lines: Vec<&str> = out.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    lines.join("\n\n")
}

/// The upright style nearest to Regular shows a family best.
fn preview_file(styles: &[Value]) -> Option<String> {
    let still = styles.iter().filter(|s| s["is_italic"] != true && s["is_variable"] != true);
    let regular = still
        .filter_map(|s| Some(((s["weight"]["weight"].as_i64().unwrap_or(0) - 400).abs(), font_url(&s["file"])?)))
        .min_by_key(|(distance, _)| *distance);
    regular.map(|(_, url)| url).or_else(|| styles.iter().find_map(|s| font_url(&s["file"])))
}

fn parse_font(font: &Value) -> Option<Value> {
    let name = ui::clean_line(ui::text(font, "name"), 200);
    let own = Some(ui::text(font, "slug")).filter(|s| slug(s) && !name.is_empty())?;
    let named = |key: &str| distinct(shared::list(&font[key]).iter().map(|item| ui::text(item, "name")));
    let styles = shared::list(&font["styles"]);
    let variable = styles.iter().any(|style| style["is_variable"] == true);
    let license = ui::text(font, "license_type");
    let mut axes: Vec<Value> = Vec::new();
    // Some families list an axis although all their styles are static.
    for axis in shared::list(&font["axes"]).iter().filter(|_| variable) {
        if !axes.iter().any(|known| known[0] == axis["property"]) {
            axes.push(json!([axis["property"], axis["range_left"], axis["range_right"], axis["range_default"]]));
        }
    }
    let rows = styles.iter().take(100).map(|style| {
        let weight = &style["weight"];
        json!([weight["name"], weight["weight"], style["is_italic"], style["is_variable"], style["default"]])
    });
    Some(json!({
        "id": font["id"],
        "name": name,
        "slug": own,
        "version": font["version"],
        "categories": distinct(ui::text(font, "category").split(',')),
        "designers": named("designers"),
        "publisher": ui::clean_line(ui::text(&font["publisher"], "name"), 200),
        "story": ui::bounded(&plain(ui::text(font, "story")), 3000),
        "license": LICENSES.iter().find(|(id, _)| *id == license).map_or(license, |(_, title)| title),
        "languages": ui::clean_line(ui::text(font, "languages"), 3000),
        "added": ui::text(font, "inserted_at").chars().take(10).collect::<String>(),
        "tags": named("font_tags"),
        "features": distinct(shared::list(&font["features"]).iter().map(|f| ui::text(f, "tag"))),
        "axes": axes,
        "styles": rows.collect::<Vec<_>>(),
        "file": preview_file(styles),
    }))
}

fn parse_pair(pair: &Value) -> Option<Value> {
    let part = |role: &str| {
        let (family, style) = (&pair[format!("{role}_font_family")], &pair[format!("{role}_font_style")]);
        Some(json!({
            "id": family["id"],
            "name": Some(ui::clean_line(ui::text(family, "name"), 200)).filter(|name| !name.is_empty())?,
            "slug": Some(ui::text(family, "slug")).filter(|s| slug(s))?,
            "style": ui::text(&style["weight"], "name"),
            "code": style["weight"]["number"].as_u64()?,
            "file": font_url(&style["file"])?,
            "size": pair[format!("{role}_font_size")],
            "text": ui::clean_line(ui::text(pair, &format!("{role}_text")), 320),
        }))
    };
    let (headline, body) = (part("headline")?, part("body")?);
    let name = |part: &Value| {
        // Two styles of one family need their names.
        let same = headline["id"] == body["id"];
        let style = if same { format!(" {}", ui::text(part, "style")) } else { String::new() };
        format!("{}{style}", ui::text(part, "name"))
    };
    let title = format!("{} + {}", name(&headline), name(&body));
    let id = ui::text(pair, "id");
    (!id.is_empty()).then(|| json!({"id": id, "title": title, "headline": headline, "body": body}))
}

async fn fetch(path: &str, key: &str, parse: fn(&Value) -> Option<Value>) -> Result<Value, String> {
    let mut found = Vec::new();
    let mut offset = 0;
    loop {
        let page = web::Request::get(format!("{API}{path}?limit=100&offset={offset}")).json().await?;
        let entries = shared::list(&page[key]);
        found.extend(entries.iter().filter_map(parse));
        offset += entries.len();
        if page["has_more"] != true || entries.is_empty() || offset >= MOST_ENTRIES {
            break;
        }
    }
    if found.is_empty() {
        return Err("Fontshare returned an empty or unknown list".into());
    }
    Ok(Value::Array(found))
}

struct Data<'a> {
    fonts: &'a [Value],
    pairs: &'a [Value],
}

impl<'a> Data<'a> {
    fn font(&self, slug: &str) -> Option<&'a Value> {
        self.fonts.iter().find(|font| ui::text(font, "slug") == slug)
    }

    fn pairs_of(&self, slug: &str) -> Vec<&'a Value> {
        let has = |pair: &&Value| ["headline", "body"].iter().any(|part| ui::text(&pair[*part], "slug") == slug);
        self.pairs.iter().filter(has).collect()
    }
}

// ---------------------------------------------------------------- Filters

/// Tags are free text: "Poster", "Posters" and "poster" are one.
fn tag_key(tag: &str) -> String {
    let key = tag.to_lowercase();
    let single = key.strip_suffix('s').filter(|short| short.chars().count() > 2).map(str::to_owned);
    single.unwrap_or(key)
}

fn licenses(font: &Value) -> Vec<&str> {
    Some(ui::text(font, "license")).filter(|license| !license.is_empty()).into_iter().collect()
}

fn fits(font: &Value, filter: &str) -> bool {
    match filter.split_once(':') {
        Some(("category", value)) => shared::strings(&font["categories"]).contains(&value),
        Some(("tag", value)) => shared::strings(&font["tags"]).iter().any(|tag| tag_key(tag) == value),
        Some(("license", value)) => licenses(font).contains(&value),
        _ => filter != "variable" || !shared::list(&font["axes"]).is_empty(),
    }
}

/// Values with the number of fonts, most common first. Equal keys are counted together under the
/// spelling that occurs most.
fn counted<'a>(fonts: &'a [Value], values: fn(&'a Value) -> Vec<&'a str>, key: fn(&str) -> String) -> Vec<(String, String)> {
    let mut spellings: HashMap<String, HashMap<&str, usize>> = HashMap::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for font in fonts {
        let mut seen = Vec::new();
        for value in values(font) {
            let key = key(value);
            *spellings.entry(key.clone()).or_default().entry(value).or_default() += 1;
            if !seen.contains(&key) {
                *counts.entry(key.clone()).or_default() += 1;
                seen.push(key);
            }
        }
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let title = |(key, count): (String, usize)| {
        let common = spellings[&key].iter().max_by_key(|(name, uses)| (**uses, std::cmp::Reverse(**name)));
        let title = format!("{} ({count})", common.map_or(key.as_str(), |(name, _)| name));
        (key, title)
    };
    counts.into_iter().map(title).collect()
}

fn filter_menu(view: &mut ui::View, fonts: &[Value], chosen: &str) -> Value {
    let same = |value: &str| value.to_owned();
    let variable = fonts.iter().filter(|font| fits(font, "variable")).count();
    let item = |value: String, title: &str| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![]);
    let mut children = vec![item(String::new(), "All Fonts"), item("variable".into(), &format!("Variable ({variable})"))];
    for (title, kind, options) in [
        ("Categories", "category", counted(fonts, |font| shared::strings(&font["categories"]), same)),
        ("Licenses", "license", counted(fonts, licenses, same)),
        ("Uses", "tag", counted(fonts, |font| shared::strings(&font["tags"]), tag_key)),
    ] {
        let items = options.into_iter().map(|(value, title)| item(format!("{kind}:{value}"), &title)).collect();
        children.push(ui::node("List.Dropdown.Section", json!({"title": title}), items));
    }
    let id = view.callback("filter", Value::Null);
    ui::node("List.Dropdown", json!({"tooltip": "Filter fonts", "value": chosen, "actionId": id}), children)
}

fn matching<'a>(fonts: &'a [Value], query: &str, filter: &str) -> Vec<&'a Value> {
    let words = |font: &Value| {
        let mut words = vec![ui::text(font, "name"), ui::text(font, "publisher")];
        for key in ["designers", "categories", "tags"] {
            words.extend(shared::strings(&font[key]));
        }
        words.join(" ").to_lowercase()
    };
    let mut found: Vec<&Value> =
        fonts.iter().filter(|font| fits(font, filter) && shared::has_words(&words(font), query)).collect();
    if !query.trim().is_empty() {
        found.sort_by_key(|font| shared::closeness(ui::text(font, "name"), query));
    }
    found
}

// ---------------------------------------------------------------- Actions

/// Text for web pages. A spec is a family, or `family@400,700` for some of its styles.
fn web_actions(view: &mut ui::View, specs: &[String], families: &[String]) -> Vec<String> {
    let query: Vec<String> = specs.iter().map(|spec| format!("f[]={spec}")).collect();
    let url = format!("{API}/css?{}&display=swap", query.join("&"));
    vec![
        view.action("Copy CSS Import", "copy", format!("@import url('{url}');")),
        view.action("Copy HTML Link", "copy", format!("<link href=\"{url}\" rel=\"stylesheet\">")),
        view.action("Copy Font Family CSS", "copy", families.join("\n")),
    ]
}

fn family_css(name: &str, categories: &[&str]) -> String {
    let generic = categories.iter().find_map(|category| match category.to_lowercase().as_str() {
        "handwritten" | "script" => Some("cursive"),
        "sans" | "slab" | "display" => Some("sans-serif"),
        _ => None,
    });
    format!("font-family: '{}', {};", name.replace(['\'', '\\'], ""), generic.unwrap_or("serif"))
}

/// Download, and on a Mac also install.
fn archive_actions(view: &mut ui::View, noun: &str, path: &str, name: &str) -> Vec<String> {
    let data = json!({"path": path, "name": name});
    let mut ids = vec![view.action(&format!("Download {noun}"), "download", data.clone())];
    if cfg!(target_os = "macos") {
        ids.push(view.action(&format!("Install {noun}"), "install", data));
    }
    ids
}

fn font_actions(view: &mut ui::View, data: &Data, font: &Value, open: bool) -> Vec<String> {
    let (name, slug) = (ui::text(font, "name"), ui::text(font, "slug"));
    let page = format!("{SITE}/fonts/{slug}");
    let mut ids = Vec::new();
    if open {
        ids.push(view.action("Show Details", "push", json!({"view": "font", "font": slug})));
    }
    ids.extend(archive_actions(view, "Family", slug, name));
    ids.push(view.action("Open on Fontshare", "open", page.as_str()));
    if !data.pairs_of(slug).is_empty() {
        ids.push(view.action("Show Pairings", "push", json!({"view": "pairs", "font": slug})));
    }
    ids.push(view.action("Copy Font Name", "copy", name));
    ids.push(view.action("Copy Font URL", "copy", page));
    let family = family_css(name, &shared::strings(&font["categories"]));
    ids.extend(web_actions(view, &[slug.to_owned()], &[family]));
    ids
}

/// Families of a pair with the styles it uses, each family once.
fn specs(pair: &Value) -> Vec<String> {
    let part = |role: &str| (ui::text(&pair[role], "slug"), pair[role]["code"].as_u64().unwrap_or(400));
    let ((first, a), (second, b)) = (part("headline"), part("body"));
    match first == second {
        true if a == b => vec![format!("{first}@{a}")],
        true => vec![format!("{first}@{a},{b}")],
        false => vec![format!("{first}@{a}"), format!("{second}@{b}")],
    }
}

fn pair_actions(view: &mut ui::View, data: &Data, pair: &Value, open: bool) -> Vec<String> {
    let title = ui::text(pair, "title");
    let mut ids = Vec::new();
    if open {
        ids.push(view.action("Show Details", "push", json!({"view": "pair", "pair": pair["id"]})));
    }
    let specs = specs(pair);
    let query: Vec<String> = specs.iter().map(|spec| format!("f[]={spec}")).collect();
    ids.extend(archive_actions(view, "Pairing", &format!("kit?{}", query.join("&")), title));
    let mut parts = vec![&pair["headline"], &pair["body"]];
    parts.dedup_by_key(|part| ui::text(part, "slug").to_owned());
    let mut families = Vec::new();
    for part in parts {
        let (name, slug) = (ui::text(part, "name"), ui::text(part, "slug"));
        let font = data.font(slug);
        ids.push(match font {
            Some(_) => view.action(&format!("Show {name}"), "push", json!({"view": "font", "font": slug})),
            None => view.action(&format!("Open {name} on Fontshare"), "open", format!("{SITE}/fonts/{slug}")),
        });
        families.push(family_css(name, &font.map(|f| shared::strings(&f["categories"])).unwrap_or_default()));
    }
    ids.push(view.action("Copy Pairing Name", "copy", title));
    ids.extend(web_actions(view, &specs, &families));
    ids
}

/// Fetches a family or kit. Its name comes from the service when it gives one.
async fn archive(data: &Value) -> Result<(String, Vec<u8>), String> {
    let url = format!("{API}/fonts/download/{}", ui::text(data, "path"));
    let request = web::Request::get(url).follow().limit(ARCHIVE_LIMIT).timeout(180);
    let reply = request.send().await?.success()?;
    if !reply.body.starts_with(b"PK") {
        return Err("Fontshare did not return a font archive".into());
    }
    let given = reply.header("content-disposition").and_then(|header| {
        let name = header.split("filename=").nth(1)?.split(';').next()?.trim().trim_matches('"');
        Some(name.rsplit(['/', '\\']).next()?.to_owned()).filter(|name| name.to_lowercase().ends_with(".zip"))
    });
    Ok((given.unwrap_or_else(|| format!("{}.zip", ui::text(data, "name"))), reply.body))
}

#[cfg(target_os = "macos")]
async fn install(data: &Value) -> Result<Draw, String> {
    let bytes = archive(data).await?.1;
    let folder = shared::home().ok_or("The home folder was not found")?.join("Library/Fonts");
    let work = move || install::install(bytes, &folder);
    let count = tokio::task::spawn_blocking(work).await.map_err(|_| "Installing was interrupted")??;
    Ok(Draw::said(format!("Installed {}: {count} files in ~/Library/Fonts", ui::text(data, "name"))))
}

#[cfg(not(target_os = "macos"))]
async fn install(_data: &Value) -> Result<Draw, String> {
    Err("Fonts can only be installed from here on a Mac. Download the family instead.".into())
}

// ---------------------------------------------------------------- Previews

/// The bytes of a font, or `None` where it could not be fetched.
type FontFile = Option<std::sync::Arc<Vec<u8>>>;

fn want(url: &str) -> Want {
    Want::new(url.trim_start_matches("https://cdn.fontshare.com/wf/"), url)
}

/// One drawing per font; `None` where the font could not be fetched or read.
async fn drawings(ctx: &ExtensionContext, fonts: &[&Value], text: Option<String>) -> Vec<Option<String>> {
    let wants: Vec<Want> = fonts.iter().map(|font| want(ui::text(font, "file"))).collect();
    let files = shared::files(ctx, &wants, draw::is_font).await;
    let work = move || {
        let one = |bytes: FontFile| match &text {
            Some(text) => draw::text(&bytes?, text),
            None => draw::sample(&bytes?),
        };
        files.into_iter().map(one).collect::<Vec<_>>()
    };
    tokio::task::spawn_blocking(work).await.unwrap_or_default()
}

async fn cards(ctx: &ExtensionContext, pairs: &[&Value]) -> Vec<Option<String>> {
    let parts = pairs.iter().flat_map(|pair| [&pair["headline"], &pair["body"]]);
    let wants: Vec<Want> = parts.map(|part| want(ui::text(part, "file"))).collect();
    let files = shared::files(ctx, &wants, draw::is_font).await;
    let texts: Vec<(String, String)> = pairs
        .iter()
        .map(|pair| (ui::text(&pair["headline"], "text").to_owned(), ui::text(&pair["body"], "text").to_owned()))
        .collect();
    let work = move || {
        let one = |(files, (head, body)): (&[FontFile], &(String, String))| match files {
            [Some(first), Some(second)] => draw::pair((first, head), (second, body)),
            _ => None,
        };
        files.chunks(2).zip(&texts).map(one).collect::<Vec<_>>()
    };
    tokio::task::spawn_blocking(work).await.unwrap_or_default()
}

/// Pictures in text do not follow the theme, so they bring their own background.
fn in_markdown(svg: &str) -> String {
    let card = shared::backed(svg, "#f5f5f7", 660.0).replace("currentColor", "#1c1c1e");
    format!("![Preview]({})", shared::data_uri(&card))
}

// ---------------------------------------------------------------- Screens

async fn fonts(ctx: &ExtensionContext, state: &mut Value, data: &Data<'_>) -> Value {
    let (query, filter) = (ui::text(shared::top(state), "q"), ui::text(shared::top(state), "filter"));
    let filter = filter.to_owned();
    let found = matching(data.fonts, query, &filter);
    // Present when the command shows the user's own text.
    let text = shared::top(state)["text"].as_str().map(str::to_owned);
    let as_list = text.is_none() && shared::top(state)["layout"] == "list";
    let window = if text.is_some() { Window::pages(state, found.len(), CARDS) } else { Window::of(state, found.len()) };
    let page = &found[window.start..window.end];
    let drawings = drawings(ctx, page, text.clone()).await;
    let side = if text.is_some() { CARD_SIDE } else { shared::ICON };

    let (mut view, mut budget) = (ui::View::default(), Budget::new());
    let edit = text.as_ref().map(|_| view.action("Edit Preview Text", "push", json!({"view": "edit"})));
    let mut entries = Vec::new();
    for (font, svg) in page.iter().zip(drawings) {
        let (name, slug) = (ui::text(font, "name"), ui::text(font, "slug"));
        let ids = font_actions(&mut view, data, font, true);
        let picture = budget.take(svg.and_then(|svg| shared::wide_picture(&svg, side)));
        let picture = picture.unwrap_or_else(shared::placeholder);
        let kinds = shared::strings(&font["categories"]).join(", ");
        entries.push(if as_list {
            let styles = shared::list(&font["styles"]).len();
            let count = if styles == 1 { "1 style".to_owned() } else { format!("{styles} styles") };
            let by = shared::strings(&font["designers"]).join(", ");
            let mut row = ui::list_item(slug, name, &by, Some(&format!("{kinds}, {count}")), ids);
            row["props"]["icon"] = picture;
            row
        } else {
            shared::tile(slug, name, &kinds, picture, ids)
        });
    }
    let kind = if as_list { "List" } else { "Grid" };
    let mut props = shared::searchable(state, "Search by name, designer, category or use");
    props["columns"] = json!(if text.is_some() { 3 } else { 5 });
    props["searchBarAccessory"] = filter_menu(&mut view, data.fonts, &filter);
    let layout = if as_list { ("Show as Grid", "grid") } else { ("Show as List", "list") };
    props["actionIds"] = json!([edit.unwrap_or_else(|| view.action(layout.0, "layout", layout.1))]);
    window.apply(&mut view, &mut props);
    let children = if entries.is_empty() {
        vec![ui::empty(&format!("{kind}.EmptyView"), "No fonts found", "Try another name, designer or filter", &[])]
    } else {
        let title = window.title("fonts");
        let title = text.map_or(title.clone(), |text| format!("{title}: \u{201c}{text}\u{201d}"));
        vec![ui::node(&format!("{kind}.Section"), json!({"title": title}), entries)]
    };
    shared::finish(view, state, "Fonts", ui::node(kind, props, children))
}

async fn pairs(ctx: &ExtensionContext, state: &mut Value, data: &Data<'_>) -> Value {
    let query = ui::text(shared::top(state), "q");
    let own = ui::text(shared::top(state), "font");
    let mut found = if own.is_empty() { data.pairs.iter().collect() } else { data.pairs_of(own) };
    found.retain(|pair| shared::has_words(&ui::text(pair, "title").to_lowercase(), query));
    let window = Window::pages(state, found.len(), CARDS);
    let page = &found[window.start..window.end];
    let cards = cards(ctx, page).await;
    let (mut view, mut budget) = (ui::View::default(), Budget::new());
    let mut tiles = Vec::new();
    for (pair, svg) in page.iter().zip(cards) {
        let title = ui::text(pair, "title");
        let ids = pair_actions(&mut view, data, pair, true);
        let picture = budget.take(svg.and_then(|svg| shared::wide_picture(&svg, CARD_SIDE)));
        tiles.push(shared::tile(ui::text(pair, "id"), title, "", picture.unwrap_or_else(shared::placeholder), ids));
    }
    let mut props = shared::searchable(state, "Search by font name");
    props["columns"] = json!(3);
    window.apply(&mut view, &mut props);
    let children = if tiles.is_empty() {
        vec![ui::empty("Grid.EmptyView", "No pairings found", "Try another font name", &[])]
    } else {
        vec![shared::shelf(&window.title("pairings"), tiles)]
    };
    shared::finish(view, state, "Font Pairings", ui::node("Grid", props, children))
}

fn metadata(font: &Value, data: &Data) -> Value {
    let mut rows = Vec::new();
    let list = |key: &str| shared::strings(&font[key]);
    let designers = list("designers");
    let title = if designers.len() == 1 { "Designer" } else { "Designers" };
    let facts = [
        (title, designers.join(", ")),
        ("Publisher", ui::text(font, "publisher").to_owned()),
        ("Category", list("categories").join(", ")),
        ("Styles", shared::list(&font["styles"]).len().to_string()),
        ("License", ui::text(font, "license").to_owned()),
        ("Version", ui::text(font, "version").to_owned()),
        ("Added", ui::text(font, "added").to_owned()),
    ];
    for (title, text) in facts {
        if !text.is_empty() {
            rows.push(shared::label("Detail", title, &text));
        }
    }
    for axis in shared::list(&font["axes"]) {
        let text = format!("{} to {}, default {}", axis[1], axis[2], axis[3]).replace(".0", "");
        rows.push(shared::label("Detail", &format!("Axis {}", axis[0].as_str().unwrap_or_default()), &text));
    }
    let slug = ui::text(font, "slug");
    let partners = data.pairs_of(slug);
    let partners = partners.iter().flat_map(|pair| [&pair["headline"], &pair["body"]]);
    let partners = distinct(partners.filter(|part| ui::text(part, "slug") != slug).map(|part| ui::text(part, "name")));
    let partners: Vec<&str> = partners.iter().map(String::as_str).collect();
    for (title, tags) in [("Uses", list("tags")), ("OpenType Features", list("features")), ("Pairs With", partners)] {
        if !tags.is_empty() {
            rows.push(shared::tags("Detail", title, tags));
        }
    }
    rows.push(shared::link("Detail", "Page", slug, &format!("{SITE}/fonts/{slug}")));
    ui::node("Detail.Metadata", json!({}), rows)
}

async fn font(ctx: &ExtensionContext, state: &mut Value, data: &Data<'_>) -> Value {
    let Some(font) = data.font(ui::text(shared::top(state), "font")) else {
        return shared::trouble(state, TITLE, "This font is no longer in the catalog.");
    };
    let name = ui::text(font, "name");
    let mut markdown = format!("# {}\n\n", ui::escape_markdown(name));
    let sample = drawings(ctx, &[font], Some("Aa Bb Cc Dd Ee 0123456789".into())).await;
    markdown += &match sample.into_iter().next().flatten() {
        Some(svg) => in_markdown(&svg),
        None => "The preview could not be loaded. Press Refresh to try again.".into(),
    };
    let story = ui::escape_markdown(ui::text(font, "story"));
    if !story.is_empty() {
        markdown += &format!("\n\n{story}");
    }
    markdown += "\n\n## Styles\n\n| Style | Weight | Notes |\n| --- | --- | --- |\n";
    for style in shared::list(&font["styles"]) {
        let notes = [(2, "italic"), (3, "variable"), (4, "default")];
        let notes: Vec<&str> = notes.iter().filter(|(at, _)| style[*at] == true).map(|(_, note)| *note).collect();
        let weight = style[1].as_i64().filter(|weight| *weight > 0).map(|w| w.to_string()).unwrap_or_default();
        let title = ui::escape_markdown(&ui::clean_line(style[0].as_str().unwrap_or("Unnamed"), 80));
        markdown += &format!("| {title} | {weight} | {} |\n", notes.join(", "));
    }
    let languages = ui::escape_markdown(ui::text(font, "languages"));
    if !languages.is_empty() {
        markdown += &format!("\n## Languages\n\n{languages}");
    }
    let mut view = ui::View::default();
    let ids = font_actions(&mut view, data, font, false);
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]);
    root["metadata"] = metadata(font, data);
    shared::finish(view, state, name, root)
}

async fn pair(ctx: &ExtensionContext, state: &mut Value, data: &Data<'_>) -> Value {
    let id = ui::text(shared::top(state), "pair");
    let Some(pair) = data.pairs.iter().find(|pair| ui::text(pair, "id") == id) else {
        return shared::trouble(state, TITLE, "This pairing is no longer in the catalog.");
    };
    let title = ui::text(pair, "title");
    let card = cards(ctx, &[pair]).await.into_iter().next().flatten();
    let body = match card {
        Some(svg) => in_markdown(&svg),
        None => "The preview could not be loaded. Press Refresh to try again.".into(),
    };
    let mut rows = Vec::new();
    for (role, part) in [("Headline", &pair["headline"]), ("Body", &pair["body"])] {
        let size = part["size"].as_f64().map(|size| format!(", {size} px")).unwrap_or_default();
        let text = format!("{} {}{size}", ui::text(part, "name"), ui::text(part, "style"));
        rows.push(shared::link("Detail", role, &text, &format!("{SITE}/fonts/{}", ui::text(part, "slug"))));
    }
    let mut view = ui::View::default();
    let ids = pair_actions(&mut view, data, pair, false);
    let markdown = format!("# {}\n\n{body}", ui::escape_markdown(title));
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    shared::finish(view, state, title, root)
}

/// What to preview: the user's text on one line, or a sentence with many different letters.
fn preview_text(typed: &str) -> String {
    let text: String = ui::clean_line(typed, 4000).chars().take(LONGEST_TEXT).collect();
    if text.trim().is_empty() { DEFAULT_TEXT.into() } else { text.trim().into() }
}

fn edit(state: &mut Value) -> Value {
    let nav = shared::list(&state["nav"]);
    let text = nav.iter().rev().find_map(|screen| screen["text"].as_str()).unwrap_or(DEFAULT_TEXT).to_owned();
    let mut view = ui::View::default();
    view.submit("Update Preview", "text", Value::Null);
    let info = format!("Up to {LONGEST_TEXT} characters");
    let field = json!({"id": "text", "title": "Preview Text", "value": text, "info": info});
    let root = ui::node("Form", json!({}), vec![ui::node("Form.TextField", field, vec![])]);
    shared::finish(view, state, "Preview Text", root)
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let first = match command {
        "search-pairings" => json!({"view": "pairs"}),
        "preview-text" => {
            json!({"view": "fonts", "text": preview_text(ui::text(&payload["argumentValues"], "text"))})
        }
        _ if op == "extension:run-command" => json!({"view": "fonts", "layout": shared::recall(ctx, "layout").await}),
        _ => Value::Null,
    };
    let draw = match shared::step(ctx, op, payload, state, first).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Draw(draw) => draw,
        Step::Act(verb, data) => match verb.as_str() {
            "download" => {
                let (name, bytes) = archive(&data).await?;
                let path = shared::save(shared::downloads()?, name, bytes).await?;
                shared::saved(state, &path)
            }
            "install" => install(&data).await?,
            "layout" => {
                shared::remember(ctx, "layout", data.as_str().unwrap_or_default()).await;
                shared::set(state, "layout", data);
                Draw::default()
            }
            "filter" => {
                shared::set(state, "filter", ui::text(&payload["formValues"], "value"));
                shared::set(state, "start", 0);
                Draw::default()
            }
            "text" => {
                if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() > 1) {
                    nav.pop();
                }
                shared::set(state, "text", preview_text(ui::text(&payload["formValues"], "text")));
                Draw::default()
            }
            _ => Draw::default(),
        },
    };
    let view = ui::text(shared::top(state), "view").to_owned();
    if view == "edit" {
        return Ok(edit(state));
    }
    let (fonts_now, pairs_now) = tokio::join!(
        FONTS.load(ctx, 24, draw.force, fetch("/fonts", "fonts", parse_font)),
        PAIRS.load(ctx, 24, draw.force, fetch("/fonts/pairs", "font_pairs", parse_pair))
    );
    // Each command only needs its own list; the other one adds links between them.
    let about_pairs = matches!(view.as_str(), "pairs" | "pair");
    let needed = if about_pairs { &pairs_now } else { &fonts_now };
    let stale = match needed {
        Ok(loaded) => loaded.stale.clone(),
        Err(reason) => return Ok(shared::trouble(state, TITLE, &reason.clone())),
    };
    let fonts_data = fonts_now.map(|loaded| loaded.data).unwrap_or_default();
    let pairs_data = pairs_now.map(|loaded| loaded.data).unwrap_or_default();
    let data = Data { fonts: shared::list(&fonts_data), pairs: shared::list(&pairs_data) };
    let reply = match view.as_str() {
        "font" => font(ctx, state, &data).await,
        "pair" => pair(ctx, state, &data).await,
        "pairs" => pairs(ctx, state, &data).await,
        _ => fonts(ctx, state, &data).await,
    };
    Ok(draw.reply(reply, stale.as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style(name: &str, weight: i64, italic: bool, variable: bool, file: &str) -> Value {
        json!({"weight": {"name": name, "weight": weight, "number": weight + i64::from(italic)}, "is_italic": italic,
               "is_variable": variable, "default": weight == 400, "file": format!("//cdn.fontshare.com/wf/{file}")})
    }

    fn sample() -> Vec<Value> {
        let fonts = [
            json!({"id": "1", "name": "Satoshi", "slug": "satoshi", "category": "Sans, Display", "license_type": "itf_ffl",
                   "designers": [{"name": "Deni"}, {"name": "Deni"}], "font_tags": [{"name": "Posters"}, {"name": "Logo"}],
                   "axes": [{"property": "wght", "range_left": 300.0}, {"property": "wght"}], "story": "<div>A &amp; B<br/>c</div>",
                   "styles": [style("Bold", 700, false, false, "B"), style("Italic", 400, true, false, "I"),
                              style("Medium", 500, false, false, "M"), style("Variable", 0, false, true, "V")]}),
            json!({"id": "2", "name": "Zodiak", "slug": "zodiak", "category": "Serif", "license_type": "new",
                   "font_tags": [{"name": "Poster"}, {"name": "poster"}, {"name": "Poster"}], "axes": [{"property": "wght"}], "styles": []}),
            json!({"name": "Bad", "slug": "../bad"}),
            json!(null),
        ];
        fonts.iter().filter_map(parse_font).collect()
    }

    #[test]
    fn fonts_are_reduced_to_what_is_shown() {
        let fonts = sample();
        assert_eq!(fonts.len(), 2);
        assert_eq!(fonts[0]["file"], "https://cdn.fontshare.com/wf/M.ttf");
        assert_eq!(fonts[0]["designers"], json!(["Deni"]));
        assert_eq!(fonts[0]["story"], "A & B\n\nc");
        assert_eq!((shared::list(&fonts[0]["axes"]).len(), shared::list(&fonts[1]["axes"]).len()), (1, 0));
        assert_eq!((&fonts[0]["license"], &fonts[1]["license"]), (&json!("ITF Free Font License"), &json!("new")));
        for bad in ["//evil.org/a", "//cdn.fontshare.com/a?b", "//cdn.fontshare.com/../a", ""] {
            assert_eq!(font_url(&json!(bad)), None, "{bad}");
        }
    }

    #[test]
    fn filters_merge_spellings_and_count_fonts() {
        let fonts = sample();
        let tags = counted(&fonts, |font| shared::strings(&font["tags"]), tag_key);
        assert_eq!(tags[0], ("poster".into(), "Poster (2)".into()));
        let names = |query: &str, filter: &str| {
            matching(&fonts, query, filter).iter().map(|f| ui::text(f, "slug").to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(names("", "tag:poster"), ["satoshi", "zodiak"]);
        assert_eq!(names("", "variable"), ["satoshi"]);
        assert_eq!(names("", "category:Serif"), ["zodiak"]);
        assert_eq!(names("deni sans", ""), ["satoshi"]);
        assert!(names("шрифт", "").is_empty());
    }

    #[test]
    fn a_pair_names_styles_only_within_one_family() {
        let pair = |body: &str, code: i64| {
            parse_pair(&json!({"id": "p", "headline_text": "Head", "body_text": "Body", "headline_font_size": 40,
                "headline_font_family": {"id": "a", "name": "A", "slug": "a"}, "headline_font_style": style("Bold", 700, false, false, "x"),
                "body_font_family": {"id": body, "name": body.to_uppercase(), "slug": body}, "body_font_style": style("Regular", code, false, false, "y")}))
            .unwrap()
        };
        assert_eq!((ui::text(&pair("b", 400), "title"), specs(&pair("b", 400))), ("A + B", vec!["a@700".into(), "b@400".into()]));
        assert_eq!((ui::text(&pair("a", 400), "title"), specs(&pair("a", 400))), ("A Bold + A Regular", vec!["a@700,400".into()]));
        assert_eq!(specs(&pair("a", 700)), ["a@700"]);
        assert!(parse_pair(&json!({"id": "p"})).is_none());
    }

    #[test]
    fn css_has_a_fallback_family() {
        assert_eq!(family_css("Zodiak", &["Serif"]), "font-family: 'Zodiak', serif;");
        assert_eq!(family_css("Satoshi", &["Sans"]), "font-family: 'Satoshi', sans-serif;");
        assert_eq!(family_css("It's", &["Script"]), "font-family: 'Its', cursive;");
    }

    #[test]
    fn preview_text_is_never_empty_or_endless() {
        assert_eq!(preview_text(" \n "), DEFAULT_TEXT);
        assert_eq!(preview_text(" Привет,\nмир 🎨 "), "Привет, мир 🎨");
        assert_eq!(preview_text(&"ж".repeat(500)).chars().count(), LONGEST_TEXT);
    }
}
