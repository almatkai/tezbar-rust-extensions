//! Brandfetch: find a brand, then copy or download its logos, colours and fonts.
//! Searching needs no key; the brand's files do.
use crate::shared::{self, Draw, Step};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, PoisonError};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const TITLE: &str = "Brandfetch";
const API: &str = "https://api.brandfetch.io/v2";
const MOST_FILES: usize = 150;

/// Each answer counts against the user's monthly quota, so the last ones are kept while open.
static BRANDS: Mutex<Vec<(String, Arc<Value>)>> = Mutex::new(Vec::new());

/// `nike.com` for `https://nike.com/shoes`; `None` for anything that is not a web address.
fn domain(input: &str) -> Option<String> {
    let input = input.trim();
    let bare = input.strip_prefix("https://").or_else(|| input.strip_prefix("http://")).unwrap_or(input);
    let host = bare.split(['/', '?', '#', ':']).next()?.to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let labels: Vec<&str> = host.split('.').collect();
    let good = |label: &&str| !label.is_empty() && label.chars().all(|c| c.is_alphanumeric() || c == '-');
    let ending = labels.last()?;
    let fits = labels.len() >= 2 && host.len() <= 253 && labels.iter().all(good);
    (fits && ending.chars().count() >= 2 && ending.chars().any(char::is_alphabetic)).then(|| host.to_owned())
}

async fn brand(domain: &str, key: &str, force: bool) -> Result<Arc<Value>, String> {
    let known = {
        let kept = BRANDS.lock().unwrap_or_else(PoisonError::into_inner);
        kept.iter().find(|(name, _)| name == domain).map(|(_, brand)| brand.clone())
    };
    if let Some(brand) = known.filter(|_| !force) {
        return Ok(brand);
    }
    let url = format!("{API}/brands/{}", sdk::encode_component(domain));
    let reply = web::Request::get(url).bearer(key).send().await?;
    if reply.status == 404 {
        return Err(format!("Brandfetch does not know {domain}."));
    }
    let brand = reply.success()?.json()?;
    if !brand.is_object() {
        return Err("The service returned an answer in an unknown format".into());
    }
    let brand = Arc::new(brand);
    let mut kept = BRANDS.lock().unwrap_or_else(PoisonError::into_inner);
    kept.retain(|(name, _)| name != domain);
    kept.insert(0, (domain.into(), brand.clone()));
    kept.truncate(20);
    Ok(brand)
}

// ---------------------------------------------------------------- Search

fn result_row(view: &mut ui::View, at: usize, found: &Value) -> Option<Value> {
    let site = domain(ui::text(found, "domain"))?;
    let name = ui::clean_line(ui::text(found, "name"), 200);
    let page = format!("https://brandfetch.com/{site}");
    let actions = vec![
        view.action("Show Brand Assets", "push", json!({"brand": site})),
        view.action("Open on Brandfetch", "open", page),
        view.action("Copy Domain", "copy", site.as_str()),
    ];
    let note = if found["verified"] == true { Some("Verified") } else { None };
    let title = if name.is_empty() { &site } else { &name };
    let mut row = ui::list_item(&format!("{at}-{site}"), title, &site, note, actions);
    if let Some(icon) = web::safe_link(ui::text(found, "icon")) {
        row["props"]["icon"] = json!({"source": icon});
    }
    Some(row)
}

const HINT: &str = "Brand name or web address";

async fn search(state: &mut Value, draw: Draw) -> Value {
    let query = ui::text(shared::top(state), "q").to_owned();
    let mut found = Value::Null;
    if !query.trim().is_empty() {
        let url = format!("{API}/search/{}", sdk::encode_component(query.trim()));
        found = match web::Request::get(url).json().await {
            Ok(found) => found,
            Err(reason) => {
                // The field stays, so that a failed search can be corrected.
                let empty = ui::empty("List.EmptyView", "Could not load the brands", &reason, &[]);
                let root = ui::node("List", shared::searchable(state, HINT), vec![empty]);
                return shared::finish(ui::View::default(), state, TITLE, root);
            }
        };
    }
    let mut view = ui::View::default();
    let results = shared::list(&found).iter().take(60).enumerate();
    let mut rows: Vec<Value> = results.filter_map(|(at, item)| result_row(&mut view, at, item)).collect();
    if let Some(site) = domain(&query).filter(|site| !rows.iter().any(|row| row["props"]["subtitle"] == *site)) {
        let action = view.action("Show Brand Assets", "push", json!({"brand": site}));
        rows.insert(0, ui::list_item(&format!("site-{site}"), &site, "Look up this address", None, vec![action]));
    }
    if rows.is_empty() {
        let (title, hint) = match query.trim() {
            "" => ("Find a brand", "Type a company name or a web address"),
            _ => ("No brands found", "Try another name, or a web address such as example.com"),
        };
        rows.push(ui::empty("List.EmptyView", title, hint, &[]));
    }
    let props = shared::searchable(state, HINT);
    draw.reply(shared::finish(view, state, TITLE, ui::node("List", props, rows)), None)
}

