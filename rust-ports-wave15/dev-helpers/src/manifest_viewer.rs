//! Manifest Viewer: read HLS, DASH and WebVTT manifests and walk through what they link to.
use crate::shared::{self, list};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const TITLE: &str = "View Manifest";
const MOST_BYTES: usize = 4 * 1024 * 1024;
/// Characters drawn on screen. Copying always copies everything.
const DRAWN: usize = 50_000;
/// Rows read out of one manifest.
const MOST_ROWS: usize = 50_000;
/// Pages kept for going back.
const MOST_PAGES: usize = 5;

/// One line of the structure list. `link` is set when it leads somewhere.
#[derive(Debug, Default, PartialEq)]
struct Row {
    title: String,
    about: String,
    link: Option<String>,
}

// ---------------------------------------------------------------- Reading

fn kind_of(text: &str) -> Option<&'static str> {
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let starts = |prefix: &str| text.get(..prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(prefix));
    if starts("#EXTM3U") {
        Some("hls")
    } else if starts("WEBVTT") {
        Some("webvtt")
    } else if starts("<MPD") || (starts("<?xml") && text.contains("MPD")) {
        Some("dash")
    } else {
        None
    }
}

fn kind_name(kind: &str) -> &'static str {
    match kind {
        "hls" => "HLS playlist",
        "dash" => "DASH manifest",
        _ => "WebVTT captions",
    }
}

/// Loads an address into a page: `{url, kind, text}`, or `{url, problem}`.
async fn load(url: &str) -> Value {
    let accept = "application/vnd.apple.mpegurl, application/dash+xml, text/vtt, */*;q=0.5";
    let answer = async {
        let start = Url::parse(url).map_err(|_| "Invalid address")?;
        let (reply, at) = shared::load(&start, accept, MOST_BYTES, 20).await?;
        if !reply.ok() {
            return Err(match reply.status {
                404 | 410 => format!("There is nothing at this address (HTTP {})", reply.status),
                401 | 403 => format!("The server refused access (HTTP {})", reply.status),
                429 => "The server is limiting requests (HTTP 429). Try again in a moment.".into(),
                status => format!("The server answered with HTTP {status}"),
            });
        }
        let text = reply.text();
        let kind = kind_of(&text).ok_or("This is not an HLS, DASH or WebVTT manifest")?;
        Ok((kind, text, at))
    };
    match shared::within(30, answer).await {
        Ok((kind, text, at)) => json!({"url": at.as_str(), "kind": kind, "text": text}),
        Err(reason) => json!({"url": url, "problem": reason}),
    }
}

/// `KEY=value,KEY="a, b"` as pairs.
fn attributes(mut text: &str) -> Vec<(&str, &str)> {
    let mut found = vec![];
    while let Some((key, rest)) = text.split_once('=') {
        let (value, after) = match rest.strip_prefix('"') {
            Some(quoted) => {
                let (value, after) = quoted.split_once('"').unwrap_or((quoted, ""));
                (value, after.split_once(',').map_or("", |(_, after)| after))
            }
            None => rest.split_once(',').unwrap_or((rest, "")),
        };
        found.push((key.trim(), value.trim()));
        text = after;
    }
    found
}

fn value<'a>(pairs: &[(&'a str, &'a str)], key: &str) -> &'a str {
    pairs.iter().find(|(name, _)| *name == key).map_or("", |(_, value)| value)
}

fn rate(bits: &str) -> Option<String> {
    let bits: f64 = bits.trim().parse().ok().filter(|b: &f64| b.is_finite() && *b > 0.0)?;
    Some(if bits >= 1_000_000.0 { format!("{:.1} Mbps", bits / 1e6) } else { format!("{:.0} kbps", bits / 1e3) })
}

/// Joins an address found in a manifest to the manifest's own address.
fn joined(base: &Url, target: &str) -> Option<String> {
    let target = target.trim();
    if target.is_empty() || target.contains("{$") {
        return None;
    }
    web::safe_link(base.join(target).ok()?.as_str())
}

