//! HTTP MIME Types: looks up types by name, file extension or description. The list is `mime-db`,
//! which most web servers use; the short descriptions are written for this extension.
use crate::kit::{self, Listing, Next, Panel, Shelf, Source};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Mutex};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "settings";
const LIST: Source = Source { url: "https://cdn.jsdelivr.net/npm/mime-db@1/db.json", file: "mime-db.json", hours: 30 * 24, limit: 4 * 1024 * 1024 };
const ORDER: [&str; 6] = ["application", "text", "audio", "image", "video", "font"];

/// Extensions in common use that `mime-db` does not have.
const EXTRA: [(&str, &[&str]); 14] = [
    ("application/json", &["topojson"]),
    ("application/octet-stream", &["safariextz"]),
    ("application/x-bb-appworld", &["bbaw"]),
    ("application/x-cdf", &["cda"]),
    ("application/x-opera-extension", &["oex"]),
    ("audio/mp4", &["f4a", "f4b"]),
    ("audio/opus", &["opus"]),
    ("image/avis", &["avis"]),
    ("image/heics", &["heics"]),
    ("image/heifs", &["heifs"]),
    ("image/x-icon", &["cur"]),
    ("text/vcard", &["vcf"]),
    ("text/vnd.rim.location.xloc", &["xloc"]),
    ("video/mp4", &["f4p", "f4v", "m4v"]),
];