// ---------------------------------------------------------------- One brand

struct File {
    url: String,
    format: String,
    /// Such as `logo dark`.
    kind: String,
    details: String,
}

fn files(brand: &Value) -> Vec<File> {
    let mut found = Vec::new();
    for (group, usual) in [("logos", "logo"), ("images", "image")] {
        for asset in shared::list(&brand[group]) {
            let kind = Some(ui::text(asset, "type")).filter(|kind| !kind.is_empty()).unwrap_or(usual);
            let kind = ui::clean_line(&format!("{kind} {}", ui::text(asset, "theme")), 60);
            for file in shared::list(&asset["formats"]) {
                let Some(url) = web::safe_link(ui::text(file, "src")).filter(|url| url.starts_with("https:")) else {
                    continue;
                };
                let format: String = ui::text(file, "format").chars().filter(char::is_ascii_alphanumeric).collect();
                let mut details = vec![];
                if let (Some(width), Some(height)) = (file["width"].as_u64(), file["height"].as_u64()) {
                    details.push(format!("{width}\u{d7}{height}"));
                }
                if let Some(size) = file["size"].as_u64().filter(|size| *size > 0) {
                    details.push(format!("{} KB", size.div_ceil(1024)));
                }
                if file["background"] == "transparent" {
                    details.push("transparent".into());
                }
                let format = if format.is_empty() { "png".into() } else { format.to_lowercase() };
                found.push(File { url, format, kind: kind.clone(), details: details.join(", ") });
            }
        }
    }
    found.truncate(MOST_FILES);
    found
}

fn hex(colour: &str) -> Option<&str> {
    let digits = colour.strip_prefix('#')?;
    (matches!(digits.len(), 3 | 6 | 8) && digits.bytes().all(|b| b.is_ascii_hexdigit())).then_some(colour)
}

fn swatch(colour: &str) -> Value {
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"144\" height=\"144\" viewBox=\"0 0 144 144\">\
         <rect x=\"8\" y=\"8\" width=\"128\" height=\"128\" rx=\"20\" fill=\"{colour}\" stroke=\"#8e8e93\" \
         stroke-opacity=\"0.4\"/></svg>"
    );
    json!({"source": shared::data_uri(&svg)})
}