fn hls(base: &Url, text: &str) -> Vec<Row> {
    let mut rows: Vec<Row> = vec![];
    // The tag that describes the address on a following line.
    let mut pending: Option<String> = None;
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|l| !l.is_empty()) {
        if rows.len() >= MOST_ROWS {
            break;
        }
        let about = ui::clean_line(line, 500);
        let Some(tag) = line.strip_prefix('#') else {
            let title = pending.take().unwrap_or_else(|| "Linked resource".into());
            rows.push(Row { title, about, link: joined(base, line) });
            continue;
        };
        let (name, rest) = tag.split_once(':').unwrap_or((tag, ""));
        let pairs = attributes(rest);
        let get = |key: &str| ui::clean_line(value(&pairs, key), 200);
        match name {
            "EXTINF" => {
                let (seconds, label) = rest.split_once(',').unwrap_or((rest, ""));
                let label = ui::clean_line(label, 200);
                let length = seconds.split_whitespace().next().unwrap_or_default();
                let length = length.parse::<f64>().map_or(length.to_owned(), |s| format!("{}", (s * 100.0).round() / 100.0));
                let title = format!("Segment ({length} s)");
                pending = Some(if label.is_empty() { title } else { format!("{title}: {label}") });
            }
            "EXT-X-STREAM-INF" => {
                let size = Some(get("RESOLUTION")).filter(|s| !s.is_empty());
                let rate = rate(value(&pairs, "BANDWIDTH"));
                pending = Some(match (size, rate) {
                    (Some(size), Some(rate)) => format!("{size} ({rate})"),
                    (Some(only), None) | (None, Some(only)) => only,
                    (None, None) => "Variant stream".into(),
                });
            }
            _ => {
                let uri = value(&pairs, "URI");
                let title = match name {
                    "EXT-X-MEDIA" => {
                        let language = get("LANGUAGE");
                        let language = if language.is_empty() { language } else { format!(" ({language})") };
                        format!("{}: {}{language}", get("TYPE"), get("NAME"))
                    }
                    "EXT-X-KEY" | "EXT-X-SESSION-KEY" => format!("Encryption key ({})", get("METHOD")),
                    "EXT-X-MAP" => "Initialization section".into(),
                    "EXT-X-I-FRAME-STREAM-INF" => format!("I-frames {}", get("RESOLUTION")).trim_end().into(),
                    _ if name.starts_with("EXT") => ui::clean_line(name, 200),
                    _ => "Comment".into(),
                };
                let link = if name.starts_with("EXT") { joined(base, uri) } else { None };
                rows.push(Row { title, about, link });
            }
        }
    }
    rows
}

fn dash(base: &Url, text: &str) -> Vec<Row> {
    let options = roxmltree::ParsingOptions { nodes_limit: 400_000, ..Default::default() };
    let Ok(document) = roxmltree::Document::parse_with_options(text.trim_start_matches('\u{feff}').trim(), options) else {
        return vec![];
    };
    let mut rows = vec![];
    let mut waiting = vec![(document.root_element(), base.clone())];
    while let Some((node, mut base)) = waiting.pop() {
        if rows.len() >= MOST_ROWS {
            break;
        }
        // An element's own BaseURL counts for everything inside it, but not for BaseURL itself.
        let own = node.children().find(|c| c.tag_name().name() == "BaseURL").and_then(|c| c.text());
        let outer = base.clone();
        if let Some(own) = own.and_then(|own| base.join(own.trim()).ok()) {
            base = own;
        }
        rows.extend(dash_rows(&node, &base));
        let children: Vec<_> = node.children().filter(|c| c.is_element()).collect();
        for child in children.into_iter().rev() {
            let base = if child.tag_name().name() == "BaseURL" { &outer } else { &base };
            waiting.push((child, base.clone()));
        }
    }
    rows
}

