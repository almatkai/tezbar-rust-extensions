//! Noun Project: search icons with the user's API key and copy them as an image, SVG or component.
use crate::shared::{self, Budget, Draw, Step, Want};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, PoisonError};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const TITLE: &str = "Noun Project";
const API: &str = "https://api.thenounproject.com/v2";
const SITE: &str = "https://thenounproject.com";
const KEYS: &str = "https://thenounproject.com/developers/apps/";
const PNG_SIZE: &str = "1024";

/// Searches count against a monthly limit, so the last answer is kept while the command is open.
static LAST: Mutex<Option<(String, Arc<Value>)>> = Mutex::new(None);

// ---------------------------------------------------------------- Signed requests

/// Percent-encoding as OAuth 1.0a wants it: everything but unreserved characters.
fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out += &format!("%{byte:02X}");
        }
    }
    out
}

fn joined(pairs: &[(&str, &str)]) -> String {
    let mut pairs: Vec<_> = pairs.iter().map(|(key, value)| format!("{}={}", encode(key), encode(value))).collect();
    pairs.sort();
    pairs.join("&")
}

fn signature(url: &str, all: &[(&str, &str)], secret: &str) -> String {
    use ring::hmac;
    let base = format!("GET&{}&{}", encode(url), encode(&joined(all)));
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, format!("{}&", encode(secret)).as_bytes());
    STANDARD.encode(hmac::sign(&key, base.as_bytes()))
}

struct Keys<'a> {
    key: &'a str,
    secret: &'a str,
}

impl<'a> Keys<'a> {
    fn of(payload: &'a Value) -> Option<Self> {
        let read = |name: &str| Some(ui::text(&payload["preferences"], name).trim()).filter(|text| !text.is_empty());
        Some(Self { key: read("apiKey")?, secret: read("apiSecret")? })
    }

    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, String> {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| "The system gave no random numbers")?;
        let nonce: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
        let time = chrono::Utc::now().timestamp().to_string();
        let url = format!("{API}/{path}");
        let signing = [
            ("oauth_consumer_key", self.key),
            ("oauth_nonce", &nonce),
            ("oauth_signature_method", "HMAC-SHA1"),
            ("oauth_timestamp", &time),
            ("oauth_version", "1.0"),
        ];
        let signature = signature(&url, &[&signing, query].concat(), self.secret);
        let fields: Vec<String> = signing
            .iter()
            .chain([&("oauth_signature", signature.as_str())])
            .map(|(name, value)| format!("{name}=\"{}\"", encode(value)))
            .collect();
        let request = web::Request::get(format!("{url}?{}", joined(query)));
        let reply = request.header("Authorization", format!("OAuth {}", fields.join(", "))).limit(16 << 20).send().await?;
        if reply.status == 400 {
            return Err("The service did not accept the request. Check the key and secret in the extension settings.".into());
        }
        reply.success()?.json()
    }
}

/// The whole icon file, as PNG or SVG.
async fn icon_file(keys: &Keys<'_>, id: &str, colour: &str, kind: &str) -> Result<Vec<u8>, String> {
    let mut query = vec![("color", colour), ("filetype", kind)];
    if kind == "png" {
        query.push(("size", PNG_SIZE));
    }
    let reply = keys.get(&format!("icon/{id}/download"), &query).await?;
    let bytes = STANDARD.decode(ui::text(&reply, "base64_encoded_file")).unwrap_or_default();
    let good = if kind == "png" { is_png(&bytes) } else { shared::is_svg(&bytes) };
    good.then_some(bytes).ok_or_else(|| "The service returned no icon file".into())
}

// ---------------------------------------------------------------- Colours and pictures

/// Six upper-case digits for `#1af`, `1AF` or `11aaff`.
fn colour(text: &str) -> Option<String> {
    let digits = text.trim().trim_start_matches('#').to_uppercase();
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match digits.len() {
        3 => Some(digits.chars().flat_map(|c| [c, c]).collect()),
        6 => Some(digits),
        _ => None,
    }
}

/// How much of the monthly limit is used, as a colour.
fn usage_colour(used: f64, limit: f64) -> &'static str {
    let share = if limit > 0.0 { used / limit } else { 1.0 };
    let steps = [(1.0, "ff3b30"), (0.75, "ff9500"), (0.5, "ffcc00"), (0.25, "007aff")];
    steps.into_iter().find(|(from, _)| share >= *from).map_or("34c759", |(_, colour)| colour)
}

