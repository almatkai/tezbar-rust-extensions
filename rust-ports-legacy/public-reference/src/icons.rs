use crate::{ui, web};
use base64::{engine::general_purpose::STANDARD, Engine};
use roxmltree::{Document, Node, ParsingOptions};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{Cursor, ErrorKind, Read, Write},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tokio::sync::Semaphore;

const GSTATIC_ORIGIN: &str = "https://fonts.gstatic.com";
const RAW_CATALOG: &str = include_str!("../material-icons/reference/google-icons.raw");
const PAGE: usize = 24;
const MAX_LIMIT: usize = 120;
const MAX_CACHE: usize = 512;

pub const FAMILIES: &[(&str, &str, &str)] = &[
    ("materialicons", "Material Icons", "Filled"),
    (
        "materialiconsoutlined",
        "Material Icons Outlined",
        "Outlined",
    ),
    ("materialiconsround", "Material Icons Round", "Round"),
    ("materialiconssharp", "Material Icons Sharp", "Sharp"),
    (
        "materialiconstwotone",
        "Material Icons Two Tone",
        "Two Tone",
    ),
];

#[derive(Clone, Deserialize)]
struct RawCatalog {
    icons: Vec<IconEntry>,
}

#[derive(Clone, Deserialize)]
pub struct IconEntry {
    pub name: String,
    pub version: u32,
    pub popularity: u64,
    pub codepoint: u32,
    #[serde(default)]
    pub unsupported_families: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

fn catalog() -> Result<&'static [IconEntry], String> {
    static CATALOG: OnceLock<Result<Vec<IconEntry>, String>> = OnceLock::new();
    CATALOG
        .get_or_init(|| {
            let trimmed = RAW_CATALOG.trim_start();
            let json_body = trimmed
                .strip_prefix(")]}'")
                .map(str::trim_start)
                .unwrap_or(trimmed);
            let parsed: RawCatalog = serde_json::from_str(json_body)
                .map_err(|_| "Embedded Material Icons catalog is invalid".to_string())?;
            Ok(parsed.icons)
        })
        .as_deref()
        .map_err(Clone::clone)
}

fn svg_cache() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

fn family_meta(slug: &str) -> Option<(&'static str, &'static str, &'static str)> {
    FAMILIES.iter().copied().find(|(id, _, _)| *id == slug)
}

fn valid_icon_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn css_class(family: &str) -> &'static str {
    match family {
        "materialiconsoutlined" => "material-icons-outlined",
        "materialiconsround" => "material-icons-round",
        "materialiconssharp" => "material-icons-sharp",
        "materialiconstwotone" => "material-icons-two-tone",
        _ => "material-icons",
    }
}

pub fn filter_icons(
    family: &str,
    query: &str,
    limit: usize,
) -> Result<(Vec<&'static IconEntry>, usize), String> {
    let (_, family_display, _) = family_meta(family).ok_or("Unknown Material Icons family")?;
    let all = catalog()?;
    let q = query.trim().to_lowercase();
    let q_norm = q.replace(['-', ' '], "_");

    let mut scored: Vec<(u8, u64, &'static IconEntry)> = Vec::new();
    for icon in all {
        if icon
            .unsupported_families
            .iter()
            .any(|u| u == family_display)
        {
            continue;
        }
        if q.is_empty() {
            scored.push((0, icon.popularity, icon));
            continue;
        }
        let hex = format!("{:x}", icon.codepoint);
        let rank = if icon.name == q || icon.name == q_norm {
            0
        } else if icon.name.starts_with(&q) || icon.name.starts_with(&q_norm) {
            1
        } else if icon.name.contains(&q) || icon.name.contains(&q_norm) {
            2
        } else if icon.tags.iter().any(|t| t.to_lowercase().contains(&q))
            || icon
                .categories
                .iter()
                .any(|c| c.to_lowercase().contains(&q))
            || hex == q.trim_start_matches("0x")
        {
            3
        } else {
            continue;
        };
        scored.push((rank, icon.popularity, icon));
    }

    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.name.cmp(&b.2.name))
    });

    let total = scored.len();
    let visible = scored.into_iter().take(limit).map(|(_, _, e)| e).collect();
    Ok((visible, total))
}

