use crate::{ui, ACTION, REFRESH, RUN};
use reqwest::{header::LOCATION, Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tempfile::{Builder, NamedTempFile};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub const STORE_NAME: &str = "placeholder";
const MAX_LIST_BYTES: usize = 2 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 25 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const MAX_DIMENSION: u32 = 5000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PicsumImage {
    pub id: String,
    pub author: String,
    pub width: u32,
    pub height: u32,
    pub url: String,
    pub download_url: String,
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn base_origin() -> Result<(Url, Option<Url>), String> {
    if let Some(origin) = ui::fixture_origin("TEZBAR_PLACEHOLDER_FIXTURE_ORIGIN")? {
        return Ok((origin.clone(), Some(origin)));
    }
    let prod = Url::parse("https://picsum.photos/").map_err(|_| "Invalid Picsum URL")?;
    Ok((prod, None))
}

pub fn get_blur(raw: &str) -> f64 {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return 0.0;
    }
    match trimmed.parse::<f64>() {
        Ok(val) if val.is_finite() => val.clamp(0.0, 10.0),
        _ => 0.0,
    }
}

pub fn validate_blur_str(raw: &str) -> Result<f64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(0.0);
    }
    let val: f64 = trimmed
        .parse()
        .map_err(|_| "Blur must be a number between 0 and 10".to_string())?;
    if !val.is_finite() || !(0.0..=10.0).contains(&val) {
        return Err("Blur must be between 0 and 10".into());
    }
    Ok(val)
}

pub fn parse_dimension(raw: &str, label: &str) -> Result<u32, String> {
    let trimmed = raw.trim();
    let val: u32 = trimmed
        .parse()
        .map_err(|_| format!("{label} must be a positive integer"))?;
    if val == 0 || val > MAX_DIMENSION {
        return Err(format!("{label} must be between 1 and {MAX_DIMENSION}"));
    }
    Ok(val)
}

pub fn build_picsum_url(
    origin: &Url,
    id: Option<&str>,
    seed: Option<u128>,
    width: u32,
    height: Option<u32>,
    blur: f64,
    jpg: bool,
    grayscale: bool,
    no_cache: bool,
    cache_bust: Option<u128>,
) -> String {
    let base = origin.as_str().trim_end_matches('/');
    let mut url = if let Some(img_id) = id {
        format!("{base}/id/{img_id}/{width}")
    } else if let Some(s) = seed {
        format!("{base}/seed/{s}/{width}")
    } else {
        format!("{base}/{width}")
    };
    if let Some(h) = height {
        url.push_str(&format!("/{h}"));
    }
    if jpg {
        url.push_str(".jpg");
    }

    let mut params = Vec::new();
    if grayscale {
        params.push("grayscale".to_string());
    }
    if blur > 0.0 {
        let clamped = blur.clamp(0.0, 10.0);
        if (clamped - clamped.trunc()).abs() < f64::EPSILON {
            params.push(format!("blur={}", clamped as u32));
        } else {
            params.push(format!("blur={clamped}"));
        }
    }
    if no_cache {
        params.push(format!("random={}", cache_bust.unwrap_or_else(now_millis)));
    }
    if !params.is_empty() {
        url.push('?');
        url.push_str(&params.join("&"));
    }
    url
}

fn grid_thumb_url(origin: &Url, columns: u32, id: &str) -> String {
    let base = origin.as_str().trim_end_matches('/');
    let size = if columns <= 3 {
        300
    } else if columns <= 6 {
        150
    } else {
        100
    };
    format!("{base}/id/{id}/{size}")
}

fn list_thumb_url(origin: &Url, id: &str) -> String {
    let base = origin.as_str().trim_end_matches('/');
    format!("{base}/id/{id}/64/64")
}

fn validate_allowed_url(url: &Url, fixture: Option<&Url>) -> Result<(), String> {
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Image URL must not contain credentials".into());
    }
    match fixture {
        Some(origin) => {
            if url.scheme() != origin.scheme()
                || url.host() != origin.host()
                || url.port_or_known_default() != origin.port_or_known_default()
            {
                return Err("Disallowed fixture URL host or port".into());
            }
            Ok(())
        }
        None => {
            if url.scheme() != "https" {
                return Err("Image URL must use HTTPS".into());
            }
            if let Some(port) = url.port() {
                if port != 443 {
                    return Err("Image URL uses a disallowed port".into());
                }
            }
            let host = url.host_str().ok_or("Image URL missing host")?;
            if !matches!(
                host,
                "picsum.photos" | "fastly.picsum.photos" | "images.unsplash.com"
            ) {
                return Err(format!("Disallowed image host: {host}"));
            }
            Ok(())
        }
    }
}