fn swatch(colour: &str) -> Value {
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"144\" height=\"144\" viewBox=\"0 0 144 144\">\
         <circle cx=\"72\" cy=\"72\" r=\"56\" fill=\"#{colour}\" stroke=\"#8e8e93\" stroke-opacity=\"0.5\"/></svg>"
    );
    json!({"source": shared::data_uri(&svg)})
}

fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
}

/// Previews are black on nothing, which cannot be seen in the dark theme. Keeps the shape and
/// paints it in the given colour.
fn painted(bytes: &[u8], paint: [u8; 3]) -> Option<Vec<u8>> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let size = reader.output_buffer_size().filter(|size| *size <= 16 << 20)?;
    let mut pixels = vec![0; size];
    let info = reader.next_frame(&mut pixels).ok()?;
    let channels = info.color_type.samples();
    let mut out = Vec::with_capacity(info.width as usize * info.height as usize * 4);
    for pixel in pixels[..info.buffer_size()].chunks_exact(channels) {
        let cover = match channels {
            2 | 4 => pixel[channels - 1],
            _ => 255 - pixel[0],
        };
        out.extend([paint[0], paint[1], paint[2], cover]);
    }
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(&mut file, info.width, info.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().ok()?.write_image_data(&out).ok()?;
    Some(file)
}

fn themed(bytes: &[u8]) -> Option<Value> {
    let uri = |paint| Some(format!("data:image/png;base64,{}", STANDARD.encode(painted(bytes, paint)?)));
    Some(shared::themed(&uri([28, 28, 30])?, &uri([236, 236, 240])?))
}

// ---------------------------------------------------------------- Components

/// `Work From Home` becomes `WorkFromHomeIcon`.
fn component_name(term: &str) -> String {
    let words = term.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty());
    let name: String = words.map(|word| word[..1].to_uppercase() + &word[1..]).collect();
    match name.chars().next() {
        Some(first) if first.is_ascii_alphabetic() => format!("{name}Icon"),
        _ => format!("Icon{name}"),
    }
}

/// `fill-rule` becomes `fillRule`.
fn camel(name: &str) -> String {
    let mut out = String::new();
    let mut raise = false;
    for c in name.chars() {
        match c {
            '-' | ':' => raise = true,
            c if raise => {
                out.push(c.to_ascii_uppercase());
                raise = false;
            }
            c => out.push(c),
        }
    }
    out
}

fn jsx_attribute(name: &str, value: &str) -> String {
    match name {
        "class" => format!(" className=\"{value}\""),
        "style" => {
            let rules = value.split(';').filter_map(|rule| rule.split_once(':'));
            let rules = rules.map(|(key, value)| format!("{}: {:?}", camel(key.trim()), value.trim()));
            format!(" style={{{{ {} }}}}", rules.collect::<Vec<_>>().join(", "))
        }
        name if name.starts_with("aria-") || name.starts_with("data-") => format!(" {name}=\"{value}\""),
        name => format!(" {}=\"{value}\"", camel(name)),
    }
}

/// The drawing as JSX: attribute names in camel case, no comments or declarations.
fn jsx(svg: &str) -> String {
    let mut out = String::new();
    let mut rest = svg;
    while let Some(at) = rest.find('<') {
        out += &rest[..at].replace('{', "\u{1}").replace('}', "{'}'}").replace('\u{1}', "{'{'}");
        rest = &rest[at + 1..];
        let end = if rest.starts_with("!--") { "-->" } else { ">" };
        let Some((tag, after)) = rest.split_once(end) else { break };
        rest = after;
        if tag.starts_with(['!', '?']) {
            continue;
        }
        let length = tag.find(|c: char| c.is_whitespace()).unwrap_or(tag.len());
        out += &format!("<{}", tag[..length].trim_end_matches('/'));
        for (name, value) in shared::attributes(&tag[length..]) {
            out += &jsx_attribute(name, value);
        }
        out += if tag.ends_with('/') { " />" } else { ">" };
    }
    out.trim().into()
}

fn react(term: &str, svg: &str) -> String {
    let drawing = jsx(svg).replacen("<svg", "<svg {...props}", 1);
    let name = component_name(term);
    format!(
        "import type {{ SVGProps }} from \"react\";\n\n\
         export function {name}(props: SVGProps<SVGSVGElement>) {{\n  return (\n    {drawing}\n  );\n}}\n"
    )
}

/// Only the `<svg>` element: no XML declaration, no comments before it.
fn inline(svg: &str) -> &str {
    svg.find("<svg").map_or(svg, |at| svg[at..].trim())
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;")
}