fn valid_number(raw: &str) -> bool {
    raw.parse::<f64>()
        .is_ok_and(|n| n.is_finite() && n.abs() <= 16384.0)
}

fn valid_path_data(d: &str) -> bool {
    !d.is_empty()
        && d.len() <= 60_000
        && d.bytes()
            .all(|b| b.is_ascii_digit() || b"MmZzLlHhVvCcSsQqTtAaEe+-. ,\t\r\n".contains(&b))
}

fn valid_points(pts: &str) -> bool {
    !pts.is_empty()
        && pts.len() <= 16_384
        && pts
            .bytes()
            .all(|b| b.is_ascii_digit() || b"+-. ,\t\r\n".contains(&b))
}

fn emit_element(node: Node<'_, '_>, fill: &str, out: &mut String) -> Option<()> {
    let tag = node.tag_name().name();
    let node_fill = node.attribute("fill");
    let has_stroke = node
        .attribute("stroke")
        .is_some_and(|s| s != "none" && !s.is_empty());

    // Skip invisible bounding-box spacer shapes such as `<path d="M0 0h24v24H0z" fill="none"/>`.
    if node_fill == Some("none") && !has_stroke && tag != "g" {
        return Some(());
    }

    let opacity_attr = match node
        .attribute("opacity")
        .or_else(|| node.attribute("fill-opacity"))
    {
        Some(raw) => {
            let val = raw.parse::<f64>().ok()?;
            if !(0.0..=1.0).contains(&val) {
                return None;
            }
            format!(" opacity=\"{val}\"")
        }
        None => String::new(),
    };

    match tag {
        "g" => {
            for child in node.children().filter(|c| c.is_element()) {
                emit_element(child, fill, out)?;
            }
        }
        "path" => {
            let d = node.attribute("d")?;
            if !valid_path_data(d) {
                return None;
            }
            out.push_str(&format!("<path fill=\"{fill}\"{opacity_attr} d=\"{d}\"/>"));
        }
        "rect" => {
            let mut attrs = String::new();
            for key in ["x", "y", "width", "height", "rx", "ry"] {
                if let Some(v) = node.attribute(key) {
                    if !valid_number(v) {
                        return None;
                    }
                    attrs.push_str(&format!(" {key}=\"{v}\""));
                }
            }
            if !attrs.contains("width=") || !attrs.contains("height=") {
                return None;
            }
            out.push_str(&format!("<rect fill=\"{fill}\"{opacity_attr}{attrs}/>"));
        }
        "circle" => {
            let cx = node.attribute("cx").unwrap_or("0");
            let cy = node.attribute("cy").unwrap_or("0");
            let r = node.attribute("r")?;
            if !valid_number(cx) || !valid_number(cy) || !valid_number(r) {
                return None;
            }
            out.push_str(&format!(
                "<circle fill=\"{fill}\"{opacity_attr} cx=\"{cx}\" cy=\"{cy}\" r=\"{r}\"/>"
            ));
        }
        "ellipse" => {
            let cx = node.attribute("cx").unwrap_or("0");
            let cy = node.attribute("cy").unwrap_or("0");
            let rx = node.attribute("rx")?;
            let ry = node.attribute("ry")?;
            if !valid_number(cx) || !valid_number(cy) || !valid_number(rx) || !valid_number(ry) {
                return None;
            }
            out.push_str(&format!(
                "<ellipse fill=\"{fill}\"{opacity_attr} cx=\"{cx}\" cy=\"{cy}\" rx=\"{rx}\" ry=\"{ry}\"/>"
            ));
        }
        "polygon" | "polyline" => {
            let pts = node.attribute("points")?;
            if !valid_points(pts) {
                return None;
            }
            out.push_str(&format!(
                "<{tag} fill=\"{fill}\"{opacity_attr} points=\"{pts}\"/>"
            ));
        }
        "line" => {
            let mut attrs = String::new();
            for key in ["x1", "y1", "x2", "y2"] {
                let v = node.attribute(key)?;
                if !valid_number(v) {
                    return None;
                }
                attrs.push_str(&format!(" {key}=\"{v}\""));
            }
            out.push_str(&format!("<line stroke=\"{fill}\"{opacity_attr}{attrs}/>"));
        }
        _ => return None,
    }
    Some(())
}

