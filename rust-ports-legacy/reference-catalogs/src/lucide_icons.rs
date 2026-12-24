use crate::{ui, ACTION, LOAD_MORE, REFRESH, RUN, SEARCH};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub const STORE_NAME: &str = "lucide-icons";
const CACHE_DURATION_MS: i64 = 24 * 60 * 60 * 1000;
const PAGE_SIZE: usize = 80;
const MAX_NODES_BYTES: usize = 8 * 1024 * 1024;
const MAX_META_BYTES: usize = 4 * 1024 * 1024;
const MAX_PREVIEW_SVG_BYTES: usize = 16 * 1024;

pub const COLORS: &[(&str, &str, &str)] = &[
    ("PrimaryText", "#111827", "#FFFFFF"),
    ("SecondaryText", "#6B7280", "#9CA3AF"),
    ("Blue", "#0A84FF", "#0A84FF"),
    ("Green", "#30D158", "#30D158"),
    ("Magenta", "#FF375F", "#FF375F"),
    ("Orange", "#FF9F0A", "#FF9F0A"),
    ("Purple", "#BF5AF2", "#BF5AF2"),
    ("Red", "#FF453A", "#FF453A"),
    ("Yellow", "#FFD60A", "#FFD60A"),
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LucideIcon {
    pub name: String,
    pub inner_svg: String,
    pub keywords: Vec<String>,
}

#[derive(Default)]
pub struct IconStore {
    cached: Mutex<Option<(i64, Vec<LucideIcon>)>>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub fn to_kebab_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 4);
    let mut prev_lower_or_digit = false;
    for ch in input.chars() {
        if ch.is_ascii_uppercase() && prev_lower_or_digit {
            out.push('-');
        }
        out.push(ch.to_ascii_lowercase());
        prev_lower_or_digit = ch.is_ascii_lowercase() || ch.is_ascii_digit();
    }
    out
}

pub fn to_pascal_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut capitalize_next = true;
    for ch in input.chars() {
        if ch == '-' || ch == '_' || ch.is_whitespace() {
            capitalize_next = true;
        } else if capitalize_next {
            out.extend(ch.to_uppercase());
            capitalize_next = false;
        } else {
            out.push(ch);
        }
    }
    out
}

fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if !c.is_control() => out.push(c),
            _ => {}
        }
    }
    out
}

fn is_allowed_svg_tag(tag: &str) -> bool {
    matches!(
        tag,
        "path" | "circle" | "rect" | "line" | "polyline" | "polygon" | "ellipse" | "g"
    )
}

fn is_allowed_attr_name(name: &str) -> bool {
    matches!(
        name,
        "d" | "cx"
            | "cy"
            | "r"
            | "rx"
            | "ry"
            | "x"
            | "y"
            | "x1"
            | "y1"
            | "x2"
            | "y2"
            | "width"
            | "height"
            | "points"
            | "transform"
            | "fill"
            | "stroke"
            | "stroke-width"
            | "stroke-linecap"
            | "stroke-linejoin"
            | "opacity"
            | "fill-rule"
            | "clip-rule"
    )
}

fn is_local_paint(value: &str) -> bool {
    if let Some(hex) = value.strip_prefix('#') {
        return matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|byte| byte.is_ascii_hexdigit());
    }
    !value.is_empty() && value.len() <= 24 && value.bytes().all(|byte| byte.is_ascii_alphabetic())
}

fn render_inner_nodes(nodes: &[Value]) -> Result<String, String> {
    let mut out = String::new();
    for entry in nodes {
        let Some(arr) = entry.as_array() else {
            return Err("Invalid icon node entry".into());
        };
        let Some(tag) = arr.first().and_then(Value::as_str) else {
            return Err("Missing icon node tag".into());
        };
        if !is_allowed_svg_tag(tag) {
            return Err("Disallowed SVG tag in icon node".into());
        }
        let attrs = arr.get(1).and_then(Value::as_object);
        out.push('<');
        out.push_str(tag);
        if let Some(map) = attrs {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for key in keys {
                if !is_allowed_attr_name(key) {
                    continue;
                }
                let val_str = match &map[key] {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => continue,
                };
                if matches!(key.as_str(), "fill" | "stroke") && !is_local_paint(&val_str) {
                    continue;
                }
                out.push(' ');
                out.push_str(key);
                out.push_str("=\"");
                out.push_str(&xml_escape(&val_str));
                out.push('"');
            }
        }
        if let Some(children) = arr.get(2).and_then(Value::as_array) {
            let inner = render_inner_nodes(children)?;
            out.push('>');
            out.push_str(&inner);
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
        } else {
            out.push_str("></");
            out.push_str(tag);
            out.push('>');
        }
    }
    Ok(out)
}

