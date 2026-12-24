//! Create Barcode: shows a typed value in every symbology that can hold it, and exports it.
use crate::{barcode::{Barcode, Symbology, SYMBOLOGIES}, picture, shared::{self, ACT, RUN, SEARCH}};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "choices";
const AUTO: &str = "auto";
/// Heights of the preview in pixels. The app shows pictures up to 320 high.
const HEIGHTS: [u64; 5] = [120, 160, 200, 250, 320];
const DEFAULT_HEIGHT: u64 = 200;
/// The app shrinks a wider picture, which blurs thin bars.
const PREVIEW_WIDTH: usize = 640;

fn symbology(id: &str) -> Option<&'static Symbology> {
    SYMBOLOGIES.iter().find(|s| s.id == id)
}

fn preview(code: &Barcode, height: u64) -> Result<String, String> {
    let height = usize::try_from(height).unwrap_or(200);
    let widest = PREVIEW_WIDTH / code.layout().width.max(1);
    let scale = height.div_ceil(100).min(widest).max(1);
    let png = picture::barcode(code, scale, height / scale)?;
    Ok(picture::markdown("Barcode", &png))
}

fn fact(title: &str, text: &str) -> Value {
    ui::node("List.Item.Detail.Metadata.Label", json!({"title": title, "text": text}), vec![])
}

fn row(view: &mut View, state: &Value, kind: &Symbology, code: &Barcode, common: &[String]) -> Result<Value, String> {
    let height = state["height"].as_u64().unwrap_or(DEFAULT_HEIGHT);
    let mut actions: Vec<String> = [
        ("Copy PNG", "copy-png"),
        ("Copy SVG Source", "copy-svg"),
        ("Copy Code", "copy-code"),
        ("Save PNG", "save-png"),
        ("Save SVG", "save-svg"),
    ]
    .map(|(title, verb)| view.action(title, verb, kind.id))
    .into();
    actions.extend_from_slice(common);

    let mut facts = vec![fact("Code", &code.code), fact("Type", kind.label)];
    facts.extend(code.facts.iter().map(|(title, text)| fact(title, text)));
    facts.push(fact("Modules", &code.modules.len().to_string()));
    facts.push(fact("Preview height", &format!("{height} px")));
    facts.extend(code.notice.iter().map(|text| fact("Changed", text)));
    facts.extend(code.warning.iter().map(|text| fact("Warning", text)));

    let mut detail = ui::node("List.Item.Detail", json!({"markdown": preview(code, height)?}), vec![]);
    detail["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), facts);
    let note = code.warning.as_ref().map(|_| "Check digit corrected").or(code.notice.as_deref());
    let mut row = ui::list_item(kind.id, kind.label, "", note, actions);
    row["children"] = json!([detail]);
    Ok(row)
}

fn draw(state: &mut Value) -> CoreResult {
    let text = ui::text(state, "text").to_owned();
    let chosen = symbology(ui::text(state, "kind"));
    let mut view = View::default();
    let mut common = vec![view.action("Zoom In", "zoom", 1), view.action("Zoom Out", "zoom", -1)];
    if state["saved"].is_string() {
        common.push(view.action("Show Saved File", "reveal", Value::Null));
    }
    let shown = || SYMBOLOGIES.iter().filter(|s| chosen.is_none_or(|c| c.id == s.id));
    let mut rows = vec![];
    // The last symbology accepts the most, so its reason is the most useful one.
    let mut refused = None;
    for kind in shown().filter(|_| !text.trim().is_empty()) {
        match (kind.encode)(&text) {
            Ok(code) => rows.push(row(&mut view, state, kind, &code, &common)?),
            Err(reason) => refused = Some(reason),
        }
    }
    let found = !rows.is_empty();
    if !found {
        let (title, hint) = match &refused {
            Some(refused) => (refused.reason.as_str(), refused.hint),
            None => ("Type a value", "Every barcode type that can hold it appears here"),
        };
        rows.push(ui::empty("List.EmptyView", title, hint, &[]));
    }
    let options = std::iter::once((AUTO, "All matching types")).chain(SYMBOLOGIES.iter().map(|s| (s.id, s.label)));
    let menu = view.dropdown("Barcode type", chosen.map_or(AUTO, |s| s.id), "kind", options);
    let root = ui::node(
        "List",
        json!({
            "searchText": text,
            "searchBarPlaceholder": chosen.map_or("Type a value for a barcode", |s| s.placeholder),
            "filtering": false,
            "__hasServerSearch": true,
            "isShowingDetail": found,
            "searchBarAccessory": menu,
        }),
        rows,
    );
    Ok(view.finish(state, "Create Barcode", root))
}

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn svg(code: &Barcode) -> String {
    let layout = code.layout();
    let (width, height) = (layout.width, picture::HEIGHT);
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" viewBox=\"0 0 {width} {height}\">\n\
         <rect width=\"{width}\" height=\"{height}\" fill=\"#fff\"/>\n<g shape-rendering=\"crispEdges\">\n",
        width * 2,
        height * 2,
    );
    for bar in &layout.bars {
        let tall = picture::BAR_HEIGHT + if bar.guard { 5 } else { 0 };
        out.push_str(&format!("<rect x=\"{}\" y=\"2\" width=\"{}\" height=\"{tall}\"/>\n", bar.x, bar.width));
    }
    out.push_str("</g>\n<g font-family=\"monospace\" font-size=\"10\" text-anchor=\"middle\">\n");
    for (text, centre) in &layout.texts {
        out.push_str(&format!("<text x=\"{centre}\" y=\"{}\" xml:space=\"preserve\">{}</text>\n", height - 2, escape_xml(text)));
    }
    out.push_str("</g>\n</svg>\n");
    out
}