pub fn sanitize_svg(raw: &str, fill: &str) -> Option<String> {
    if raw.len() > 65_536 {
        return None;
    }
    let doc = Document::parse_with_options(
        raw,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 512,
        },
    )
    .ok()?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return None;
    }
    let view_box = root.attribute("viewBox").unwrap_or("0 0 24 24");
    let nums: Vec<f64> = view_box
        .split_whitespace()
        .map(str::parse::<f64>)
        .collect::<Result<_, _>>()
        .ok()?;
    if nums.len() != 4
        || nums.iter().any(|n| !n.is_finite() || n.abs() > 16384.0)
        || nums[2] <= 0.0
        || nums[3] <= 0.0
    {
        return None;
    }
    let mut inner = String::new();
    for child in root.children().filter(|c| c.is_element()) {
        emit_element(child, fill, &mut inner)?;
    }
    if inner.is_empty() {
        return None;
    }
    let vb = nums
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    Some(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{vb}\">{inner}</svg>"
    ))
}

fn preview_data_uri(raw_svg: &str) -> Option<String> {
    let clean = sanitize_svg(raw_svg, "#888888")?;
    let uri = format!("data:image/svg+xml;base64,{}", STANDARD.encode(clean));
    (uri.len() <= 24 * 1024).then_some(uri)
}

async fn fetch_svg(family: &str, icon: &IconEntry) -> Result<String, String> {
    let key = format!("{family}:{}:{}", icon.name, icon.version);
    if let Ok(cache) = svg_cache().lock() {
        if let Some(hit) = cache.get(&key) {
            return Ok(hit.clone());
        }
    }
    let path = format!("/s/i/{family}/{}/v{}/24px.svg", icon.name, icon.version);
    let url = web::endpoint(GSTATIC_ORIGIN, &path)?;
    let raw = web::get_text(url, "image/svg+xml, text/plain", web::API_BODY_LIMIT).await?;
    let _ = sanitize_svg(&raw, "currentColor").ok_or("Unsupported Material Icon SVG")?;
    if let Ok(mut cache) = svg_cache().lock() {
        if cache.len() >= MAX_CACHE {
            cache.clear();
        }
        cache.insert(key, raw.clone());
    }
    Ok(raw)
}

async fn warm_previews(family: &str, icons: &[&'static IconEntry]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut missing = Vec::new();
    if let Ok(cache) = svg_cache().lock() {
        for icon in icons {
            let key = format!("{family}:{}:{}", icon.name, icon.version);
            if let Some(raw) = cache.get(&key) {
                if let Some(uri) = preview_data_uri(raw) {
                    out.insert(icon.name.clone(), uri);
                }
            } else {
                missing.push(*icon);
            }
        }
    }
    if missing.is_empty() {
        return out;
    }

    let sem = Arc::new(Semaphore::new(6));
    let mut handles = Vec::new();
    for icon in missing.into_iter().take(PAGE) {
        let sem = Arc::clone(&sem);
        let fam = family.to_owned();
        handles.push(tokio::spawn(async move {
            let Ok(_permit) = sem.acquire().await else {
                return None;
            };
            let res = tokio::time::timeout(
                std::time::Duration::from_millis(2500),
                fetch_svg(&fam, icon),
            )
            .await
            .ok()?
            .ok()?;
            preview_data_uri(&res).map(|uri| (icon.name.clone(), uri))
        }));
    }
    for handle in handles {
        if let Ok(Some((name, uri))) = handle.await {
            out.insert(name, uri);
        }
    }
    out
}

pub fn extract_png_from_zip(zip_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let reader = Cursor::new(zip_bytes);
    let mut archive =
        zip::ZipArchive::new(reader).map_err(|_| "Material Icons PNG archive is corrupt")?;

    let mut chosen: Option<usize> = None;
    for idx in 0..archive.len().min(32) {
        let entry = archive
            .by_index(idx)
            .map_err(|_| "Could not read PNG archive entry")?;
        let name = entry.name();
        if entry.is_dir() || name.contains("..") || !name.ends_with(".png") {
            continue;
        }
        if name.starts_with("2x/") {
            chosen = Some(idx);
            break;
        }
        if chosen.is_none() {
            chosen = Some(idx);
        }
    }
    let idx = chosen.ok_or("No PNG found inside Material Icons archive")?;
    let mut file = archive
        .by_index(idx)
        .map_err(|_| "Could not open PNG archive entry")?;
    if file.size() > 512 * 1024 {
        return Err("Extracted PNG exceeds size limit".into());
    }
    let mut png = Vec::with_capacity(file.size() as usize);
    file.by_ref()
        .take(512 * 1024 + 1)
        .read_to_end(&mut png)
        .map_err(|_| "Failed to read PNG bytes")?;
    if png.len() > 512 * 1024 || !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("Extracted file is not a valid PNG".into());
    }
    Ok(png)
}

