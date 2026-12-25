//! Quick LaTeX: draws a formula with the CodeCogs service while it is typed and copies it as a file.
use crate::shared::{self, ACTION, REFRESH, RUN, SEARCH};
use base64::Engine;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::{Reply, Request}};

const SERVICE: &str = "https://latex.codecogs.com/";
/// Shown while nothing is typed.
const EXAMPLE: &str = "LaTeX";
/// The formula travels in an address.
const LONGEST: usize = 2000;
/// A pasted file has to stay on disk for a while.
const KEPT: usize = 30;

/// File type, name in the menu and how such a file begins. The service has stopped making EMF.
const TYPES: &[(&str, &str, &[u8])] = &[
    ("png", "Copy as PNG", b"\x89PNG"),
    ("gif", "Copy as GIF", b"GIF8"),
    ("svg", "Copy as SVG", b"<"),
    ("pdf", "Copy as PDF", b"%PDF"),
];

fn formula(state: &Value) -> String {
    let typed = ui::text(state, "latex").trim();
    if typed.is_empty() { EXAMPLE.to_owned() } else { typed.to_owned() }
}

async fn ask(kind: &str, latex: &str) -> Result<Reply, String> {
    if latex.len() > LONGEST {
        return Err(format!("This formula is too long. The limit is {LONGEST} bytes."));
    }
    let request = Request::get(format!("{SERVICE}{kind}.image?{}", sdk::encode_component(latex)));
    let reply = request.follow().send().await?.success()?;
    let start = TYPES.iter().find(|(name, ..)| *name == kind).map(|(.., start)| *start).unwrap_or_default();
    let real = reply.body.starts_with(start) && (kind != "svg" || root(&reply.text()).is_some());
    if real { Ok(reply) } else { Err("The service did not return a picture. Check the formula.".into()) }
}