async fn fetch_image_list(
    client: &Client,
    origin: &Url,
    fixture: Option<&Url>,
    page: u64,
    per_page: u32,
) -> Result<Vec<PicsumImage>, String> {
    let mut url = origin
        .join(&format!("v2/list?page={page}&limit={per_page}"))
        .map_err(|_| "Invalid Picsum list URL")?;
    if url.path().starts_with("//") {
        url.set_path("/v2/list");
    }
    validate_allowed_url(&url, fixture)?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|_| "Could not reach Lorem Picsum API".to_string())?;
    let bytes = ui::read_bounded(response, MAX_LIST_BYTES, "Picsum API").await?;
    let mut images: Vec<PicsumImage> = serde_json::from_slice(&bytes)
        .map_err(|_| "Picsum API returned invalid JSON".to_string())?;
    images.retain(|image| valid_image(image, fixture));
    Ok(images)
}

fn valid_image(image: &PicsumImage, fixture: Option<&Url>) -> bool {
    if image.id.is_empty()
        || image.id.len() > 12
        || !image.id.bytes().all(|byte| byte.is_ascii_digit())
        || image.width == 0
        || image.height == 0
        || image.author.len() > 256
        || image.download_url.len() > 2048
        || image.url.len() > 2048
    {
        return false;
    }
    let (Ok(image_url), Ok(author_url)) = (Url::parse(&image.download_url), Url::parse(&image.url))
    else {
        return false;
    };
    validate_allowed_url(&image_url, fixture).is_ok()
        && (author_url.scheme() == "https"
            && matches!(
                author_url.host_str(),
                Some("unsplash.com" | "www.unsplash.com")
            )
            && author_url.username().is_empty()
            && author_url.password().is_none()
            && author_url.port().is_none()
            || fixture.is_some() && validate_allowed_url(&author_url, fixture).is_ok())
}

fn image_markup(url: &str, author: &str, height: u16) -> String {
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    format!(
        "<img src=\"{}\" alt=\"{}\" height=\"{height}\" />",
        escape(url),
        escape(author)
    )
}

async fn fetch_image_bytes(
    client: &Client,
    raw_url: &str,
    fixture: Option<&Url>,
) -> Result<Vec<u8>, String> {
    let mut current = Url::parse(raw_url).map_err(|_| "Invalid image URL")?;
    for _ in 0..=MAX_REDIRECTS {
        validate_allowed_url(&current, fixture)?;
        let resp = client
            .get(current.clone())
            .send()
            .await
            .map_err(|_| "Could not download image".to_string())?;
        let code = resp.status().as_u16();
        if matches!(code, 301 | 302 | 303 | 307 | 308) {
            let location = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("Image redirect missing Location header")?;
            current = current
                .join(location)
                .map_err(|_| "Image redirect returned invalid URL")?;
            continue;
        }
        return ui::read_bounded(resp, MAX_IMAGE_BYTES, "Picsum image").await;
    }
    Err("Image download exceeded redirect limit".into())
}

fn downloads_dir() -> Result<PathBuf, String> {
    #[cfg(feature = "fixture-network")]
    if let Ok(custom) = std::env::var("TEZBAR_PLACEHOLDER_DOWNLOADS_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            std::fs::create_dir_all(&path)
                .map_err(|e| format!("Could not prepare downloads directory: {e}"))?;
            return Ok(path);
        }
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or("Could not resolve user home directory")?;
    let downloads = home.join("Downloads");
    std::fs::create_dir_all(&downloads)
        .map_err(|e| format!("Could not access Downloads directory: {e}"))?;
    Ok(downloads)
}

fn stage_image(dir: &Path, bytes: &[u8]) -> Result<NamedTempFile, String> {
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("Could not prepare image directory: {error}"))?;
    let mut staged = Builder::new()
        .prefix(".placeholder-")
        .suffix(".jpg")
        .tempfile_in(dir)
        .map_err(|error| format!("Could not create temporary image: {error}"))?;
    staged
        .write_all(bytes)
        .map_err(|error| format!("Could not write image: {error}"))?;
    Ok(staged)
}

fn download_image(dir: &Path, stem: &str, bytes: &[u8]) -> Result<(), String> {
    let mut staged = stage_image(dir, bytes)?;
    for number in 1..=10_000 {
        let name = if number == 1 {
            format!("{stem}.jpg")
        } else {
            format!("{stem}-{number}.jpg")
        };
        match staged.persist_noclobber(dir.join(name)) {
            Ok(_) => return Ok(()),
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => staged = error.file,
            Err(error) => return Err(format!("Could not publish image: {}", error.error)),
        }
    }
    Err("No unused image filename is available".into())
}