fn download_dir(ctx: &ExtensionContext) -> PathBuf {
    #[cfg(feature = "fixture-network")]
    if web::uses_fixture_origin() {
        return ctx.paths.data_dir.join("downloads");
    }
    dirs::download_dir().unwrap_or_else(|| ctx.paths.data_dir.join("downloads"))
}

fn save_asset_file(
    ctx: &ExtensionContext,
    icon_name: &str,
    family: &str,
    suffix: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    if !valid_icon_name(icon_name) {
        return Err("Invalid icon filename".into());
    }
    let dir = download_dir(ctx);
    std::fs::create_dir_all(&dir).map_err(|_| "Could not create downloads directory")?;
    let stem = format!("{icon_name}-{}-{suffix}", css_class(family));
    let mut staged = tempfile::NamedTempFile::new_in(&dir)
        .map_err(|_| "Could not stage the downloaded icon file")?;
    staged
        .write_all(bytes)
        .and_then(|()| staged.as_file().sync_all())
        .map_err(|_| "Could not write downloaded icon file")?;
    for n in 1..=99 {
        let name = if n == 1 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem}-{n}.{ext}")
        };
        let candidate = dir.join(name);
        match staged.persist_noclobber(&candidate) {
            Ok(_) => return Ok(candidate),
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => staged = error.file,
            Err(_) => return Err("Could not create downloaded icon file".into()),
        }
    }
    Err("All download filenames for this icon are already in use".into())
}

fn find_icon(name: &str) -> Result<&'static IconEntry, String> {
    if !valid_icon_name(name) {
        return Err("Invalid icon name".into());
    }
    catalog()?
        .iter()
        .find(|i| i.name == name)
        .ok_or_else(|| "Material Icon not found".into())
}

fn icon_actions(
    view: &mut ui::View,
    icon: &IconEntry,
    family: &str,
    view_mode: &str,
) -> Vec<String> {
    let target = json!({"name": icon.name, "family": family});
    let code_hex = format!("{:04x}", icon.codepoint);
    let html_snippet = format!("<span class=\"{}\">{}</span>", css_class(family), icon.name);
    let fonts_url = format!(
        "https://fonts.google.com/icons?selected=Material+Icons:{}",
        sdk::encode_component(&icon.name)
    );
    let toggle_label = if view_mode == "list" {
        "Switch to Grid View"
    } else {
        "Switch to List View"
    };
    vec![
        view.action("Copy SVG", "copy-svg", target.clone()),
        view.action("Download SVG", "download-svg", target.clone()),
        view.action("Download PNG (24dp)", "download-png-24", target.clone()),
        view.action("Download PNG (48dp)", "download-png-48", target.clone()),
        view.action("Preview & Details", "detail", target),
        view.action("Copy Icon Name", "copy", icon.name.as_str()),
        view.action("Copy Codepoint", "copy", code_hex),
        view.action("Copy HTML Span", "copy", html_snippet),
        view.action("Open on Google Fonts", "open", fonts_url),
        view.action(toggle_label, "toggle-view", Value::Null),
    ]
}