fn dash_rows(node: &roxmltree::Node, base: &Url) -> Vec<Row> {
    let name = node.tag_name().name();
    let get = |key: &str| ui::clean_line(node.attribute(key).unwrap_or_default(), 200);
    let words = |keys: &[&str]| keys.iter().map(|k| get(k)).filter(|v| !v.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
    let row = |title: String, about: String| vec![Row { title, about, link: None }];
    match name {
        "MPD" => row("Manifest".into(), words(&["type", "mediaPresentationDuration", "profiles"])),
        "Period" => row("Period".into(), words(&["id", "start", "duration"])),
        "AdaptationSet" => row("Adaptation set".into(), words(&["contentType", "mimeType", "lang", "codecs"])),
        "Representation" => {
            let mut parts = vec![words(&["id"])];
            if !get("width").is_empty() && !get("height").is_empty() {
                parts.push(format!("{}x{}", get("width"), get("height")));
            }
            parts.extend(rate(&get("bandwidth")));
            parts.push(words(&["mimeType", "codecs"]));
            parts.retain(|p| !p.is_empty());
            row("Representation".into(), parts.join(" \u{b7} "))
        }
        "ContentProtection" => row("Content protection".into(), words(&["value", "schemeIdUri"])),
        "BaseURL" | "Location" | "PatchLocation" => {
            let target = node.text().unwrap_or_default();
            vec![Row { title: name.into(), about: ui::clean_line(target, 500), link: joined(base, target) }]
        }
        _ => ["initialization", "media", "sourceURL", "index", "href"]
            .into_iter()
            .filter_map(|key| {
                let target = node.attributes().find(|a| a.name() == key)?.value();
                let title = format!("{name} {key}");
                // `$Number$` and the like are filled in by the player.
                let link = joined(base, target).filter(|_| !target.contains('$'));
                Some(Row { title, about: ui::clean_line(target, 500), link })
            })
            .collect(),
    }
}

fn rows_of(page: &Value) -> Vec<Row> {
    let Ok(base) = Url::parse(ui::text(page, "url")) else { return vec![] };
    match ui::text(page, "kind") {
        "hls" => hls(&base, ui::text(page, "text")),
        "dash" => dash(&base, ui::text(page, "text")),
        _ => vec![],
    }
}

// ---------------------------------------------------------------- Screens

/// The first screen: an address typed into the search field.
fn entry(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").trim().to_owned();
    let child = match shared::web_url(&query) {
        Some(url) => {
            let actions = vec![view.action("Load URL", "load", url.as_str()), view.action("Open in Browser", "open", url.as_str())];
            ui::list_item("url", "Load URL", url.as_str(), None, actions)
        }
        None if query.is_empty() => {
            let text = "Works with HLS (.m3u8), DASH (.mpd) and WebVTT (.vtt)";
            shared::nothing("Type the address of a manifest", text, &[])
        }
        None => shared::nothing("Not a web address", "Type a full address, such as https://example.com/live.m3u8", &[]),
    };
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Manifest URL", "__hasServerSearch": true, "filtering": false, "searchText": query}),
        vec![child],
    );
    shared::finish(view, state, TITLE, root)
}

fn file_name(url: &str) -> String {
    let name = Url::parse(url).ok().and_then(|u| u.path_segments()?.rfind(|s| !s.is_empty()).map(str::to_owned));
    shared::cut(&name.unwrap_or_else(|| "Manifest".into()), 80)
}

fn back(view: &mut ui::View, state: &Value) -> Value {
    let first = list(&state["pages"]).len() < 2;
    if first && state["structure"] != true && state["given"] == true {
        return Value::Null;
    }
    json!(view.callback("back", Value::Null))
}

fn content(state: &mut Value, page: &Value) -> Value {
    let mut view = ui::View::default();
    let url = ui::text(page, "url");
    let mut actions = vec![];
    let mut facts = vec![];
    let markdown = if let Some(problem) = page["problem"].as_str() {
        actions.push(view.action("Try Again", "reload", Value::Null));
        format!("# Could not show this address\n\n{}", ui::escape_markdown(problem))
    } else {
        let (kind, text) = (ui::text(page, "kind"), ui::text(page, "text"));
        if kind != "webvtt" {
            actions.push(view.action("Open Navigation", "structure", Value::Null));
        }
        actions.push(view.action("Copy Content", "copy-content", Value::Null));
        actions.push(view.action("Reload", "reload", Value::Null));
        facts.push(shared::label("Type", kind_name(kind)));
        facts.push(shared::label("Lines", &text.lines().count().to_string()));
        let note = match text.chars().nth(DRAWN) {
            Some(_) => format!("Only the first {DRAWN} characters are shown. Copy Content copies everything.\n\n"),
            None => String::new(),
        };
        format!("{note}{}", shared::fenced("", &shared::cut(text, DRAWN)))
    };
    facts.push(shared::link("URL", &shared::cut(url, 200), url));
    actions.push(view.action("Open in Browser", "open", url));
    actions.push(view.action("Copy URL", "copy", url));
    let back = back(&mut view, state);
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    root["metadata"] = shared::metadata(facts);
    shared::finish(view, state, &file_name(url), root)
}