async fn assets(payload: &Value, state: &mut Value, draw: Draw) -> Value {
    let site = ui::text(shared::top(state), "brand").to_owned();
    let settings = &payload["preferences"];
    let key = ui::text(settings, "bfApiKey").trim();
    if key.is_empty() {
        let text = "Brand assets need a Brandfetch API key. Create one in the Brandfetch developer portal, \
                    then paste it into the extension settings.";
        return shared::setup(state, "Add your Brandfetch key", text, ("Get a Key", "https://developers.brandfetch.com/"));
    }
    let brand = match brand(&site, key, draw.force).await {
        Ok(brand) => brand,
        Err(reason) => return shared::refused(state, &site, &reason),
    };
    let query = ui::text(shared::top(state), "q").to_owned();
    let folder = Some(ui::text(settings, "downloadPath")).filter(|f| !f.trim().is_empty()).unwrap_or("~/Downloads");
    let name = Some(ui::clean_line(ui::text(&brand, "name"), 200)).filter(|n| !n.is_empty()).unwrap_or(site.clone());
    let mut view = ui::View::default();
    let mut common = vec![view.action("Open on Brandfetch", "open", format!("https://brandfetch.com/{site}"))];
    let about = ui::bounded(ui::text(&brand, "description"), 4000);
    if !about.trim().is_empty() {
        common.push(view.action("Copy Description", "copy", about.trim()));
    }

    let mut logos = Vec::new();
    for (at, file) in files(&brand).iter().enumerate() {
        if !shared::has_words(&format!("{} {} {}", file.kind, file.format, file.details).to_lowercase(), &query) {
            continue;
        }
        let mut save = shared::download(&file.url, &format!("{name} {}.{}", file.kind, file.format));
        save["folder"] = json!(folder);
        let ids = vec![
            view.action("Download", "save", save),
            view.action("Copy URL", "copy", file.url.as_str()),
            view.action("Open in Browser", "open", file.url.as_str()),
        ];
        let title = format!("{} {}", file.kind, file.format.to_uppercase());
        logos.push(shared::tile(&format!("file-{at}"), &title, &file.details, json!({"source": file.url}), ids));
    }
    let mut colours = Vec::new();
    for (at, colour) in shared::list(&brand["colors"]).iter().take(60).enumerate() {
        let kind = ui::clean_line(ui::text(colour, "type"), 60);
        if let Some(hex) = hex(ui::text(colour, "hex")) {
            if shared::has_words(&format!("color {hex} {kind}").to_lowercase(), &query) {
                let ids = vec![view.action("Copy Color", "copy", hex)];
                colours.push(shared::tile(&format!("color-{at}"), hex, &kind, swatch(hex), ids));
            }
        }
    }
    let mut fonts = Vec::new();
    for (at, font) in shared::list(&brand["fonts"]).iter().take(40).enumerate() {
        let (font, kind) = (ui::clean_line(ui::text(font, "name"), 120), ui::clean_line(ui::text(font, "type"), 60));
        if !font.is_empty() && shared::has_words(&format!("font {font} {kind}").to_lowercase(), &query) {
            let ids = vec![view.action("Copy Font Name", "copy", font.as_str())];
            fonts.push(shared::tile(&format!("font-{at}"), &font, &kind, shared::placeholder(), ids));
        }
    }
    let mut shelves = Vec::new();
    for (title, tiles) in [("Logos and Images", logos), ("Colors", colours), ("Fonts", fonts)] {
        if !tiles.is_empty() {
            shelves.push(shared::shelf(title, tiles));
        }
    }
    if shelves.is_empty() {
        let hint = if query.is_empty() { "Brandfetch has no files for this brand" } else { "Try another word" };
        shelves.push(ui::empty("Grid.EmptyView", "Nothing found", hint, &[]));
    }
    let mut props = shared::searchable(state, "Search logos, colors and fonts");
    props["columns"] = json!(5);
    props["actionIds"] = json!(common);
    draw.reply(shared::finish(view, state, &name, ui::node("Grid", props, shelves)), None)
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let asked = ui::clean_line(ui::text(&payload["argumentValues"], "query"), 200);
    let first = match domain(&asked) {
        Some(site) => json!({"brand": site}),
        None => json!({"q": asked}),
    };
    let draw = match shared::step(ctx, op, payload, state, first).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(..) => Draw::default(),
        Step::Draw(draw) => draw,
    };
    Ok(if shared::top(state)["brand"].is_string() {
        assets(payload, state, draw).await
    } else {
        search(state, draw).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_told_from_names() {
        for (input, expected) in [
            ("nike.com", Some("nike.com")),
            (" https://www.Nike.com/shoes?x=1 ", Some("nike.com")),
            ("http://shop.example.co.uk:8080/a", Some("shop.example.co.uk")),
            ("пример.рф", Some("пример.рф")),
            ("nike", None),
            ("Dr. Martens", None),
            ("1.5", None),
            ("a..com", None),
            ("", None),
            ("https://", None),
        ] {
            assert_eq!(domain(input).as_deref(), expected, "{input}");
        }
    }

    #[test]
    fn files_keep_only_usable_links() {
        let brand = json!({"logos": [{"type": "icon", "theme": "dark", "formats": [
            {"src": "https://a.org/x.svg", "format": "svg", "size": 2049, "background": "transparent"},
            {"src": "javascript:1", "format": "png"}, {"src": "http://a.org/x.png", "format": "png"}, null]}],
            "images": [{"formats": [{"src": "https://a.org/y", "format": "../jpeg", "width": 10, "height": 20}]}, 7]});
        let found = files(&brand);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].kind.as_str(), found[0].details.as_str()), ("icon dark", "3 KB, transparent"));
        assert_eq!((found[1].kind.as_str(), found[1].format.as_str(), found[1].details.as_str()), ("image", "jpeg", "10\u{d7}20"));
        assert!(files(&Value::Null).is_empty());
    }

    #[test]
    fn colours_are_checked() {
        assert!(hex("#ff0000").is_some() && hex("#fff").is_some());
        assert!(hex("red").is_none() && hex("#ff\"/>").is_none() && hex("#ж").is_none());
    }
}