fn render_detail(
    state: &mut Value,
    icon: &IconEntry,
    family: &str,
    raw_svg: Option<&str>,
) -> Value {
    let mut view = ui::View::default();
    let (_, family_display, _) =
        family_meta(family).unwrap_or(("materialicons", "Material Icons", "Filled"));
    let code_hex = format!("{:04x}", icon.codepoint);
    let categories = if icon.categories.is_empty() {
        "none".to_owned()
    } else {
        icon.categories.join(", ")
    };
    let tags = if icon.tags.is_empty() {
        "none".to_owned()
    } else {
        icon.tags
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    };

    let mut md = format!(
        "# `{}`\n\n**Family:** {}  \n**Version:** v{}  \n**Codepoint:** `U+{}` (`{}`)  \n**Categories:** {}  \n**Tags:** {}\n\n",
        icon.name,
        ui::escape_markdown(family_display),
        icon.version,
        code_hex.to_uppercase(),
        code_hex,
        ui::escape_markdown(&categories),
        ui::escape_markdown(&tags)
    );
    if let Some(svg) = raw_svg.and_then(|s| sanitize_svg(s, "currentColor")) {
        md.push_str(&format!("## SVG\n\n```xml\n{svg}\n```\n"));
    }

    let back = view.action("Back to Icons", "back", Value::Null);
    let target = json!({"name": icon.name, "family": family});
    let mut action_ids = vec![
        view.action("Copy SVG", "copy-svg", target.clone()),
        view.action("Download SVG", "download-svg", target.clone()),
        view.action("Download PNG (24dp)", "download-png-24", target.clone()),
        view.action("Download PNG (48dp)", "download-png-48", target),
        view.action("Copy Icon Name", "copy", icon.name.as_str()),
        view.action("Copy Codepoint", "copy", code_hex),
        view.action(
            "Open on Google Fonts",
            "open",
            format!(
                "https://fonts.google.com/icons?selected=Material+Icons:{}",
                sdk::encode_component(&icon.name)
            ),
        ),
        back.clone(),
    ];
    action_ids.retain(|id| !id.is_empty());

    view.finish(
        state,
        &icon.name,
        ui::node(
            "Detail",
            json!({
                "markdown": md,
                "backActionId": back,
                "actionIds": action_ids,
            }),
            vec![],
        ),
    )
}