/// A file name for any code. Codes that lose a character to the file system get a number that
/// tells them apart.
fn file_name(kind: &Symbology, code: &str) -> String {
    let safe: String = code.chars().take(32).map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '-' }).collect();
    let mut name = format!("{}_{safe}", kind.id.to_uppercase());
    if safe != code {
        let hash = code.bytes().fold(0x811c_9dc5_u32, |hash, b| (hash ^ u32::from(b)).wrapping_mul(0x0100_0193));
        name.push_str(&format!("_{hash:08x}"));
    }
    name
}

fn folder(payload: &Value) -> Result<PathBuf, String> {
    let chosen = shared::preference(payload, "savePath");
    if chosen.is_empty() {
        return dirs::download_dir().ok_or_else(|| "Your Downloads folder was not found. Choose a Save Folder in the extension settings.".into());
    }
    let path = PathBuf::from(chosen);
    if !path.is_absolute() {
        return Err("The Save Folder in the extension settings must be a full path".into());
    }
    Ok(path)
}

/// Writes a new file and never replaces an existing one.
fn save(folder: &Path, name: &str, ending: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    use std::io::{ErrorKind, Write};
    let failed = |_| "The file could not be saved in that folder".to_owned();
    std::fs::create_dir_all(folder).map_err(|_| "The save folder cannot be used")?;
    let mut temp = tempfile::NamedTempFile::new_in(folder).map_err(failed)?;
    temp.write_all(bytes).map_err(failed)?;
    for number in 1..1000 {
        let suffix = if number == 1 { String::new() } else { format!("-{number}") };
        let path = folder.join(format!("{name}{suffix}.{ending}"));
        match temp.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => temp = error.file,
            Err(error) => return Err(failed(error.error)),
        }
    }
    Err("There are too many files with this name in that folder".into())
}

/// Remembers a choice for the next time. Losing it is not worth an error.
async fn remember(ctx: &ExtensionContext, name: &'static str, value: Value) {
    let _ = sdk::update_store(ctx, STORE, move |store| {
        store[name] = value;
        Ok(())
    })
    .await;
}