fn structure(state: &mut Value, page: &Value) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").trim().to_lowercase();
    let rows = rows_of(page);
    let found: Vec<(usize, &Row)> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| query.is_empty() || r.title.to_lowercase().contains(&query) || r.about.to_lowercase().contains(&query))
        .collect();
    let items: Vec<Value> = found
        .iter()
        .take(shared::shown(state))
        .map(|(index, row)| {
            let actions = match &row.link {
                Some(link) => vec![
                    view.action("Open Linked Resource", "follow", link.as_str()),
                    view.action("Copy Linked URL", "copy", link.as_str()),
                    view.action("Open in Browser", "open", link.as_str()),
                ],
                None => vec![view.action("Copy Text", "copy", if row.about.is_empty() { &row.title } else { &row.about }.as_str())],
            };
            let mark = row.link.as_ref().map(|_| "Link");
            ui::list_item(&format!("row-{index}"), &row.title, &row.about, mark, actions)
        })
        .collect();
    let children = if items.is_empty() {
        let text = if rows.is_empty() { "This manifest has no parts that can be listed" } else { "Try another search" };
        vec![shared::nothing("Nothing found", text, &[])]
    } else {
        vec![ui::section(&shared::counted(state, found.len(), "entries"), items)]
    };
    let more = shared::has_more(state, found.len());
    let back = back(&mut view, state);
    let root = ui::node(
        "List",
        json!({"searchBarPlaceholder": "Search this manifest", "__hasServerSearch": true, "filtering": false,
               "__hasMore": more, "searchText": ui::text(state, "query"), "backActionId": back}),
        children,
    );
    shared::finish(view, state, &format!("Navigate {}", file_name(ui::text(page, "url"))), root)
}

fn show(state: &mut Value) -> Value {
    let Some(page) = list(&state["pages"]).last().cloned() else { return entry(state) };
    if state["structure"] == true {
        structure(state, &page)
    } else {
        content(state, &page)
    }
}

async fn visit(state: &mut Value, url: &str) {
    let page = load(url).await;
    if let Some(pages) = state["pages"].as_array_mut() {
        pages.push(page);
        if pages.len() > MOST_PAGES {
            pages.remove(0);
        }
    }
    leaf(state, false);
}