async fn render_catalog(state: &mut Value) -> Result<Value, String> {
    let family = state["family"]
        .as_str()
        .filter(|f| family_meta(f).is_some())
        .unwrap_or("materialicons")
        .to_owned();
    let view_mode = state["viewMode"]
        .as_str()
        .filter(|m| matches!(*m, "grid" | "list"))
        .unwrap_or("grid")
        .to_owned();
    let query = ui::text(state, "query").to_owned();
    let limit = state["limit"].as_u64().unwrap_or(PAGE as u64) as usize;

    let (visible, total) = filter_icons(&family, &query, limit)?;
    let previews = warm_previews(&family, &visible).await;

    let mut view = ui::View::default();
    let dropdown = view.dropdown(
        "Icon Family",
        &family,
        "family",
        FAMILIES.iter().map(|(id, _, short)| (*id, *short)),
    );
    let toggle_title = if view_mode == "list" {
        "Switch to Grid View"
    } else {
        "Switch to List View"
    };
    let toggle_action = view.action(toggle_title, "toggle-view", Value::Null);

    let mut children = Vec::new();
    for (idx, icon) in visible.iter().enumerate() {
        let ids = icon_actions(&mut view, icon, &family, &view_mode);
        let preview = previews.get(&icon.name).cloned();
        let code_hex = format!("{:04x}", icon.codepoint);
        let cat = icon.categories.first().map(String::as_str).unwrap_or("");
        if view_mode == "list" {
            let mut item = json!({
                "id": format!("mi-{idx}"),
                "title": icon.name,
                "subtitle": cat,
                "accessories": [{"text": format!("U+{}", code_hex.to_uppercase())}],
                "actionIds": ids,
            });
            if let Some(src) = preview {
                item["icon"] = json!({"source": src});
            }
            children.push(ui::node("List.Item", item, vec![]));
        } else {
            let content = preview
                .map(|src| json!({"value": {"source": src}}))
                .unwrap_or_else(|| json!({}));
            children.push(ui::node(
                "Grid.Item",
                json!({
                    "id": format!("mi-{idx}"),
                    "title": icon.name,
                    "subtitle": cat,
                    "content": content,
                    "actionIds": ids,
                }),
                vec![],
            ));
        }
    }

    let empty_kind = if view_mode == "list" {
        "List.EmptyView"
    } else {
        "Grid.EmptyView"
    };
    if children.is_empty() {
        children.push(ui::empty(
            empty_kind,
            "No Material Icons found",
            "Try another icon name, tag, category, or family.",
            &[toggle_action.clone()],
        ));
    }

    let root_kind = if view_mode == "list" { "List" } else { "Grid" };
    let mut props = json!({
        "__hasServerSearch": true,
        "filtering": false,
        "searchText": state["query"],
        "searchBarPlaceholder": "Search Material Icons...",
        "searchBarAccessory": dropdown,
        "hasMore": total > visible.len() && visible.len() < MAX_LIMIT,
        "actionIds": [toggle_action],
    });
    if view_mode == "grid" {
        props["columns"] = json!(6);
        props["inset"] = json!("large");
    }
    Ok(view.finish(
        state,
        "Search Material Icons",
        ui::node(root_kind, props, children),
    ))
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:dispose-session" => {
            *state = Value::Null;
            return Ok(sdk::unchanged());
        }
        "extension:run-command" => {
            let pref_view = payload["preferences"]["view"]
                .as_str()
                .filter(|v| matches!(*v, "grid" | "list"))
                .unwrap_or("grid");
            *state = json!({
                "family": "materialicons",
                "viewMode": pref_view,
                "query": payload["searchText"].as_str().unwrap_or(""),
                "limit": PAGE,
            });
        }
        "extension:search-text-changed" => {
            let query = payload["searchText"].as_str().ok_or("Missing searchText")?;
            if query.len() > 512 {
                return Err("Search text exceeds 512 bytes".into());
            }
            state["query"] = json!(query);
            state["limit"] = json!(PAGE);
        }
        "extension:refresh-session" => {
            if let Ok(mut cache) = svg_cache().lock() {
                cache.clear();
            }
        }
        "extension:load-more" => {
            let cur = state["limit"].as_u64().unwrap_or(PAGE as u64) as usize;
            state["limit"] = json!((cur + PAGE).min(MAX_LIMIT));
        }
        "extension:invoke-action" => {
            let action_id = payload["actionId"].as_str().ok_or("Missing actionId")?;
            let route = state["actions"]
                .get(action_id)
                .cloned()
                .ok_or("Action is no longer available")?;
            match ui::text(&route, "verb") {
                "open" => return ui::open_url(ctx, ui::text(&route, "data")).await,
                "copy" => {
                    return ui::copy_text(ctx, ui::text(&route, "data"), "Copied to clipboard")
                        .await;
                }
                "family" => {
                    let selected = payload["formValues"]["value"]
                        .as_str()
                        .ok_or("Missing family selection")?;
                    if family_meta(selected).is_none() {
                        return Err("Unknown Material Icons family".into());
                    }
                    state["family"] = json!(selected);
                    state["limit"] = json!(PAGE);
                }
                "toggle-view" => {
                    let next = if state["viewMode"].as_str() == Some("list") {
                        "grid"
                    } else {
                        "list"
                    };
                    state["viewMode"] = json!(next);
                }
                "back" => return render_catalog(state).await,
                "detail" => {
                    let name = ui::text(&route["data"], "name");
                    let family = ui::text(&route["data"], "family");
                    let icon = find_icon(name)?;
                    let svg = fetch_svg(family, icon).await.ok();
                    return Ok(render_detail(state, icon, family, svg.as_deref()));
                }
                "copy-svg" => {
                    let name = ui::text(&route["data"], "name");
                    let family = ui::text(&route["data"], "family");
                    let icon = find_icon(name)?;
                    let raw = fetch_svg(family, icon).await?;
                    let clean = sanitize_svg(&raw, "currentColor")
                        .ok_or("Unsupported Material Icon SVG")?;
                    return ui::copy_text(ctx, &clean, "Copied SVG to clipboard!").await;
                }
                "download-svg" => {
                    let name = ui::text(&route["data"], "name");
                    let family = ui::text(&route["data"], "family");
                    let icon = find_icon(name)?;
                    let raw = fetch_svg(family, icon).await?;
                    let clean = sanitize_svg(&raw, "currentColor")
                        .ok_or("Unsupported Material Icon SVG")?;
                    let path =
                        save_asset_file(ctx, &icon.name, family, "24px", "svg", clean.as_bytes())?;
                    let path_str = path.to_string_lossy().into_owned();
                    let _ = ctx
                        .host("host.shell.reveal", json!({"path": path_str}))
                        .await;
                    return Ok(ui::toast("Downloaded SVG", &path.to_string_lossy(), true));
                }
                verb @ ("download-png-24" | "download-png-48") => {
                    let size = if verb == "download-png-48" {
                        "48"
                    } else {
                        "24"
                    };
                    let name = ui::text(&route["data"], "name");
                    let family = ui::text(&route["data"], "family");
                    let icon = find_icon(name)?;
                    let zip_path = format!(
                        "/s/i/{family}/{}/v{}/black-{size}dp.zip",
                        icon.name, icon.version
                    );
                    let url = web::endpoint(GSTATIC_ORIGIN, &zip_path)?;
                    let zip_bytes =
                        web::get_bytes(url, "application/zip", web::ASSET_BODY_LIMIT).await?;
                    let png = extract_png_from_zip(&zip_bytes)?;
                    let saved = save_asset_file(
                        ctx,
                        &icon.name,
                        family,
                        &format!("{size}dp"),
                        "png",
                        &png,
                    )?;
                    let path_str = saved.to_string_lossy().into_owned();
                    let _ = ctx
                        .host("host.shell.reveal", json!({"path": path_str}))
                        .await;
                    return Ok(ui::toast(
                        &format!("Downloaded {size}dp PNG"),
                        &saved.to_string_lossy(),
                        true,
                    ));
                }
                _ => return Err("Unknown Material Icons action".into()),
            }
        }
        _ => return Err("Unsupported Material Icons operation".into()),
    }

    render_catalog(state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_embedded_catalog_and_ranks_matches() {
        let icons = catalog().unwrap();
        assert!(icons.len() > 2000);
        let (home_hits, total) = filter_icons("materialicons", "home", 10).unwrap();
        assert!(total >= 1);
        assert_eq!(home_hits[0].name, "home");

        // Unsupported family check: find an icon with an unsupported family if present.
        if let Some(restricted) = icons.iter().find(|i| !i.unsupported_families.is_empty()) {
            let fam_slug = FAMILIES
                .iter()
                .find(|(_, disp, _)| restricted.unsupported_families.iter().any(|u| u == disp))
                .map(|(slug, _, _)| *slug);
            if let Some(slug) = fam_slug {
                let (hits, _) = filter_icons(slug, &restricted.name, 50).unwrap();
                assert!(!hits.iter().any(|h| h.name == restricted.name));
            }
        }
    }

    #[test]
    fn sanitizes_svg_and_skips_spacer_rect_or_path() {
        let raw = r#"<svg xmlns="http://www.w3.org/2000/svg" height="24" viewBox="0 0 24 24" width="24"><path d="M0 0h24v24H0z" fill="none"/><path d="M10 20v-6h4v6h5v-8h3L12 3 2 12h3v8z"/></svg>"#;
        let clean = sanitize_svg(raw, "#888888").unwrap();
        assert!(!clean.contains("M0 0h24v24H0z"));
        assert!(clean.contains("M10 20v-6h4v6h5v-8h3L12 3 2 12h3v8z"));
        assert!(clean.contains("fill=\"#888888\""));

        let evil = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><script>alert(1)</script><path d="M0 0h10v10z"/></svg>"#;
        assert!(sanitize_svg(evil, "#888888").is_none());
    }

    #[test]
    fn extracts_2x_png_and_rejects_traversal() {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("1x/baseline_home_black_24dp.png", opts)
                .unwrap();
            zw.write_all(b"\x89PNG\r\n\x1a\n1x").unwrap();
            zw.start_file("2x/baseline_home_black_24dp.png", opts)
                .unwrap();
            zw.write_all(b"\x89PNG\r\n\x1a\n2x").unwrap();
            zw.finish().unwrap();
        }
        let extracted = extract_png_from_zip(buf.get_ref()).unwrap();
        assert_eq!(extracted, b"\x89PNG\r\n\x1a\n2x");

        let mut evil_buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut evil_buf);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("../evil.png", opts).unwrap();
            zw.write_all(b"\x89PNG\r\n\x1a\nevil").unwrap();
            zw.finish().unwrap();
        }
        assert!(extract_png_from_zip(evil_buf.get_ref()).is_err());
    }
}