/// The types people look for most. They come first in their section.
const KNOWN: &[(&str, &str)] = &[
    ("application/epub+zip", "E-book"),
    ("application/geo+json", "Geographic data in JSON"),
    ("application/gzip", "Gzip archive"),
    ("application/java-archive", "Java archive"),
    ("application/javascript", "JavaScript, older name"),
    ("application/json", "JSON data"),
    ("application/ld+json", "Linked data in JSON"),
    ("application/manifest+json", "Web app manifest"),
    ("application/msword", "Word document, before 2007"),
    ("application/octet-stream", "Any binary data"),
    ("application/ogg", "Ogg container"),
    ("application/pdf", "PDF document"),
    ("application/rss+xml", "RSS feed"),
    ("application/atom+xml", "Atom feed"),
    ("application/rtf", "Rich text"),
    ("application/sql", "SQL script"),
    ("application/vnd.android.package-archive", "Android app"),
    ("application/vnd.ms-excel", "Excel workbook, before 2007"),
    ("application/vnd.ms-fontobject", "Embedded OpenType font"),
    ("application/vnd.ms-powerpoint", "PowerPoint presentation, before 2007"),
    ("application/vnd.oasis.opendocument.spreadsheet", "OpenDocument spreadsheet"),
    ("application/vnd.oasis.opendocument.text", "OpenDocument text"),
    ("application/vnd.openxmlformats-officedocument.presentationml.presentation", "PowerPoint presentation"),
    ("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "Excel workbook"),
    ("application/vnd.openxmlformats-officedocument.wordprocessingml.document", "Word document"),
    ("application/vnd.rar", "RAR archive"),
    ("application/wasm", "WebAssembly module"),
    ("application/x-7z-compressed", "7-Zip archive"),
    ("application/x-sh", "Shell script"),
    ("application/x-tar", "Tar archive"),
    ("application/xhtml+xml", "XHTML page"),
    ("application/xml", "XML data"),
    ("application/zip", "ZIP archive"),
    ("audio/aac", "AAC audio"),
    ("audio/midi", "MIDI music"),
    ("audio/mp4", "MPEG-4 audio"),
    ("audio/mpeg", "MP3 audio"),
    ("audio/ogg", "Ogg audio"),
    ("audio/wav", "WAV audio"),
    ("audio/webm", "WebM audio"),
    ("font/otf", "OpenType font"),
    ("font/ttf", "TrueType font"),
    ("font/woff", "Web font"),
    ("font/woff2", "Web font, version 2"),
    ("image/apng", "Animated PNG picture"),
    ("image/avif", "AVIF picture"),
    ("image/bmp", "Bitmap picture"),
    ("image/gif", "GIF picture"),
    ("image/heic", "HEIC picture"),
    ("image/jpeg", "JPEG picture"),
    ("image/png", "PNG picture"),
    ("image/svg+xml", "SVG vector picture"),
    ("image/tiff", "TIFF picture"),
    ("image/vnd.microsoft.icon", "Icon"),
    ("image/webp", "WebP picture"),
    ("text/calendar", "Calendar events"),
    ("text/css", "Style sheet"),
    ("text/csv", "Table with separated values"),
    ("text/html", "HTML page"),
    ("text/javascript", "JavaScript"),
    ("text/markdown", "Markdown text"),
    ("text/plain", "Plain text"),
    ("text/vcard", "Contact card"),
    ("video/mp2t", "MPEG transport stream"),
    ("video/mp4", "MPEG-4 video"),
    ("video/mpeg", "MPEG video"),
    ("video/ogg", "Ogg video"),
    ("video/quicktime", "QuickTime video"),
    ("video/webm", "WebM video"),
    ("video/x-msvideo", "AVI video"),
];

static TYPES: Shelf<Vec<Kind>> = Mutex::new(BTreeMap::new());

#[derive(Debug)]
struct Kind {
    name: String,
    extensions: Vec<String>,
    about: &'static str,
}

impl Kind {
    fn category(&self) -> &str {
        self.name.split('/').next().unwrap_or_default()
    }

    fn listed(&self) -> String {
        self.extensions.iter().map(|extension| format!(".{extension}")).collect::<Vec<_>>().join(" ")
    }
}

/// Types with a file extension, by category and common ones first.
fn parse(bytes: &[u8]) -> Result<Vec<Kind>, String> {
    let odd = "The list of MIME types cannot be read";
    let all: Value = serde_json::from_slice(bytes).map_err(|_| odd)?;
    let mut types: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, about) in all.as_object().into_iter().flatten().filter(|(name, _)| name.contains('/')) {
        let extensions: Vec<String> = kit::list(&about["extensions"]).iter().filter_map(Value::as_str).map(|e| ui::clean_line(e, 40)).collect();
        if !extensions.is_empty() {
            types.insert(ui::clean_line(name, 200), extensions);
        }
    }
    if types.is_empty() {
        return Err(odd.into());
    }
    for (name, more) in EXTRA {
        let known = types.entry(name.to_owned()).or_default();
        for extension in more {
            if !known.iter().any(|e| e == extension) {
                known.push((*extension).to_owned());
            }
        }
    }
    let about = |name: &str| KNOWN.iter().find(|(known, _)| *known == name).map_or("", |(_, about)| about);
    let mut kinds: Vec<Kind> = types.into_iter().map(|(name, extensions)| Kind { about: about(&name), name, extensions }).collect();
    let place = |kind: &Kind| ORDER.iter().position(|category| *category == kind.category()).unwrap_or(ORDER.len());
    kinds.sort_by(|a, b| (place(a), a.category(), a.about.is_empty(), &a.name).cmp(&(place(b), b.category(), b.about.is_empty(), &b.name)));
    Ok(kinds)
}

/// Fitting types in the order of the list; in each category an exact extension comes first.
fn find<'a>(kinds: &'a [Kind], search: &str) -> Vec<&'a Kind> {
    let wanted = search.trim().trim_start_matches('.').to_lowercase();
    let exact = |kind: &Kind| !wanted.is_empty() && kind.extensions.contains(&wanted);
    let fitting = kinds.iter().filter(|kind| exact(kind) || kit::matches(search, &format!("{} {} {}", kind.name, kind.listed(), kind.about)));
    let mut found: Vec<&Kind> = vec![];
    for kind in fitting {
        let group = found.iter().position(|other| other.category() == kind.category()).unwrap_or(found.len());
        let place = found[group..].iter().position(|other| other.category() != kind.category() || (exact(kind) && !exact(other)));
        found.insert(place.map_or(found.len(), |place| group + place), kind);
    }
    found
}