async fn resolve_cached_arg(
    ctx: &ExtensionContext,
    args: &Value,
    arg_name: &str,
    cache_key: &str,
) -> Result<String, String> {
    if let Some(raw) = args.get(arg_name).and_then(Value::as_str) {
        let val = raw.trim().to_string();
        let saved = val.clone();
        let key = cache_key.to_string();
        sdk::update_store(ctx, STORE_NAME, move |store| {
            if !store["cachedArgs"].is_object() {
                store["cachedArgs"] = json!({});
            }
            store["cachedArgs"][key] = json!(saved);
            Ok(())
        })
        .await?;
        Ok(val)
    } else {
        let store = sdk::read_store(ctx, STORE_NAME).await?;
        Ok(store["cachedArgs"][cache_key]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_string())
    }
}

async fn handle_random(ctx: &ExtensionContext, payload: &Value, prefs: &Value) -> CoreResult {
    let (origin, _) = base_origin()?;
    let args = &payload["argumentValues"];
    let width_arg = resolve_cached_arg(ctx, args, "width", "Width").await?;
    let height_arg = resolve_cached_arg(ctx, args, "height", "Height").await?;

    let (width, height) = if width_arg.is_empty() && height_arg.is_empty() {
        let def_w = ui::pref_str(prefs, "defaultWidth", "300");
        let def_h = ui::pref_str(prefs, "defaultHeight", "300");
        let w = parse_dimension(def_w, "Default width")?;
        let h = parse_dimension(def_h, "Default height")?;
        (w, Some(h))
    } else {
        let w = parse_dimension(&width_arg, "Width")?;
        let h = if height_arg.is_empty() {
            None
        } else {
            Some(parse_dimension(&height_arg, "Height")?)
        };
        (w, h)
    };

    let blur = get_blur(ui::pref_str(prefs, "blur", "0"));
    let jpg = ui::pref_bool(prefs, "jpg", false);
    let grayscale = ui::pref_bool(prefs, "grayscale", false);
    let no_cache = ui::pref_bool(prefs, "noCache", false);
    let static_random = ui::pref_bool(prefs, "staticRandom", true);
    let seed = static_random.then(now_millis);

    let image_url = build_picsum_url(
        &origin, None, seed, width, height, blur, jpg, grayscale, no_cache, None,
    );
    ui::copy_text(ctx, &image_url).await?;
    let hud_msg = format!("✨ {image_url}");
    Ok(ui::no_view_with_hud(&hud_msg, &hud_msg))
}

fn add_picsum_actions(
    view: &mut ui::View,
    primary_action: &str,
    image_url: &str,
    size: &str,
    kind: &str,
    section: Option<&str>,
) -> Vec<String> {
    let copy_url = view.action_full(
        "Copy Image URL",
        kind,
        section,
        None,
        Some((ui::shortcut_shift_mods(), ".")),
        "copy-url",
        json!({"url": image_url}),
    );
    let copy_image = view.action_full(
        "Copy Image File",
        kind,
        section,
        None,
        Some((ui::shortcut_mods(), ".")),
        "copy-image",
        json!({"url": image_url}),
    );
    let download = view.action_full(
        "Download Image",
        kind,
        section,
        None,
        Some((ui::shortcut_mods(), "d")),
        "download-image",
        json!({"url": image_url, "size": size}),
    );
    if primary_action == "Copy Image" {
        vec![copy_image, copy_url, download]
    } else {
        vec![copy_url, copy_image, download]
    }
}

fn stylize_url_from_state(
    origin: &Url,
    stylize: &Value,
) -> Result<(String, String, BTreeMap<String, String>), String> {
    let mut errors = BTreeMap::new();
    let id = ui::text(stylize, "id");
    let width_raw = ui::text(stylize, "width");
    let height_raw = ui::text(stylize, "height");
    let blur_raw = ui::text(stylize, "blur");

    let width = match parse_dimension(width_raw, "Width") {
        Ok(w) => Some(w),
        Err(err) => {
            errors.insert("Width".into(), err);
            None
        }
    };
    let height = if height_raw.trim().is_empty() {
        None
    } else {
        match parse_dimension(height_raw, "Height") {
            Ok(h) => Some(Some(h)),
            Err(err) => {
                errors.insert("Height".into(), err);
                None
            }
        }
    };
    let blur = match validate_blur_str(blur_raw) {
        Ok(b) => b,
        Err(err) => {
            errors.insert("Blur".into(), err);
            0.0
        }
    };

    let w_val = width.unwrap_or(300);
    let h_val = height.flatten();
    let jpg = stylize["jpg"].as_bool().unwrap_or(false);
    let grayscale = stylize["grayscale"].as_bool().unwrap_or(false);
    let cache = stylize["cache"].as_bool().unwrap_or(false);

    let url = build_picsum_url(
        origin,
        Some(id),
        None,
        w_val,
        h_val,
        blur,
        jpg,
        grayscale,
        cache,
        None,
    );
    let size = match h_val {
        Some(h) => format!("{w_val}x{h}"),
        None => format!("{w_val}x{w_val}"),
    };
    Ok((url, size, errors))
}

