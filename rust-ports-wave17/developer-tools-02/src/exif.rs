//! Exif Viewer: what an image file says about itself.
mod reader;

use crate::{copied_files, program, shared::{self, ACTION, REFRESH, RUN}, tab, transform::json::{self as ordered, Entries, Val}};
use base64::Engine;
use reader::Facts;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::Request};
use url::Url;

const VIEWER: &str = "show-exif-data-for-image";
const TITLE: &str = "Exif Tags";
const LIMIT: usize = 64 * 1024 * 1024;

enum Source {
    Web(String),
    File(PathBuf),
    /// A picture on the clipboard that is not a file.
    Copied,
}

/// An address or an absolute path in a text.
fn source(text: &str) -> Option<Source> {
    let text = text.trim().trim_matches('"');
    let lower = text.get(..8).unwrap_or(text).to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Url::parse(text).ok().map(|url| Source::Web(url.into()));
    }
    if lower.starts_with("file://") {
        return Url::parse(text).ok()?.to_file_path().ok().map(Source::File);
    }
    let path = program::expanded(text);
    (!text.contains('\n') && path.is_absolute()).then_some(Source::File(path))
}

/// What to show: the argument, or what is on the clipboard.
async fn find(ctx: &ExtensionContext, given: &str) -> Result<Source, String> {
    if !given.trim().is_empty() {
        return source(given).ok_or("Enter a web address or the full path of an image".into());
    }
    if let Some(file) = copied_files::files().await?.into_iter().next() {
        return Ok(Source::File(file));
    }
    if let Some(source) = source(&shared::clipboard_text(ctx).await.unwrap_or_default()) {
        return Ok(source);
    }
    Ok(Source::Copied)
}

fn file_name(source: &Source) -> String {
    let last = |path: &Path| path.file_name().map(|name| name.to_string_lossy().into_owned());
    match source {
        Source::Web(address) => {
            let url = Url::parse(address).ok();
            let name = url.as_ref().and_then(|url| url.path_segments()?.rfind(|part| !part.is_empty()).map(str::to_owned));
            let name = name.or(url.and_then(|url| url.host_str().map(str::to_owned))).unwrap_or_default();
            let bytes = percent(&name);
            String::from_utf8(bytes).unwrap_or(name)
        }
        Source::File(path) => last(path).unwrap_or_else(|| path.to_string_lossy().into_owned()),
        Source::Copied => "Copied image".into(),
    }
}

/// `%D0%B9` as bytes. Anything else stays as it is.
fn percent(text: &str) -> Vec<u8> {
    let mut out = vec![];
    let mut rest = text.as_bytes();
    while let Some((first, tail)) = rest.split_first() {
        let pair = tail.get(..2).filter(|pair| *first == b'%' && pair.iter().all(u8::is_ascii_hexdigit));
        let byte = pair.and_then(|pair| std::str::from_utf8(pair).ok()).and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match byte {
            Some(byte) => {
                out.push(byte);
                rest = tail.get(2..).unwrap_or_default();
            }
            None => {
                out.push(*first);
                rest = tail;
            }
        }
    }
    out
}

async fn bytes(ctx: &ExtensionContext, source: &Source) -> Result<Vec<u8>, String> {
    match source {
        Source::Web(address) => {
            let reply = Request::get(address).header("Accept", "image/*,*/*;q=0.5").limit(LIMIT).timeout(25).follow().allow_http().send().await?.success()?;
            let kind = reply.header("content-type").unwrap_or_default().to_ascii_lowercase();
            if kind.starts_with("text/") {
                return Err("This address leads to a web page, not to an image".into());
            }
            Ok(reply.body)
        }
        Source::File(path) => {
            let about = tokio::fs::metadata(path).await.map_err(|_| "This file was not found")?;
            if !about.is_file() {
                return Err("This is a folder, not an image".into());
            }
            if about.len() > LIMIT as u64 {
                return Err("This file is larger than 64 MB".into());
            }
            tokio::fs::read(path).await.map_err(|_| "This file could not be read".into())
        }
        Source::Copied => {
            let none = "Copy an image, its address or its file first, or enter an address as the argument";
            let picture = ctx.host("host.clipboard.read", json!({"format": "image"})).await.map_err(|_| none)?;
            let data = picture.as_str().or_else(|| picture["data"].as_str()).unwrap_or_default();
            let data = data.rsplit(',').next().unwrap_or_default();
            let bytes = base64::engine::general_purpose::STANDARD.decode(data).unwrap_or_default();
            if bytes.is_empty() { Err(none.into()) } else { Ok(bytes) }
        }
    }
}