fn row(view: &mut View, kind: &Kind, detail: bool) -> Value {
    let toggle = if detail { "Hide Details" } else { "Show Details" };
    let actions = vec![view.act("Copy to Clipboard", "copy", kind.name.clone()), view.act(toggle, "details", !detail)];
    view.shortcut(&actions[1], "d", true);
    let extensions = kind.listed();
    let (subtitle, about) = if detail { ("", None) } else { (extensions.as_str(), Some(kind.about)) };
    let mut row = kit::with_icon(ui::list_item(&kind.name, &kind.name, subtitle, about, actions), "raycast-dot");
    if detail {
        let about = if kind.about.is_empty() { "-" } else { kind.about };
        let lines = vec![kit::label("MIME", &kind.name), kit::label("Description", about), kit::label("Extensions", &extensions)];
        row["children"] = json!([kit::beside("", lines)]);
    }
    row
}

async fn show(ctx: &ExtensionContext, state: &mut Value, again: bool) -> CoreResult {
    let (mut view, mut rows, mut trouble, mut note, mut more) = (View::default(), vec![], None, None, false);
    let detail = state["detail"] == true;
    match kit::load(ctx, &TYPES, LIST, again, parse).await {
        Err(reason) => trouble = Some(reason),
        Ok((kinds, remark)) => {
            note = remark;
            let (found, limit) = (find(&kinds, kit::search(state)), kit::limit(state));
            more = found.len() > limit;
            rows = found.into_iter().take(limit).map(|kind| (kind.category().to_owned(), row(&mut view, kind, detail))).collect();
        }
    }
    let listing = Listing {
        title: "MIME Types",
        hint: "Search a type, a file extension or a description",
        rows: kit::sections(rows),
        empty: match &trouble {
            Some(reason) => ("The List Cannot Be Loaded", reason),
            None => ("No Results", "Try another name or file extension."),
        },
        detail,
        more,
        ..Default::default()
    };
    let reply = kit::finish(view, state, listing);
    Ok(note.into_iter().fold(reply, |reply, note| kit::with_notice(reply, &note, false)))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match kit::begin(ctx, op, payload, state).await {
        Next::Done(result) => result,
        Next::Draw(again) => {
            if op == "extension:run-command" {
                state["detail"] = json!(sdk::read_store(ctx, STORE).await.unwrap_or_default()["detail"] == true);
            }
            show(ctx, state, again).await
        }
        Next::Act(_, detail) => {
            state["detail"] = detail.clone();
            let saved = sdk::update_store(ctx, STORE, move |store| {
                *store = json!({"detail": detail});
                Ok(())
            });
            let saved = saved.await;
            let reply = show(ctx, state, false).await?;
            Ok(if saved.is_ok() { reply } else { kit::with_notice(reply, "This choice could not be saved for the next time", false) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds() -> Vec<Kind> {
        let all = json!({
            "model/obj": {"extensions": ["obj"]}, "application/aardvark": {"extensions": ["zipper"]}, "application/zip": {"extensions": ["zip"]},
            "application/json": {"extensions": ["json", "map"]}, "text/html": {"extensions": ["html", "htm"]}, "text/none": {"source": "iana"},
            "application/x-other-zip": {"extensions": ["zip"]}, "odd": {"extensions": ["x"]}, "text/odd": 5,
        });
        parse(all.to_string().as_bytes()).unwrap()
    }

    fn names(search: &str) -> Vec<String> {
        find(&kinds(), search).iter().map(|kind| kind.name.clone()).collect()
    }

    #[test]
    fn common_types_and_exact_extensions_come_first() {
        let all = names("");
        assert!(all[..3].iter().all(|name| ["application/json", "application/octet-stream", "application/zip"].contains(&name.as_str())), "{all:?}");
        assert_eq!(all.last().unwrap(), "model/obj");
        assert_eq!(names(".zip"), ["application/zip", "application/x-other-zip", "application/aardvark"]);
        assert_eq!(names("HTML page"), ["text/html"]);
        assert_eq!(names("topojson"), ["application/json"]);
        assert!(names("нет такого").is_empty());
    }

    #[test]
    fn odd_lists_are_refused() {
        for bad in ["", "{}", "[]", "{\"a/b\": {}}", "<html>"] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