fn sync_stylize_form_values(state: &mut Value, form_values: &Value) {
    let Some(map) = form_values.as_object() else {
        return;
    };
    if let Some(v) = map.get("Width").and_then(Value::as_str) {
        state["stylize"]["width"] = json!(v);
    }
    if let Some(v) = map.get("Height").and_then(Value::as_str) {
        state["stylize"]["height"] = json!(v);
    }
    if let Some(v) = map.get("Blur").and_then(Value::as_str) {
        state["stylize"]["blur"] = json!(v);
    }
    if let Some(v) = map.get("JPG").and_then(Value::as_bool) {
        state["stylize"]["jpg"] = json!(v);
    }
    if let Some(v) = map.get("Grayscale").and_then(Value::as_bool) {
        state["stylize"]["grayscale"] = json!(v);
    }
    if let Some(v) = map.get("No Cache").and_then(Value::as_bool) {
        state["stylize"]["cache"] = json!(v);
    }
}

fn render_browse(state: &mut Value, origin: &Url, effects: Vec<Value>) -> CoreResult {
    let prefs = &state["preferences"];
    let layout = ui::pref_str(prefs, "layout", "Grid");
    let is_list = layout.eq_ignore_ascii_case("List");
    let columns = ui::pref_str(prefs, "columns", "5")
        .parse::<u32>()
        .unwrap_or(5)
        .clamp(1, 8);
    let primary_action = ui::pref_str(prefs, "primaryAction", "Copy Image URL");
    let images: Vec<PicsumImage> =
        serde_json::from_value(state["images"].clone()).unwrap_or_default();

    let mut view = ui::View::default();
    let prefs_id = view.action_full(
        "Open Extension Preferences",
        "Action",
        Some("Preferences"),
        None,
        None,
        "open-preferences",
        Value::Null,
    );
    let prev_id = view.action_full(
        "Previous Page",
        "Action",
        Some("Pagination"),
        None,
        Some((ui::shortcut_mods(), "[")),
        "prev-page",
        Value::Null,
    );
    let next_id = view.action_full(
        "Next Page",
        "Action",
        Some("Pagination"),
        None,
        Some((ui::shortcut_mods(), "]")),
        "next-page",
        Value::Null,
    );

    let mut children = Vec::new();
    if images.is_empty() {
        let retry_id = view.action_full(
            "Retry",
            "Action",
            Some("Actions"),
            None,
            Some((ui::shortcut_mods(), "r")),
            "retry",
            Value::Null,
        );
        children.push(ui::node(
            if is_list {
                "List.EmptyView"
            } else {
                "Grid.EmptyView"
            },
            json!({
                "title": "No images",
                "icon": {
                    "source": {
                        "light": "resources/picsum-icon.png",
                        "dark": "resources/picsum-icon@dark.png"
                    }
                },
                "actionIds": [retry_id, prefs_id]
            }),
            vec![],
        ));
    } else {
        for img in &images {
            let size = format!("{}x{}", img.width, img.height);
            let mut action_ids = Vec::new();
            action_ids.push(view.action_full(
                "Stylize Image",
                "Action",
                Some("Stylize"),
                None,
                None,
                "open-stylize",
                json!({
                    "id": img.id,
                    "width": img.width,
                    "height": img.height
                }),
            ));
            action_ids.push(prev_id.clone());
            action_ids.push(next_id.clone());
            action_ids.extend(add_picsum_actions(
                &mut view,
                primary_action,
                &img.download_url,
                &size,
                "Action",
                Some("Image"),
            ));
            action_ids.push(view.action_full(
                "Preview Image",
                "Action",
                Some("Reveal"),
                None,
                Some((ui::shortcut_mods(), "y")),
                "open-preview",
                json!({
                    "url": img.download_url,
                    "size": size,
                    "from": "browse"
                }),
            ));
            action_ids.push(view.action_full(
                "Open in Browser",
                "Action",
                Some("Reveal"),
                None,
                Some((ui::shortcut_mods(), "o")),
                "open-url",
                json!({"url": img.download_url}),
            ));
            action_ids.push(view.action_full(
                "Open in Unsplash",
                "Action",
                Some("Reveal"),
                None,
                Some((ui::shortcut_mods(), "u")),
                "open-url",
                json!({"url": img.url}),
            ));
            action_ids.push(view.action_full(
                "Copy Unsplash URL",
                "Action",
                Some("Reveal"),
                None,
                Some((ui::shortcut_opt_mods(), ".")),
                "copy-url",
                json!({"url": img.url}),
            ));
            action_ids.push(prefs_id.clone());

            let keywords = json!([img.id, img.author, size]);
            if is_list {
                let detail = ui::node_with_metadata(
                    "List.Item.Detail",
                    json!({
                        "isLoading": false,
                        "markdown": image_markup(&img.download_url, &img.author, 190)
                    }),
                    vec![],
                    ui::node(
                        "List.Item.Detail.Metadata",
                        json!({}),
                        vec![
                            ui::node(
                                "List.Item.Detail.Metadata.Label",
                                json!({"title": "Id", "text": img.id}),
                                vec![],
                            ),
                            ui::node("List.Item.Detail.Metadata.Separator", json!({}), vec![]),
                            ui::node(
                                "List.Item.Detail.Metadata.Label",
                                json!({"title": "Size", "text": format!("{} ✕ {}", img.width, img.height)}),
                                vec![],
                            ),
                            ui::node("List.Item.Detail.Metadata.Separator", json!({}), vec![]),
                            ui::node(
                                "List.Item.Detail.Metadata.Label",
                                json!({"title": "Download URL", "text": img.download_url}),
                                vec![],
                            ),
                            ui::node("List.Item.Detail.Metadata.Separator", json!({}), vec![]),
                            ui::node(
                                "List.Item.Detail.Metadata.Label",
                                json!({"title": "Unsplash URL", "text": img.url}),
                                vec![],
                            ),
                        ],
                    ),
                );
                children.push(ui::node(
                    "List.Item",
                    json!({
                        "id": format!("img-{}", img.id),
                        "title": img.author,
                        "keywords": keywords,
                        "icon": {
                            "source": list_thumb_url(origin, &img.id),
                            "fallback": {
                                "light": "resources/picsum-icon.png",
                                "dark": "resources/picsum-icon@dark.png"
                            }
                        },
                        "actionIds": action_ids
                    }),
                    vec![detail],
                ));
            } else {
                children.push(ui::node(
                    "Grid.Item",
                    json!({
                        "id": format!("img-{}", img.id),
                        "title": img.author,
                        "keywords": keywords,
                        "content": {
                            "value": grid_thumb_url(origin, columns, &img.id),
                            "tooltip": format!("{} ✕ {}", img.width, img.height)
                        },
                        "actionIds": action_ids
                    }),
                    vec![],
                ));
            }
        }
    }

    let mut props = json!({
        "searchBarPlaceholder": "Search placeholders"
    });
    if is_list {
        props["isShowingDetail"] = json!(!images.is_empty());
    } else {
        props["columns"] = json!(columns);
    }

    Ok(view.finish_with_effects(
        state,
        "Search Placeholder Images",
        if is_list { "List" } else { "Grid" },
        props,
        children,
        effects,
    ))
}