async fn load(ctx: &ExtensionContext, state: &mut Value) {
    let given = ui::text(state, "given").to_owned();
    let result = async {
        let source = find(ctx, &given).await?;
        let bytes = bytes(ctx, &source).await?;
        let facts = shared::compute(move || reader::read(&bytes)).await??;
        Ok::<_, String>((source, facts))
    };
    match result.await {
        Ok((source, facts)) => {
            let link = if let Source::Web(address) = &source { address.as_str() } else { "" };
            state["name"] = json!(file_name(&source));
            state["link"] = json!(link);
            state["facts"] = serde_json::to_value(facts).unwrap_or_default();
            state["error"] = Value::Null;
        }
        Err(reason) => {
            state["facts"] = Value::Null;
            state["error"] = json!(reason);
        }
    }
}

/// Everything that was found as JSON, in the order of the file.
fn raw(name: &str, facts: &Facts) -> String {
    let mut all = Entries::default();
    all.set("File Name".into(), Val::Str(name.to_owned()));
    for (section, rows) in &facts.sections {
        let mut own = Entries::default();
        for (name, value) in rows {
            own.set(name.clone(), Val::Str(value.clone()));
        }
        all.set(section.clone(), Val::Map(own.rows));
    }
    ordered::to_json(&Val::Map(all.rows))
}