/// The byte range of the `<svg …>` tag.
fn root(svg: &str) -> Option<std::ops::Range<usize>> {
    shared::rx!(r#"<svg\b(?:[^>"']|"[^"]*"|'[^']*')*>"#).find(svg).map(|found| found.range())
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let all = shared::rx!(r#"\s([\w:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).captures_iter(tag);
    all.into_iter().find(|found| &found[1] == name).and_then(|found| Some(found.get(2).or(found.get(3))?.as_str().to_owned()))
}

/// Puts the formula on a white sheet, because its strokes are black in every theme.
fn sheet(svg: &str) -> Option<String> {
    let tag = root(svg)?;
    let size: Vec<f64> = attribute(&svg[tag.clone()], "viewBox")?.split_whitespace().filter_map(|n| n.parse().ok()).collect();
    let [_, _, width, height] = size[..] else { return None };
    if !(width > 0.0 && height > 0.0 && width < 1e6 && height < 1e6) {
        return None;
    }
    let (w, h) = (width + 24.0, height + 24.0);
    let scale = (600.0 / w).min(280.0 / h).min(3.0);
    Some(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{:.0}\" height=\"{:.0}\" viewBox=\"-12 -12 {w} {h}\">\
         <rect x=\"-12\" y=\"-12\" width=\"{w}\" height=\"{h}\" rx=\"4\" fill=\"#fff\"/>{}</svg>",
        w * scale,
        h * scale,
        &svg[tag.start..],
    ))
}

/// Sets the size the settings ask for on the outer tag. An empty setting changes nothing.
fn resized(svg: &str, wanted: &[(&str, &str)]) -> Result<String, String> {
    let range = root(svg).ok_or("The service did not return a picture")?;
    let mut tag = svg[range.clone()].to_owned();
    let attributes = shared::rx!(r#"\s([\w:-]+)\s*=\s*(?:"[^"]*"|'[^']*')"#);
    for (name, value) in wanted.iter().map(|(name, value)| (*name, value.trim())).filter(|(_, value)| !value.is_empty()) {
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '-' | '%' | ',');
        if value.len() > 60 || !value.chars().all(plain) {
            return Err(format!("The SVG {name} in the extension settings is not valid"));
        }
        let pair = format!(" {name}=\"{value}\"");
        let old = attributes.captures_iter(&tag).find(|found| &found[1] == name);
        let place = old.and_then(|found| Some(found.get(0)?.range())).unwrap_or(4..4);
        tag.replace_range(place, &pair);
    }
    Ok(format!("{tag}{}", &svg[range.end..]))
}

/// Writes the file and forgets the oldest ones.
fn keep(folder: &Path, kind: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let mut old: Vec<_> = std::fs::read_dir(folder)?
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("latex-"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    old.sort();
    for (_, path) in old.iter().take(old.len().saturating_sub(KEPT - 1)) {
        let _ = std::fs::remove_file(path);
    }
    let path = folder.join(format!("latex-{}.{kind}", chrono::Utc::now().format("%Y%m%d-%H%M%S%3f")));
    std::fs::write(&path, bytes)?;
    Ok(path)
}

async fn copy(ctx: &ExtensionContext, kind: &str, payload: &Value, state: &Value) -> CoreResult {
    let background = shared::setting(payload, "background").trim();
    let background = if background.is_empty() { "transparent" } else { background };
    if background.len() > 40 || !background.chars().all(|c| c.is_ascii_alphanumeric() || c == '#') {
        return Err("The Background Color in the extension settings is not valid. Use a name such as white, or transparent.".into());
    }
    let reply = ask(kind, &format!("\\dpi{{512}}\\bg{{{background}}}{}", formula(state))).await?;
    let bytes = if kind == "svg" {
        let setting = |name| shared::setting(payload, name);
        let size = [("width", setting("svgWidth")), ("height", setting("svgHeight")), ("viewBox", setting("svgViewbox"))];
        resized(&reply.text(), &size)?.into_bytes()
    } else {
        reply.body
    };
    let (folder, kind) = (ctx.paths.data_dir.join("download"), kind.to_owned());
    let path = tokio::task::spawn_blocking(move || keep(&folder, &kind, &bytes))
        .await
        .map_err(|_| "The file could not be saved")?
        .map_err(|_| "The file could not be saved")?;
    let done = ctx.host("host.clipboard.writeFiles", json!({"paths": [path.to_string_lossy()]})).await?;
    ui::checked(done, "Tezbar could not copy the file")?;
    Ok(ui::hud("Copied to clipboard"))
}

async fn draw(state: &mut Value) -> Value {
    let latex = formula(state);
    let shown = ask("svg", &latex).await.and_then(|reply| sheet(&reply.text()).ok_or("The picture could not be read".into()));
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let child = match shown {
        Ok(svg) => {
            let mut ids: Vec<String> = TYPES.iter().map(|(kind, title, _)| view.action(title, "copy", *kind)).collect();
            ids.push(refresh);
            let picture = base64::engine::general_purpose::STANDARD.encode(svg);
            let mut row = ui::list_item("formula", &ui::clean_line(&latex, 300), "", None, ids);
            row["children"] = json!([ui::node(
                "List.Item.Detail",
                json!({"markdown": format!("![Formula](data:image/svg+xml;base64,{picture})")}),
                vec![],
            )]);
            row
        }
        Err(reason) => ui::empty("List.EmptyView", "The formula could not be drawn", &reason, &[refresh]),
    };
    let props = json!({
        "searchBarPlaceholder": "Type LaTeX, such as \\frac{a}{b}",
        "searchText": ui::text(state, "latex"),
        "filtering": false,
        "__hasServerSearch": true,
        "isShowingDetail": true,
    });
    shared::finish(view, state, "Quick LaTeX", ui::node("List", props, vec![child]))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            let given = [&payload["argumentValues"]["latex"], &payload["searchText"]];
            let given = given.iter().filter_map(|text| text.as_str()).find(|text| !text.is_empty()).unwrap_or_default();
            *state = json!({"latex": given});
            Ok(draw(state).await)
        }
        SEARCH => {
            state["latex"] = json!(ui::text(payload, "searchText"));
            Ok(draw(state).await)
        }
        REFRESH => Ok(draw(state).await),
        ACTION => match ui::route(state, payload) {
            Some((verb, kind)) if verb == "copy" => copy(ctx, kind.as_str().unwrap_or_default(), payload, state).await,
            _ => Ok(draw(state).await),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SVG: &str = "<?xml version='1.0'?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" aria-label=\"a > b\" viewBox='0 0 20 10' width=\"20\" height=\"10\"><path d=\"M0 0\"/></svg>";

    #[test]
    fn a_formula_is_put_on_a_white_sheet() {
        let sheet = sheet(SVG).unwrap();
        assert!(sheet.contains("viewBox=\"-12 -12 44 34\"") && sheet.contains("width=\"132\" height=\"102\"") && !sheet.contains("<?xml"), "{sheet}");
        for bad in ["", "<html>", "<svg viewBox=\"0 0 0 0\"></svg>", "<svg viewBox=\"0 0 NaN 1\"></svg>", "<svg></svg>"] {
            assert!(super::sheet(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_size_comes_from_the_settings() {
        let out = resized(SVG, &[("width", "500"), ("height", " "), ("viewBox", "0 0 50 50")]).unwrap();
        assert!(out.contains("aria-label=\"a > b\" viewBox=\"0 0 50 50\" width=\"500\" height=\"10\"><path"), "{out}");
        assert!(resized("<svg><g/></svg>", &[("width", "5")]).unwrap().starts_with("<svg width=\"5\"><g/>"));
        assert!(resized(SVG, &[("width", "5\" onload=\"x")]).is_err());
    }

    #[test]
    fn old_files_are_forgotten() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("mine.txt"), "x").unwrap();
        for _ in 0..KEPT + 5 {
            keep(folder.path(), "png", b"x").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let names: Vec<_> = std::fs::read_dir(folder.path()).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        assert_eq!((names.len(), names.contains(&"mine.txt".to_owned())), (KEPT + 1, true));
    }
}