fn render_stylize(state: &mut Value, origin: &Url, effects: Vec<Value>) -> CoreResult {
    let prefs = &state["preferences"];
    let primary_action = ui::pref_str(prefs, "primaryAction", "Copy Image URL");
    let stylize = state["stylize"].clone();
    let (image_url, size, errors) = stylize_url_from_state(origin, &stylize)?;

    let mut view = ui::View::default();
    view.set_back("Back", "back", Value::Null);

    let mut action_ids = add_picsum_actions(
        &mut view,
        primary_action,
        &image_url,
        &size,
        "submit-form",
        Some("Image"),
    );
    action_ids.push(view.action_full(
        "Preview Image",
        "submit-form",
        Some("Reveal"),
        None,
        Some((ui::shortcut_mods(), "y")),
        "open-preview",
        json!({
            "url": image_url,
            "size": size,
            "from": "stylize"
        }),
    ));
    action_ids.push(view.action_full(
        "Open in Browser",
        "submit-form",
        Some("Reveal"),
        None,
        Some((ui::shortcut_mods(), "o")),
        "open-url",
        json!({"url": image_url}),
    ));
    action_ids.push(view.action_full(
        "Open Extension Preferences",
        "Action",
        Some("Preferences"),
        None,
        None,
        "open-preferences",
        Value::Null,
    ));

    let text_field =
        |view: &mut ui::View, id: &str, title: &str, val: &str, placeholder: &str, info: &str| {
            let cb = view.callback("stylize-change", json!(id));
            let mut props = json!({
                "id": id,
                "title": title,
                "value": val,
                "placeholder": placeholder,
                "info": info,
                "actionId": cb
            });
            if let Some(err) = errors.get(id) {
                props["error"] = json!(err);
            }
            ui::node("Form.TextField", props, vec![])
        };

    let checkbox = |view: &mut ui::View, id: &str, label: &str, val: bool, info: &str| {
        let cb = view.callback("stylize-change", json!(id));
        ui::node(
            "Form.Checkbox",
            json!({
                "id": id,
                "label": label,
                "value": val,
                "info": info,
                "actionId": cb
            }),
            vec![],
        )
    };

    let children = vec![
        text_field(
            &mut view,
            "Width",
            "Width",
            ui::text(&stylize, "width"),
            "300",
            "Image width",
        ),
        text_field(
            &mut view,
            "Height",
            "Height",
            ui::text(&stylize, "height"),
            "300",
            "Image height",
        ),
        text_field(
            &mut view,
            "Blur",
            "Blur",
            ui::text(&stylize, "blur"),
            "0-10",
            "Level of image blurriness form 0-10",
        ),
        checkbox(
            &mut view,
            "JPG",
            "JPG",
            stylize["jpg"].as_bool().unwrap_or(false),
            "Get image url as .jpg",
        ),
        checkbox(
            &mut view,
            "Grayscale",
            "Grayscale",
            stylize["grayscale"].as_bool().unwrap_or(false),
            "Image grayscale or normal",
        ),
        checkbox(
            &mut view,
            "No Cache",
            "No Cache",
            stylize["cache"].as_bool().unwrap_or(false),
            "Prevent the image from being cached",
        ),
        ui::node(
            "Form.Description",
            json!({"title": "Image URL", "text": image_url}),
            vec![],
        ),
    ];

    Ok(view.finish_with_effects(
        state,
        "Stylize Image",
        "Form",
        json!({
            "navigationTitle": "Stylize Image",
            "actionIds": action_ids
        }),
        children,
        effects,
    ))
}