pub fn build_full_svg(icon: &LucideIcon) -> String {
    let kebab = to_kebab_case(&icon.name);
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" class=\"lucide lucide-{kebab}\">{}</svg>",
        icon.inner_svg
    )
}

pub fn build_preview_data_uri(inner_svg: &str, stroke_hex: &str) -> String {
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"{stroke_hex}\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\">{inner_svg}</svg>"
    );
    format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(svg.as_bytes())
    )
}

pub fn icon_browser_url(name: &str) -> String {
    format!("https://lucide.dev/api/icons/{}", sdk::encode_component(name))
}

pub fn build_catalog(
    nodes_bytes: &[u8],
    tags_bytes: &[u8],
    categories_bytes: &[u8],
) -> Result<Vec<LucideIcon>, String> {
    let nodes_map: BTreeMap<String, Vec<Value>> =
        serde_json::from_slice(nodes_bytes).map_err(|_| "Lucide icon-nodes returned invalid JSON")?;
    let tags_map: HashMap<String, Vec<String>> =
        serde_json::from_slice(tags_bytes).map_err(|_| "Lucide tags returned invalid JSON")?;
    let categories_map: HashMap<String, Vec<String>> =
        serde_json::from_slice(categories_bytes)
            .map_err(|_| "Lucide categories returned invalid JSON")?;

    let mut icons = Vec::with_capacity(nodes_map.len());
    for (name, nodes) in nodes_map {
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            continue;
        }
        let Ok(inner_svg) = render_inner_nodes(&nodes) else {
            continue;
        };
        let mut keywords = Vec::new();
        if let Some(tags) = tags_map.get(&name) {
            keywords.extend(tags.iter().cloned());
        }
        if let Some(cats) = categories_map.get(&name) {
            keywords.extend(cats.iter().cloned());
        }
        icons.push(LucideIcon {
            name,
            inner_svg,
            keywords,
        });
    }
    Ok(icons)
}

fn read_cached_catalog(raw: &Value) -> Option<Vec<LucideIcon>> {
    let data = |key: &str, limit: usize| {
        raw.get(key)
            .and_then(Value::as_str)
            .filter(|part| part.len() <= limit)
            .map(str::as_bytes)
    };
    build_catalog(
        data("nodes", MAX_NODES_BYTES)?,
        data("tags", MAX_META_BYTES)?,
        data("categories", MAX_META_BYTES)?,
    )
    .ok()
    .filter(|icons| !icons.is_empty())
}

async fn fetch_bytes(client: &Client, prod: &str, rel: &str, max: usize, label: &str) -> Result<Vec<u8>, String> {
    let url = ui::endpoint_url(prod, "TEZBAR_LUCIDE_FIXTURE_ORIGIN", rel)?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|_| format!("Could not reach {label}"))?;
    if !response.status().is_success() {
        return Err(format!("{label} returned HTTP {}", response.status().as_u16()));
    }
    ui::read_bounded(response, max, label).await
}