// ---------------------------------------------------------------- Screens

fn search_query(payload: &Value, keyword: &str) -> [(&'static str, String); 2] {
    let only_free = ui::text(&payload["preferences"], "publicDomain") == "1";
    [("query", keyword.into()), ("limit_to_public_domain", u8::from(only_free).to_string())]
}

async fn results(payload: &Value, keyword: &str, force: bool) -> Result<Arc<Value>, String> {
    let keys = Keys::of(payload).ok_or("The key is missing in the extension settings")?;
    let query = search_query(payload, keyword);
    let query = [(query[0].0, query[0].1.as_str()), (query[1].0, query[1].1.as_str())];
    let name = format!("{}?{}", keys.key, joined(&query));
    let last = LAST.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some((_, found)) = last.filter(|(known, _)| *known == name && !force) {
        return Ok(found);
    }
    let found = keys.get("icon", &query).await?;
    if !found["icons"].is_array() {
        return Err("The service returned an answer in an unknown format".into());
    }
    let found = Arc::new(found);
    *LAST.lock().unwrap_or_else(PoisonError::into_inner) = Some((name, found.clone()));
    Ok(found)
}

fn usage(found: &Value) -> Option<(f64, f64)> {
    let month = &found["usage_limits"]["monthly"];
    let number = |value: &Value| value.as_f64().or_else(|| value.as_str()?.parse().ok());
    Some((number(&month["usage"])?, number(&month["limit"])?))
}

/// Icon ids are numbers, sometimes sent as text.
fn id_of(icon: &Value) -> Option<String> {
    let id = icon["id"].as_u64().map(|id| id.to_string()).unwrap_or_else(|| ui::text(icon, "id").into());
    (!id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

fn page(link: &str) -> Option<String> {
    let link = if link.starts_with('/') { format!("{SITE}{link}") } else { link.into() };
    web::safe_link(&link)
}

fn actions(view: &mut ui::View, icon: &Value, id: &str, term: &str) -> Vec<String> {
    let ways = [
        ("Copy Image", "image"),
        ("Copy as Inline Image", "img"),
        ("Copy SVG", "svg"),
        ("Copy as React Component", "react"),
        ("Copy as Vue Component", "vue"),
        ("Download SVG", "file-svg"),
        ("Download PNG", "file-png"),
    ];
    let mut ids: Vec<String> =
        ways.iter().map(|(title, way)| view.action(title, "icon", json!({"id": id, "term": term, "way": way}))).collect();
    if let Some(link) = page(ui::text(icon, "permalink")) {
        ids.push(view.action("Open on Noun Project", "open", link));
    }
    let collection = &icon["collections"][0];
    if let Some(link) = page(ui::text(collection, "permalink")) {
        let name = ui::clean_line(ui::text(collection, "name"), 80);
        ids.push(view.action(&format!("Open Collection {name}"), "open", link));
    }
    ids
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value, draw: Draw) -> Value {
    if Keys::of(payload).is_none() {
        let text = "Create an app on the Noun Project site, then paste its key and secret into the extension settings.";
        return shared::setup(state, "Add your Noun Project key", text, ("Get a Key", KEYS));
    }
    let bad = ui::text(shared::top(state), "bad").to_owned();
    if !bad.is_empty() {
        let markdown = format!(
            "# {} is not a color\n\nUse three or six hexadecimal digits, such as `FFF` or `1E90FF`. \
             Open the command again with another color.",
            ui::escape_markdown(&bad)
        );
        let root = ui::node("Detail", json!({"markdown": markdown}), vec![]);
        return shared::finish(ui::View::default(), state, TITLE, root);
    }
    let keyword = ui::text(shared::top(state), "keyword").to_owned();
    let colour = ui::text(shared::top(state), "color").to_owned();
    if keyword.is_empty() {
        let hint = "Open the command again and type what the icon should show";
        let root = ui::node("Grid", json!({}), vec![ui::empty("Grid.EmptyView", "Type a keyword", hint, &[])]);
        return shared::finish(ui::View::default(), state, TITLE, root);
    }
    let found = match results(payload, &keyword, draw.force).await {
        Ok(found) => found,
        Err(reason) => return shared::refused(state, TITLE, &reason),
    };
    let icons = shared::list(&found["icons"]).iter().filter_map(|icon| Some((id_of(icon)?, icon)));
    let icons: Vec<(String, &Value)> = icons.take(100).collect();
    let wants = icons.iter().map(|(id, icon)| Want::new(&format!("noun-{id}"), ui::text(icon, "thumbnail_url")));
    let previews = shared::files(ctx, &wants.collect::<Vec<_>>(), is_png).await;
    let work = move || previews.into_iter().map(|bytes| themed(&bytes?)).collect::<Vec<_>>();
    let pictures = tokio::task::spawn_blocking(work).await.unwrap_or_default();

    let (mut view, mut budget) = (ui::View::default(), Budget::new());
    let mut tiles = Vec::new();
    for (at, (id, icon)) in icons.iter().enumerate() {
        let term = ui::clean_line(ui::text(icon, "term"), 200);
        let term = if term.is_empty() { format!("Icon {id}") } else { term };
        let creator = ui::clean_line(ui::text(&icon["creator"], "name"), 120);
        let credit = if creator.is_empty() { String::new() } else { format!("by {creator}") };
        let picture = budget.take(pictures.get(at).cloned().flatten()).unwrap_or_else(shared::placeholder);
        let ids = actions(&mut view, icon, id, &term);
        let mut tile = shared::tile(id, &term, &credit, picture, ids);
        tile["props"]["keywords"] = json!([creator]);
        tiles.push(tile);
    }
    let mut shelves = Vec::new();
    if tiles.is_empty() {
        shelves.push(ui::empty("Grid.EmptyView", "No icons found", "Open the command again with another keyword", &[]));
    } else {
        let hex = format!("#{colour}");
        let mut facts = vec![shared::tile("color", &hex, "Selected color", swatch(&colour), vec![view.action("Copy Color", "copy", hex.as_str())])];
        let wanted = ui::text(&payload["preferences"], "showUsage") == "true";
        if let Some((used, limit)) = usage(&found).filter(|_| wanted) {
            let title = format!("{used} of {limit}");
            let ids = vec![view.action("Copy Usage", "copy", title.as_str())];
            facts.push(shared::tile("usage", &title, "API requests this month", swatch(usage_colour(used, limit)), ids));
        }
        shelves.push(shared::shelf(&format!("{} icons for \u{201c}{keyword}\u{201d}", tiles.len()), tiles));
        shelves.push(shared::shelf("Details", facts));
    }
    // Typing filters the icons on screen; a request per letter would use up the monthly limit.
    let props = json!({"columns": 5, "searchBarPlaceholder": "Filter these icons", "filtering": true});
    draw.reply(shared::finish(view, state, TITLE, ui::node("Grid", props, shelves)), None)
}

/// Downloads an icon in the chosen colour and hands it over in the chosen form.
async fn deliver(
    ctx: &ExtensionContext,
    payload: &Value,
    state: &mut Value,
    data: &Value,
) -> Result<Step, String> {
    let keys = Keys::of(payload).ok_or("The key is missing in the extension settings")?;
    let (id, term, way) = (ui::text(data, "id"), ui::text(data, "term"), ui::text(data, "way"));
    let colour = ui::text(shared::top(state), "color").to_owned();
    let kind = if matches!(way, "image" | "img" | "file-png") { "png" } else { "svg" };
    let bytes = icon_file(&keys, id, &colour, kind).await?;
    let svg = || String::from_utf8_lossy(&bytes).into_owned();
    let text = match way {
        "image" => {
            let path = ctx.paths.data_dir.join("clipboard.png");
            tokio::fs::write(&path, &bytes).await.map_err(|error| format!("Could not save the image: {error}"))?;
            let copied = ctx.host("host.clipboard.writeImage", json!({"path": path.to_string_lossy()})).await;
            // The system keeps its own copy.
            let _ = tokio::fs::remove_file(&path).await;
            ui::checked(copied?, "Tezbar could not write to clipboard")?;
            return Ok(Step::Done(ui::hud("Image copied")));
        }
        "file-svg" | "file-png" => {
            let path = shared::save(shared::downloads()?, format!("{term} {id}.{kind}"), bytes).await?;
            return Ok(Step::Draw(shared::saved(state, &path)));
        }
        "img" => format!("<img src=\"data:image/png;base64,{}\" alt=\"{}\" />", STANDARD.encode(&bytes), escaped(term)),
        "react" => react(term, &svg()),
        "vue" => format!("<template>\n  {}\n</template>\n", inline(&svg())),
        _ => inline(&svg()).to_owned(),
    };
    shared::copy(ctx, &text).await.map(Step::Done)
}

fn first(payload: &Value) -> Value {
    let given = &payload["argumentValues"];
    let own = ui::clean_line(ui::text(given, "customColor"), 40);
    let listed = colour(ui::text(given, "color")).unwrap_or_else(|| "000000".into());
    let (color, bad) = match colour(&own) {
        Some(colour) => (colour, String::new()),
        None => (listed, own),
    };
    json!({"keyword": ui::clean_line(ui::text(given, "keyword"), 200), "color": color, "bad": bad})
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let mut step = shared::step(ctx, op, payload, state, first(payload)).await?;
    if let Step::Act(verb, data) = &step {
        if verb == "icon" {
            step = deliver(ctx, payload, state, &data.clone()).await?;
        }
    }
    let draw = match step {
        Step::Done(reply) => return Ok(reply),
        Step::Act(..) => Draw::default(),
        Step::Draw(draw) => draw,
    };
    Ok(show(ctx, payload, state, draw).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signature_matches_an_independent_calculation() {
        // The expected value was computed separately with Python's hmac module.
        let all = [("oauth_consumer_key", "key"), ("oauth_nonce", "abc"), ("query", "дом & сад"), ("a", "1 2")];
        assert_eq!(joined(&all), "a=1%202&oauth_consumer_key=key&oauth_nonce=abc&query=%D0%B4%D0%BE%D0%BC%20%26%20%D1%81%D0%B0%D0%B4");
        assert_eq!(signature("https://api.thenounproject.com/v2/icon", &all, "s/e=cret"), "17r/NrSKGJm+dN55DMRNSvH8CgY=");
    }

    #[test]
    fn colours_accept_three_or_six_digits() {
        assert_eq!(colour("#1af").as_deref(), Some("11AAFF"));
        assert_eq!(colour(" 1e90ff ").as_deref(), Some("1E90FF"));
        for bad in ["", "12", "12345", "gggggg", "красный", "#12345678"] {
            assert_eq!(colour(bad), None, "{bad}");
        }
        assert_eq!(first(&json!({"argumentValues": {"color": "FFFFFF"}}))["color"], "FFFFFF");
        let wrong = first(&json!({"argumentValues": {"keyword": "cat", "customColor": "blue"}}));
        assert_eq!((&wrong["bad"], &wrong["color"]), (&json!("blue"), &json!("000000")));
    }

    #[test]
    fn usage_gets_warmer() {
        let seen = [0.0, 25.0, 50.0, 75.0, 100.0, 140.0].map(|used| usage_colour(used, 100.0));
        assert_eq!(seen, ["34c759", "007aff", "ffcc00", "ff9500", "ff3b30", "ff3b30"]);
        assert_eq!(usage(&json!({"usage_limits": {"monthly": {"usage": "5", "limit": 10}}})), Some((5.0, 10.0)));
    }

    #[test]
    fn a_drawing_becomes_a_component() {
        let svg = "<?xml version=\"1.0\"?><!-- a > b --><svg viewBox=\"0 0 1 1\" xml:space=\"x\"><path class=\"a\" \
                   style=\"fill-rule:evenodd;fill:#000\" stroke-width=\"2\" d=\"M1\"/><text>a{b}</text></svg>";
        let code = react("work from-home 2", svg);
        assert!(code.contains("export function WorkFromHome2Icon(props"), "{code}");
        assert!(code.contains("<svg {...props} viewBox=\"0 0 1 1\" xmlSpace=\"x\">"), "{code}");
        assert!(code.contains("<path className=\"a\" style={{ fillRule: \"evenodd\", fill: \"#000\" }} strokeWidth=\"2\" d=\"M1\" />"), "{code}");
        assert!(code.contains("<text>a{'{'}b{'}'}</text></svg>") && !code.contains("xml version"), "{code}");
        assert_eq!((component_name("дом"), component_name("3d box")), ("Icon".into(), "Icon3dBox".into()));
        assert!(inline(svg).starts_with("<svg viewBox"));
        for odd in ["", "<", "<svg", "<!--", "a}b"] {
            jsx(odd);
        }
    }

    #[test]
    fn previews_are_repainted() {
        let mut file = Vec::new();
        let mut encoder = png::Encoder::new(&mut file, 2, 1);
        encoder.set_color(png::ColorType::GrayscaleAlpha);
        encoder.write_header().unwrap().write_image_data(&[0, 255, 0, 10]).unwrap();
        let light = painted(&file, [1, 2, 3]).unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(light)).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut pixels).unwrap();
        assert_eq!(pixels, [1, 2, 3, 255, 1, 2, 3, 10]);
        assert!(themed(&file[..file.len() / 2]).is_none() && painted(b"nope", [0; 3]).is_none());
    }
}