fn draw(state: &mut Value) -> Value {
    let mut view = View::default();
    let facts: Option<Facts> = serde_json::from_value(state["facts"].clone()).ok();
    let name = ui::text(state, "name").to_owned();
    let Some(facts) = facts else {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let empty = ui::empty("List.EmptyView", "No image data", ui::text(state, "error"), &[refresh]);
        let root = ui::node("List", json!({"navigationTitle": TITLE}), vec![empty]);
        return shared::finish(view, state, TITLE, root);
    };
    let whole = state["raw"] == true;
    let mut props = json!({"navigationTitle": if whole { "Raw Tags" } else { TITLE }});
    let mut ids = vec![view.action("Copy JSON", "copy", Value::Null)];
    let json = raw(&name, &facts);
    if whole {
        props["backActionId"] = json!(view.callback("back", Value::Null));
        props["markdown"] = json!(shared::fence(shared::head(&json, 200_000), "json"));
        props["actionIds"] = json!(ids);
        let root = ui::node("Detail", props, vec![]);
        return shared::finish(view, state, "Raw Tags", root);
    }
    ids.push(view.action("View Raw Tags", "raw", Value::Null));
    let mut parts = vec![];
    if !facts.preview.is_empty() {
        parts.push(format!("![{}]({})", ui::escape_markdown(&name), facts.preview));
    }
    if let Some((latitude, longitude)) = facts.place {
        let maps = [
            ("Google Maps", format!("https://www.google.com/maps/search/?api=1&query={latitude},{longitude}")),
            ("OpenStreetMap", format!("https://www.openstreetmap.org/?mlat={latitude}&mlon={longitude}#map=17/{latitude}/{longitude}")),
            ("Bing Maps", format!("https://www.bing.com/maps?cp={latitude}~{longitude}&lvl=17")),
        ];
        let links: Vec<String> = maps.iter().map(|(name, link)| format!("[{name}]({link})")).collect();
        parts.push(format!("## Where it was taken\n\n{latitude}, {longitude}\n\n{}", links.join(" · ")));
        ids.extend(maps.iter().map(|(name, link)| view.action(&format!("Open in {name}"), "open", link.as_str())));
    }
    if facts.sections.len() < 2 {
        parts.push("This image holds no metadata besides its size and format.".into());
    }
    let link = ui::text(state, "link").to_owned();
    if !link.is_empty() {
        ids.push(view.action("Open Image in Browser", "open", link));
    }
    ids.push(view.action("Refresh", "refresh", Value::Null));
    shared::shortcut(&mut view, &["cmd"], "r");
    let label = |title: &str, text: &str| shared::label("Detail", title, text);
    let mut rows = vec![label("Name", &shared::glimpse(&name, 200))];
    for (section, values) in &facts.sections {
        rows.push(ui::node("Detail.Metadata.Separator", json!({}), vec![]));
        rows.push(label(section, ""));
        rows.extend(values.iter().map(|(name, value)| label(name, &shared::glimpse(value, 300))));
    }
    props["markdown"] = json!(parts.join("\n\n"));
    props["actionIds"] = json!(ids);
    let mut root = ui::node("Detail", props, vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    shared::finish(view, state, TITLE, root)
}

async fn from_browser(ctx: &ExtensionContext) -> CoreResult {
    let address = tab::current().await?;
    if !matches!(source(&address), Some(Source::Web(_))) {
        return Err("The active tab does not show a web address".into());
    }
    let call = json!({"commandName": VIEWER, "launchContext": {"url": address}});
    ctx.host("host.window.launchCommand", call).await?;
    Ok(sdk::unchanged())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command != VIEWER {
        return if op == RUN { from_browser(ctx).await } else { Ok(sdk::unchanged()) };
    }
    match op {
        RUN => {
            let given = [&payload["launchContext"]["url"], &payload["argumentValues"]["url"]];
            let given = given.iter().find_map(|value| value.as_str().filter(|text| !text.trim().is_empty()));
            *state = json!({"given": given.unwrap_or_default()});
            load(ctx, state).await;
        }
        REFRESH => load(ctx, state).await,
        ACTION => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            match verb.as_str() {
                "refresh" => load(ctx, state).await,
                "raw" => state["raw"] = json!(true),
                "back" => state["raw"] = json!(false),
                "open" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
                "copy" => {
                    let facts: Facts = serde_json::from_value(state["facts"].clone()).map_err(|_| "There is nothing to copy yet")?;
                    return ui::copy_text(ctx, &raw(ui::text(state, "name"), &facts), "Copied to the clipboard").await;
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_paths_are_told_apart() {
        let kind = |text: &str| match source(text) {
            Some(Source::Web(address)) => format!("web {address}"),
            Some(Source::File(_)) => "file".into(),
            Some(Source::Copied) => "copied".into(),
            None => "none".into(),
        };
        let (path, address) = if cfg!(windows) { ("\"C:\\a b.jpg\"", "file:///C:/a%20b.jpg") } else { ("/a b.jpg", "file:///a%20b.jpg") };
        assert_eq!([" https://a.b/c.jpg\n", "HTTP://a.b", path, address, "photo.jpg", "", "привет", "https://"].map(kind), [
            "web https://a.b/c.jpg", "web http://a.b/", "file", "file", "none", "none", "none", "none"
        ]);
    }

    #[test]
    fn names_are_readable() {
        let name = |address: &str| file_name(&Source::Web(address.into()));
        assert_eq!([name("https://a.b/x/%D0%B9.jpg?q=1"), name("https://a.b/"), name("https://a.b/%zz%"), name("https://a.b/%ff")], ["й.jpg", "a.b", "%zz%", "%ff"]);
    }
}