async fn load_icons(
    ctx: &ExtensionContext,
    client: &Client,
    mem: &IconStore,
    force_refresh: bool,
) -> Result<Vec<LucideIcon>, String> {
    let now = now_ms();
    if !force_refresh {
        if let Ok(guard) = mem.cached.lock() {
            if let Some((ts, icons)) = guard.as_ref() {
                if now - *ts < CACHE_DURATION_MS {
                    return Ok(icons.clone());
                }
            }
        }
        if let Ok(store) = sdk::read_store(ctx, STORE_NAME).await {
            let last_fetch = store.get("lastFetchTime").and_then(Value::as_i64).unwrap_or(0);
            if last_fetch > 0 && last_fetch <= now && now - last_fetch < CACHE_DURATION_MS {
                if let Some(icons) = read_cached_catalog(&store["catalog"]) {
                    if let Ok(mut guard) = mem.cached.lock() {
                        *guard = Some((last_fetch, icons.clone()));
                    }
                    return Ok(icons);
                }
            }
        }
    }

    let (nodes_res, tags_res, cats_res) = tokio::join!(
        fetch_bytes(
            client,
            "https://lucide.dev/api/icon-nodes",
            "/api/icon-nodes",
            MAX_NODES_BYTES,
            "Lucide icon-nodes"
        ),
        fetch_bytes(
            client,
            "https://lucide.dev/api/tags",
            "/api/tags",
            MAX_META_BYTES,
            "Lucide tags"
        ),
        fetch_bytes(
            client,
            "https://lucide.dev/api/categories",
            "/api/categories",
            MAX_META_BYTES,
            "Lucide categories"
        ),
    );
    let (nodes, tags, categories) = (nodes_res?, tags_res?, cats_res?);
    let icons = build_catalog(&nodes, &tags, &categories)?;
    if icons.is_empty() {
        return Err("Lucide icon catalog was empty".into());
    }
    if let Ok(mut guard) = mem.cached.lock() {
        *guard = Some((now, icons.clone()));
    }
    let catalog = json!({
        "nodes": String::from_utf8_lossy(&nodes),
        "tags": String::from_utf8_lossy(&tags),
        "categories": String::from_utf8_lossy(&categories),
    });
    let _ = sdk::update_store(ctx, STORE_NAME, move |store| {
        if let Some(fields) = store.as_object_mut() {
            fields.remove("icons");
        }
        store["catalog"] = catalog;
        store["lastFetchTime"] = json!(now);
        Ok(())
    })
    .await;
    Ok(icons)
}

pub fn filter_icons<'a>(icons: &'a [LucideIcon], query: &str) -> Vec<&'a LucideIcon> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return icons.iter().collect();
    }
    let needle = trimmed.to_lowercase();
    icons
        .iter()
        .filter(|icon| {
            icon.name.to_lowercase().contains(&needle)
                || icon
                    .keywords
                    .iter()
                    .any(|kw| kw.to_lowercase().contains(&needle))
        })
        .collect()
}

pub fn format_icon_name(name: &str, pascal_case: bool) -> String {
    if pascal_case {
        to_pascal_case(name)
    } else {
        name.to_string()
    }
}

pub fn format_component(name: &str) -> String {
    format!("<{} />", to_pascal_case(name))
}

fn color_hex(color_name: &str) -> (&'static str, &'static str) {
    COLORS
        .iter()
        .find(|(name, _, _)| *name == color_name)
        .map(|(_, light, dark)| (*light, *dark))
        .unwrap_or(("#111827", "#FFFFFF"))
}

pub async fn handle(
    ctx: &ExtensionContext,
    client: &Client,
    mem: &IconStore,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if command != "index" {
        return Err("Unknown command".into());
    }

    if operation == RUN {
        state["color"] = json!("PrimaryText");
        state["limit"] = json!(PAGE_SIZE);
    } else if operation == SEARCH {
        state["limit"] = json!(PAGE_SIZE);
    } else if operation == LOAD_MORE {
        let current = state["limit"].as_u64().unwrap_or(PAGE_SIZE as u64);
        state["limit"] = json!(current + PAGE_SIZE as u64);
    }

    if operation == ACTION {
        let verb = ui::text(route, "verb");
        if verb == "select-color" {
            let chosen = payload["formValues"]["value"]
                .as_str()
                .unwrap_or("PrimaryText");
            let valid = COLORS
                .iter()
                .find(|(name, _, _)| *name == chosen)
                .map(|(name, _, _)| *name)
                .unwrap_or("PrimaryText");
            state["color"] = json!(valid);
            state["limit"] = json!(PAGE_SIZE);
        } else {
            let icons = load_icons(ctx, client, mem, false).await?;
            let target_name = route["value"].as_str().unwrap_or_default();
            let icon = icons
                .iter()
                .find(|i| i.name == target_name)
                .ok_or("Selected icon is no longer available")?;
            let pascal_case = ui::pref_bool(&state["preferences"], "pascalCaseName", false);

            match verb {
                "copy-name" => {
                    let out = format_icon_name(&icon.name, pascal_case);
                    ui::copy_text(ctx, &out).await?;
                    let mut reply = sdk::unchanged();
                    reply["effects"] = json!([ui::hud("Copied Name", Some(&out))]);
                    return Ok(reply);
                }
                "copy-svg" => {
                    let svg = build_full_svg(icon);
                    ui::copy_text(ctx, &svg).await?;
                    let mut reply = sdk::unchanged();
                    reply["effects"] = json!([ui::hud("Copied SVG", Some(&icon.name))]);
                    return Ok(reply);
                }
                "paste-svg" => {
                    let svg = build_full_svg(icon);
                    ui::paste_text(ctx, &svg).await?;
                    let mut reply = sdk::unchanged();
                    reply["effects"] = json!([ui::hud("Pasted SVG", Some(&icon.name))]);
                    return Ok(reply);
                }
                "copy-component" => {
                    let comp = format_component(&icon.name);
                    ui::copy_text(ctx, &comp).await?;
                    let mut reply = sdk::unchanged();
                    reply["effects"] = json!([ui::hud("Copied Component", Some(&comp))]);
                    return Ok(reply);
                }
                "open-in-browser" => {
                    let url = icon_browser_url(&icon.name);
                    ui::open_url(ctx, &url).await?;
                    return Ok(sdk::unchanged());
                }
                _ => return Err("Unknown action".into()),
            }
        }
    }

    let force_refresh = operation == REFRESH;
    match load_icons(ctx, client, mem, force_refresh).await {
        Ok(icons) => render(state, &icons, None),
        Err(err) => render(state, &[], Some(&err)),
    }
}