fn render_preview(state: &mut Value, effects: Vec<Value>) -> CoreResult {
    let prefs = &state["preferences"];
    let primary_action = ui::pref_str(prefs, "primaryAction", "Copy Image URL");
    let url = ui::text(&state["preview"], "url").to_string();
    let size = ui::text(&state["preview"], "size").to_string();

    let mut view = ui::View::default();
    view.set_back("Quit Preview", "back", Value::Null);

    let mut action_ids = add_picsum_actions(
        &mut view,
        primary_action,
        &url,
        &size,
        "Action",
        Some("Image"),
    );
    action_ids.push(view.action_full(
        "Quit Preview",
        "Action",
        Some("Preview"),
        None,
        Some((ui::shortcut_mods(), "y")),
        "back",
        Value::Null,
    ));
    action_ids.push(view.action_full(
        "Open Extension Preferences",
        "Action",
        Some("Preferences"),
        None,
        None,
        "open-preferences",
        Value::Null,
    ));

    let nav_title = format!("Image Preview {size}");
    Ok(view.finish_with_effects(
        state,
        &nav_title,
        "Detail",
        json!({
            "navigationTitle": nav_title,
            "markdown": image_markup(&url, "", 400),
            "actionIds": action_ids
        }),
        vec![],
        effects,
    ))
}