fn png(payload: &Value, code: &Barcode) -> Result<Vec<u8>, String> {
    let scale = shared::preference(payload, "pngScale").parse().ok().filter(|n| (1..=16).contains(n));
    picture::barcode(code, scale.unwrap_or(4), picture::HEIGHT)
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else {
        return draw(state);
    };
    match verb.as_str() {
        "kind" => {
            let kind = symbology(ui::text(&payload["formValues"], "value")).map_or(AUTO, |s| s.id);
            state["kind"] = json!(kind);
            remember(ctx, "kind", json!(kind)).await;
            return draw(state);
        }
        "zoom" => {
            let now = state["height"].as_u64().unwrap_or(DEFAULT_HEIGHT);
            let place = HEIGHTS.iter().position(|h| *h == now).unwrap_or(2);
            let next = if data == 1 { place + 1 } else { place.saturating_sub(1) };
            state["height"] = json!(HEIGHTS[next.min(HEIGHTS.len() - 1)]);
            remember(ctx, "height", state["height"].clone()).await;
            return draw(state);
        }
        "reveal" => {
            let reply = ctx.host("host.shell.reveal", json!({"path": state["saved"]})).await?;
            ui::checked(reply, "Tezbar could not show that file")?;
            return Ok(sdk::unchanged());
        }
        _ => {}
    }
    let kind = symbology(data.as_str().unwrap_or_default()).ok_or("Choose a barcode first")?;
    let code = (kind.encode)(ui::text(state, "text")).map_err(|refused| refused.reason)?;
    match verb.as_str() {
        "copy-code" => ui::copy_text(ctx, &code.code, "Code copied").await,
        "copy-svg" => ui::copy_text(ctx, &svg(&code), "SVG source copied").await,
        "copy-png" => {
            shared::copy_picture(ctx, png(payload, &code)?).await?;
            Ok(ui::hud("Picture copied"))
        }
        "save-png" | "save-svg" => {
            let (ending, bytes) = if verb == "save-png" { ("png", png(payload, &code)?) } else { ("svg", svg(&code).into_bytes()) };
            let (folder, name) = (folder(payload)?, file_name(kind, &code.code));
            let path = tokio::task::spawn_blocking(move || save(&folder, &name, ending, &bytes))
                .await
                .map_err(|_| "Saving was interrupted")??;
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            state["saved"] = json!(path);
            Ok(shared::with_notice(draw(state)?, &format!("Saved {name}"), true))
        }
        _ => draw(state),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            let height = saved["height"].as_u64().filter(|h| HEIGHTS.contains(h));
            let kind = symbology(ui::text(&saved, "kind")).map_or(AUTO, |s| s.id);
            *state = json!({
                "text": ui::bounded(ui::text(payload, "searchText"), 1000),
                "kind": kind,
                "height": height.unwrap_or(DEFAULT_HEIGHT),
            });
            draw(state)
        }
        SEARCH => {
            state["text"] = json!(ui::bounded(ui::text(payload, "searchText"), 1000));
            draw(state)
        }
        ACT => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(id: &str, text: &str) -> (&'static Symbology, Barcode) {
        let kind = symbology(id).unwrap();
        let code = (kind.encode)(text).map_err(|r| r.reason).unwrap();
        (kind, code)
    }

    #[test]
    fn file_names_are_safe_and_differ() {
        let (kind, _) = encode("code128", "x");
        assert_eq!(file_name(kind, "ABC-123"), "CODE128_ABC-123");
        let (a, b) = (file_name(kind, "a/b"), file_name(kind, "a:b"));
        assert!(a.starts_with("CODE128_a-b_") && a != b, "{a} {b}");
        assert!(file_name(kind, &"y".repeat(80)).len() < 60);
    }

    #[test]
    fn saving_keeps_earlier_files() {
        let folder = tempfile::tempdir().unwrap();
        let first = save(folder.path(), "a", "svg", b"1").unwrap();
        let second = save(folder.path(), "a", "svg", b"2").unwrap();
        assert_eq!(second.file_name().unwrap(), "a-2.svg");
        assert_eq!((std::fs::read(first).unwrap(), std::fs::read(second).unwrap()), (b"1".to_vec(), b"2".to_vec()));
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    #[test]
    fn pictures_and_svg_agree_with_the_modules() {
        let (_, code) = encode("code128", "A<&\"");
        let text = svg(&code);
        assert!(text.contains("A&lt;&amp;&quot;"), "{text}");
        assert_eq!(text.matches("y=\"2\"").count(), code.layout().bars.len());
        let rows = picture::tests::decode(&picture::barcode(&code, 3, picture::HEIGHT).unwrap());
        assert_eq!((rows.len(), rows[0].len()), (picture::HEIGHT * 3, code.layout().width * 3));
        let left = code.layout().bars[0].x;
        let read: Vec<bool> = (0..code.modules.len()).map(|n| rows[30][(left + n) * 3 + 1] == 1).collect();
        assert_eq!(read, code.modules);
    }

    #[test]
    fn the_longest_code_still_has_a_preview() {
        let (_, code) = encode("code128", &"x".repeat(80));
        for height in HEIGHTS {
            assert!(preview(&code, height).unwrap().starts_with("![Barcode](data:image/png;base64,"));
        }
    }
}