fn render(state: &mut Value, icons: &[LucideIcon], error: Option<&str>) -> CoreResult {
    let query = ui::text(state, "query");
    let primary_action = ui::pref_str(&state["preferences"], "primaryAction", "copy-name");
    let color_name = ui::pref_str(state, "color", "PrimaryText");
    let (light_hex, dark_hex) = color_hex(color_name);
    let limit = state["limit"].as_u64().unwrap_or(PAGE_SIZE as u64) as usize;

    let filtered = filter_icons(icons, query);
    let total = filtered.len();
    let take_count = total.min(limit);
    let has_more = total > take_count;

    let mut view = ui::View::default();
    let selector_id = view.dropdown_callback("select-color");

    let copy_svg_shortcut = (ui::shortcut_mods(), "c");
    let paste_svg_shortcut = (ui::shortcut_shift_mods(), "v");
    let copy_comp_shortcut = (ui::shortcut_shift_mods(), "c");
    let open_shortcut = (ui::shortcut_mods(), "o");

    let mut children = Vec::new();
    let mut effects = Vec::new();

    if let Some(err) = error {
        effects.push(ui::toast("failure", "Failed to Load Lucide Icons", Some(err)));
        children.push(ui::node(
            "Grid.EmptyView",
            json!({
                "icon": "Warning",
                "title": "Could not load Lucide icons",
                "description": err
            }),
            vec![],
        ));
    } else if filtered.is_empty() {
        children.push(ui::node(
            "Grid.EmptyView",
            json!({
                "icon": "MagnifyingGlass",
                "title": "No Icons Found",
                "description": "Try a different keyword or tag."
            }),
            vec![],
        ));
    } else {
        let items: Vec<Value> = filtered[..take_count]
            .iter()
            .map(|icon| {
                let mut pairs = [
                    (
                        "copy-name",
                        view.action_full(
                            "Copy Name",
                            "Action.CopyToClipboard",
                            None,
                            None,
                            None,
                            "copy-name",
                            json!(icon.name),
                        ),
                    ),
                    (
                        "copy-svg",
                        view.action_full(
                            "Copy SVG",
                            "Action.CopyToClipboard",
                            None,
                            None,
                            Some(copy_svg_shortcut),
                            "copy-svg",
                            json!(icon.name),
                        ),
                    ),
                    (
                        "paste-svg",
                        view.action_full(
                            "Paste SVG",
                            "Action.Paste",
                            None,
                            None,
                            Some(paste_svg_shortcut),
                            "paste-svg",
                            json!(icon.name),
                        ),
                    ),
                    (
                        "copy-component",
                        view.action_full(
                            "Copy Component",
                            "Action.CopyToClipboard",
                            None,
                            None,
                            Some(copy_comp_shortcut),
                            "copy-component",
                            json!(icon.name),
                        ),
                    ),
                    (
                        "open-in-browser",
                        view.action_full(
                            "Open In Browser",
                            "Action.OpenInBrowser",
                            None,
                            None,
                            Some(open_shortcut),
                            "open-in-browser",
                            json!(icon.name),
                        ),
                    ),
                ];
                if let Some(pos) = pairs.iter().position(|(key, _)| *key == primary_action) {
                    pairs.swap(0, pos);
                }
                let action_ids: Vec<String> = pairs.into_iter().map(|(_, id)| id).collect();

                let content = if icon.inner_svg.len() <= MAX_PREVIEW_SVG_BYTES {
                    if light_hex == dark_hex {
                        json!({
                            "value": {
                                "source": build_preview_data_uri(&icon.inner_svg, dark_hex)
                            }
                        })
                    } else {
                        json!({
                            "value": {
                                "source": {
                                    "light": build_preview_data_uri(&icon.inner_svg, light_hex),
                                    "dark": build_preview_data_uri(&icon.inner_svg, dark_hex)
                                }
                            }
                        })
                    }
                } else {
                    json!({})
                };

                ui::node(
                    "Grid.Item",
                    json!({
                        "id": icon.name,
                        "title": icon.name,
                        "keywords": icon.keywords,
                        "content": content,
                        "actionIds": action_ids
                    }),
                    vec![],
                )
            })
            .collect();

        children.push(ui::node(
            "Grid.Section",
            json!({"title": "Results", "subtitle": total.to_string()}),
            items,
        ));
    }

    let dropdown_items: Vec<Value> = COLORS
        .iter()
        .map(|(name, _, hex)| {
            ui::node(
                "List.Dropdown.Item",
                json!({
                    "title": name,
                    "value": name,
                    "icon": {"source": "Circle", "tintColor": hex}
                }),
                vec![],
            )
        })
        .collect();

    let accessory = ui::node(
        "List.Dropdown",
        json!({
            "actionId": selector_id,
            "tooltip": "Change Color",
            "value": color_name
        }),
        dropdown_items,
    );

    Ok(view.finish_with_effects(
        state,
        "Search Icons",
        "Grid",
        json!({
            "columns": 8,
            "inset": "large",
            "navigationTitle": "Search Icons",
            "searchText": query,
            "searchBarPlaceholder": "Search Icons...",
            "filtering": false,
            "__hasServerSearch": true,
            "__hasMore": has_more,
            "pagination": {"hasMore": has_more},
            "throttle": true,
            "searchBarAccessory": accessory
        }),
        children,
        effects,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_conversions_match_upstream() {
        assert_eq!(to_kebab_case("arrowUpRight"), "arrow-up-right");
        assert_eq!(to_kebab_case("a-arrow-down"), "a-arrow-down");
        assert_eq!(to_pascal_case("a-arrow-down"), "AArrowDown");
        assert_eq!(to_pascal_case("alarm-clock-check"), "AlarmClockCheck");
        assert_eq!(format_component("alarm-clock-check"), "<AlarmClockCheck />");
    }

    #[test]
    fn build_catalog_and_svg_reject_unsafe_tags_and_attrs() {
        let nodes = br##"{
            "home": [
                ["path", {"d": "M3 9l9-7 9 7v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z", "onload": "alert(1)"}],
                ["polyline", {"points": "9 22 9 12 15 12 15 22", "fill": "url(https://example.invalid/paint.svg)", "stroke": "#123"}]
            ],
            "evil": [
                ["script", {"type": "text/javascript"}]
            ]
        }"##;
        let tags = br#"{"home": ["house", "building"], "evil": ["bad"]}"#;
        let cats = br#"{"home": ["buildings"], "evil": ["security"]}"#;
        let catalog = build_catalog(nodes, tags, cats).unwrap();
        assert_eq!(catalog.len(), 1);
        assert_eq!(catalog[0].name, "home");
        assert_eq!(catalog[0].keywords, vec!["house", "building", "buildings"]);
        let svg = build_full_svg(&catalog[0]);
        assert!(svg.contains("stroke=\"currentColor\""));
        assert!(svg.contains("class=\"lucide lucide-home\""));
        assert!(!svg.contains("onload"));
        assert!(!svg.contains("script"));
        assert!(!svg.contains("example.invalid"));
        assert!(svg.contains("stroke=\"#123\""));
        let saved = json!({"nodes": std::str::from_utf8(nodes).unwrap(),
                           "tags": std::str::from_utf8(tags).unwrap(),
                           "categories": std::str::from_utf8(cats).unwrap()});
        assert_eq!(read_cached_catalog(&saved).unwrap(), catalog);
    }
}