fn render_current(state: &mut Value, origin: &Url, effects: Vec<Value>) -> CoreResult {
    match ui::text(state, "view") {
        "stylize" => render_stylize(state, origin, effects),
        "preview" => render_preview(state, effects),
        _ => render_browse(state, origin, effects),
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    client: &Client,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    match command {
        "random-placeholder-image" => {
            if operation != RUN {
                return Err("Unsupported operation for no-view command".into());
            }
            let prefs = state["preferences"].clone();
            handle_random(ctx, payload, &prefs).await
        }
        "search-placeholder-images" => {
            let (origin, fixture) = base_origin()?;
            let per_page = ui::pref_str(&state["preferences"], "perPage", "100")
                .parse::<u32>()
                .unwrap_or(100)
                .clamp(1, 100);
            let mut effects = Vec::new();
            let mut need_fetch = false;

            if operation == RUN {
                state["page"] = json!(1);
                state["view"] = json!("browse");
                state["images"] = json!([]);
                need_fetch = true;
            } else if operation == REFRESH {
                if ui::text(state, "view") == "browse" || ui::text(state, "view").is_empty() {
                    need_fetch = true;
                }
            } else if operation == ACTION {
                let verb = ui::text(route, "verb");
                match verb {
                    "open-preferences" => {
                        ui::open_preferences(ctx).await?;
                        return Ok(sdk::unchanged());
                    }
                    "retry" => {
                        need_fetch = true;
                    }
                    "prev-page" => {
                        let page = state["page"].as_u64().unwrap_or(1);
                        if page > 1 {
                            state["page"] = json!(page - 1);
                            need_fetch = true;
                        }
                    }
                    "next-page" => {
                        let page = state["page"].as_u64().unwrap_or(1);
                        state["page"] = json!(page + 1);
                        need_fetch = true;
                    }
                    "open-stylize" => {
                        let v = &route["value"];
                        state["stylize"] = json!({
                            "id": ui::text(v, "id"),
                            "width": v["width"].as_u64().unwrap_or(300).to_string(),
                            "height": v["height"].as_u64().unwrap_or(300).to_string(),
                            "blur": "0",
                            "jpg": false,
                            "grayscale": false,
                            "cache": false
                        });
                        state["view"] = json!("stylize");
                    }
                    "stylize-change" => {
                        let field = route["value"].as_str().unwrap_or_default();
                        let val = &payload["formValues"]["value"];
                        match field {
                            "Width" => {
                                if let Some(s) = val.as_str() {
                                    state["stylize"]["width"] = json!(s);
                                }
                            }
                            "Height" => {
                                if let Some(s) = val.as_str() {
                                    state["stylize"]["height"] = json!(s);
                                }
                            }
                            "Blur" => {
                                if let Some(s) = val.as_str() {
                                    state["stylize"]["blur"] = json!(s);
                                }
                            }
                            "JPG" => {
                                if let Some(b) = val.as_bool() {
                                    state["stylize"]["jpg"] = json!(b);
                                }
                            }
                            "Grayscale" => {
                                if let Some(b) = val.as_bool() {
                                    state["stylize"]["grayscale"] = json!(b);
                                }
                            }
                            "No Cache" => {
                                if let Some(b) = val.as_bool() {
                                    state["stylize"]["cache"] = json!(b);
                                }
                            }
                            _ => {}
                        }
                    }
                    "back" => match ui::text(state, "view") {
                        "preview" => {
                            let target = ui::text(state, "previewBack");
                            state["view"] = json!(if target == "stylize" {
                                "stylize"
                            } else {
                                "browse"
                            });
                        }
                        "stylize" => {
                            state["view"] = json!("browse");
                        }
                        _ => {}
                    },
                    "open-preview" => {
                        let (url, size, from) = if ui::text(state, "view") == "stylize" {
                            sync_stylize_form_values(state, &payload["formValues"]);
                            let (u, s, errors) =
                                stylize_url_from_state(&origin, &state["stylize"])?;
                            if !errors.is_empty() {
                                return render_stylize(state, &origin, effects);
                            }
                            (u, s, "stylize".to_string())
                        } else {
                            let v = &route["value"];
                            (
                                ui::text(v, "url").to_string(),
                                ui::text(v, "size").to_string(),
                                ui::text(v, "from").to_string(),
                            )
                        };
                        state["preview"] = json!({"url": url, "size": size});
                        state["previewBack"] = json!(from);
                        state["view"] = json!("preview");
                    }
                    "copy-url" => {
                        let url = if ui::text(state, "view") == "stylize" {
                            sync_stylize_form_values(state, &payload["formValues"]);
                            let (u, _, errors) =
                                stylize_url_from_state(&origin, &state["stylize"])?;
                            if !errors.is_empty() {
                                return render_stylize(state, &origin, effects);
                            }
                            u
                        } else {
                            ui::text(&route["value"], "url").to_string()
                        };
                        ui::copy_text(ctx, &url).await?;
                        effects.push(ui::hud("Image URL copied to clipboard", None));
                    }
                    "copy-image" => {
                        let url = if ui::text(state, "view") == "stylize" {
                            sync_stylize_form_values(state, &payload["formValues"]);
                            let (u, _, errors) =
                                stylize_url_from_state(&origin, &state["stylize"])?;
                            if !errors.is_empty() {
                                return render_stylize(state, &origin, effects);
                            }
                            u
                        } else {
                            ui::text(&route["value"], "url").to_string()
                        };
                        match fetch_image_bytes(client, &url, fixture.as_ref()).await {
                            Ok(bytes) => {
                                let file = stage_image(&ctx.paths.temp_dir, &bytes)?;
                                ui::copy_image(ctx, &file.path().to_string_lossy()).await?;
                                effects.push(ui::hud("Image copied to clipboard", None));
                            }
                            Err(err) => {
                                effects.push(ui::toast(
                                    "failure",
                                    "Failed to copy image",
                                    Some(&err),
                                ));
                            }
                        }
                    }
                    "download-image" => {
                        let (url, size) = if ui::text(state, "view") == "stylize" {
                            sync_stylize_form_values(state, &payload["formValues"]);
                            let (u, s, errors) =
                                stylize_url_from_state(&origin, &state["stylize"])?;
                            if !errors.is_empty() {
                                return render_stylize(state, &origin, effects);
                            }
                            (u, s)
                        } else {
                            let v = &route["value"];
                            (
                                ui::text(v, "url").to_string(),
                                ui::text(v, "size").to_string(),
                            )
                        };
                        match fetch_image_bytes(client, &url, fixture.as_ref()).await {
                            Ok(bytes) => {
                                let dir = downloads_dir()?;
                                let stem = format!("placeholder-{size}");
                                download_image(&dir, &stem, &bytes)?;
                                effects.push(ui::toast(
                                    "success",
                                    "Success!",
                                    Some("Image is saved to Downloads"),
                                ));
                            }
                            Err(_) => {
                                effects.push(ui::toast(
                                    "failure",
                                    "Something went wrong.",
                                    Some(
                                        "Try with another image or check your internet connection.",
                                    ),
                                ));
                            }
                        }
                    }
                    "open-url" => {
                        let url = if ui::text(state, "view") == "stylize" {
                            sync_stylize_form_values(state, &payload["formValues"]);
                            let (u, _, errors) =
                                stylize_url_from_state(&origin, &state["stylize"])?;
                            if !errors.is_empty() {
                                return render_stylize(state, &origin, effects);
                            }
                            u
                        } else {
                            ui::text(&route["value"], "url").to_string()
                        };
                        ui::open_url(ctx, &url).await?;
                    }
                    _ => return Err("Unknown action".into()),
                }
            }

            if need_fetch {
                let page = state["page"].as_u64().unwrap_or(1);
                match fetch_image_list(client, &origin, fixture.as_ref(), page, per_page).await {
                    Ok(list) => {
                        state["images"] = json!(list);
                    }
                    Err(err) => {
                        state["images"] = json!([]);
                        effects.push(ui::toast("failure", "Failed to load images", Some(&err)));
                    }
                }
            }

            render_current(state, &origin, effects)
        }
        _ => Err("Unknown command".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_downloads_preserve_existing_images() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        let stem = "placeholder-100x100";
        let original = dir.join(format!("{stem}.jpg"));
        std::fs::write(&original, b"original").unwrap();
        std::thread::scope(|scope| {
            let first = scope.spawn(|| download_image(dir, stem, b"first"));
            let second = scope.spawn(|| download_image(dir, stem, b"second"));
            first.join().unwrap().unwrap();
            second.join().unwrap().unwrap();
        });
        assert_eq!(std::fs::read(original).unwrap(), b"original");
        let mut added = [2, 3].map(|n| std::fs::read(dir.join(format!("{stem}-{n}.jpg"))).unwrap());
        added.sort();
        assert_eq!(added, [b"first".to_vec(), b"second".to_vec()]);
    }

    #[test]
    fn builds_picsum_urls_and_clamps_blur() {
        let origin = Url::parse("https://picsum.photos/").unwrap();
        assert_eq!(
            build_picsum_url(
                &origin,
                Some("0"),
                None,
                400,
                Some(300),
                15.0,
                true,
                true,
                true,
                Some(99)
            ),
            "https://picsum.photos/id/0/400/300.jpg?grayscale&blur=10&random=99"
        );
        assert_eq!(
            build_picsum_url(
                &origin,
                None,
                Some(12345),
                600,
                None,
                0.0,
                false,
                false,
                false,
                None
            ),
            "https://picsum.photos/seed/12345/600"
        );
        assert_eq!(get_blur("-3"), 0.0);
        assert_eq!(get_blur("42"), 10.0);
        assert_eq!(get_blur("not-a-number"), 0.0);
    }

    #[test]
    fn validates_allowed_image_hosts() {
        let prod_ok = Url::parse("https://fastly.picsum.photos/id/1/200/300.jpg").unwrap();
        assert!(validate_allowed_url(&prod_ok, None).is_ok());

        let prod_http = Url::parse("http://picsum.photos/200").unwrap();
        assert!(validate_allowed_url(&prod_http, None).is_err());

        let prod_other = Url::parse("https://example.com/evil.jpg").unwrap();
        assert!(validate_allowed_url(&prod_other, None).is_err());
    }
}