/// Switches between the text and the structure, each time from the top.
fn leaf(state: &mut Value, structure: bool) {
    state["structure"] = json!(structure);
    state["query"] = json!("");
    state["shown"] = json!(shared::PAGE);
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        shared::RUN => {
            *state = json!({"pages": [], "given": false, "query": ui::text(payload, "searchText")});
            let typed = ui::text(&payload["argumentValues"], "url").trim();
            if !typed.is_empty() {
                let url = shared::web_url(typed).ok_or("Type a full web address, such as https://example.com/live.m3u8")?;
                state["given"] = json!(true);
                visit(state, url.as_str()).await;
            }
            Ok(show(state))
        }
        shared::SEARCH => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 4096));
            state["shown"] = json!(shared::PAGE);
            Ok(show(state))
        }
        shared::MORE => {
            shared::show_more(state);
            Ok(show(state))
        }
        shared::ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(show(state)) };
            let text = data.as_str().unwrap_or_default();
            let page = list(&state["pages"]).last();
            match verb.as_str() {
                "open" => return ui::open_url(ctx, text).await,
                "copy" => return ui::copy_text(ctx, text, "Copied").await,
                "copy-content" => {
                    let text = page.map(|p| ui::text(p, "text")).unwrap_or_default();
                    return ui::copy_text(ctx, text, "Copied the manifest").await;
                }
                "load" | "follow" => visit(state, text).await,
                "structure" => leaf(state, true),
                "reload" => {
                    let url = page.map(|p| ui::text(p, "url").to_owned()).unwrap_or_default();
                    let fresh = load(&url).await;
                    if let Some(last) = state["pages"].as_array_mut().and_then(|p| p.last_mut()) {
                        *last = fresh;
                    }
                }
                "back" if state["structure"] == true => leaf(state, false),
                "back" => {
                    let address = page.map(|p| ui::text(p, "url").to_owned()).unwrap_or_default();
                    if let Some(pages) = state["pages"].as_array_mut() {
                        pages.pop();
                    }
                    let left = !list(&state["pages"]).is_empty();
                    leaf(state, left);
                    if !left {
                        state["query"] = json!(address);
                    }
                }
                _ => {}
            }
            Ok(show(state))
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse("https://cdn.example.com/a/b/main.m3u8?x=1").unwrap()
    }

    #[test]
    fn kinds_are_recognised_by_content() {
        assert_eq!(kind_of("\u{feff}\n#EXTM3U\n"), Some("hls"));
        assert_eq!(kind_of("<?xml version=\"1.0\"?><MPD/>"), Some("dash"));
        assert_eq!(kind_of("WEBVTT\n\nпривет"), Some("webvtt"));
        for other in ["", "<html>", "привет", "<?xml?><rss/>", "👋"] {
            assert_eq!(kind_of(other), None, "{other}");
        }
    }

    #[test]
    fn playlists_become_rows() {
        let text = "#EXTM3U\r\n#EXT-X-MEDIA:TYPE=AUDIO,NAME=\"Main, русский\",LANGUAGE=\"ru\",URI=\"../ru.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=2149280,RESOLUTION=1280x720\nhd.m3u8\n#EXT-X-KEY:METHOD=AES-128,URI=\"k.bin\"\n\
            #EXTINF:9.009,\n/seg.ts\n# note\njavascript:alert(1)\n#EXTINF:broken";
        let rows = hls(&base(), text);
        let seen: Vec<(&str, Option<&str>)> = rows.iter().map(|r| (r.title.as_str(), r.link.as_deref())).collect();
        assert_eq!(
            seen,
            [
                ("EXTM3U", None),
                ("AUDIO: Main, русский (ru)", Some("https://cdn.example.com/a/ru.m3u8")),
                ("1280x720 (2.1 Mbps)", Some("https://cdn.example.com/a/b/hd.m3u8")),
                ("Encryption key (AES-128)", Some("https://cdn.example.com/a/b/k.bin")),
                ("Segment (9.01 s)", Some("https://cdn.example.com/seg.ts")),
                ("Comment", None),
                ("Linked resource", None),
            ]
        );
    }

    #[test]
    fn dash_addresses_use_their_own_base() {
        let text = "<MPD type=\"static\"><BaseURL>media/</BaseURL><Period><AdaptationSet mimeType=\"video/mp4\">\
            <Representation id=\"v\" width=\"640\" height=\"360\" bandwidth=\"800000\"><BaseURL>v.mp4</BaseURL></Representation>\
            <SegmentTemplate media=\"$Number$.m4s\" initialization=\"init.mp4\"/></AdaptationSet></Period></MPD>";
        let rows = dash(&base(), text);
        let links: Vec<&str> = rows.iter().filter_map(|r| r.link.as_deref()).collect();
        assert_eq!(
            links,
            ["https://cdn.example.com/a/b/media/", "https://cdn.example.com/a/b/media/v.mp4", "https://cdn.example.com/a/b/media/init.mp4"]
        );
        assert!(rows.iter().any(|r| r.about == "v \u{b7} 640x360 \u{b7} 800 kbps"));
        assert!(dash(&base(), "<MPD><broken").is_empty());
    }

    #[test]
    fn odd_attributes_do_not_break() {
        assert_eq!(attributes("A=1,B=\"x,y\",C"), [("A", "1"), ("B", "x,y")]);
        assert_eq!(attributes("A=\"open"), [("A", "open")]);
        assert_eq!(attributes(""), []);
    }
}
