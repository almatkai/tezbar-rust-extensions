//! Shields.io badges. A badge is a set of named settings that become an address; the address is
//! what people paste into a README. Each command keeps its last badge.
use crate::shared::{self, Memory, Place, ACT, DAY, MORE, REFRESH, RUN, SEARCH};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::{form_urlencoded, Url};

const STORE: &str = "badges";
const ICONS: &str = "https://cdn.jsdelivr.net/npm/simple-icons/";
const PAGE: usize = 60;
const STYLES: &[&str] = &["flat", "flat-square", "plastic", "for-the-badge", "social"];
const TYPES: &[&str] = &["json", "toml", "xml", "yaml"];
const SIZES: &[&str] = &["default", "auto"];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Dynamic,
    Endpoint,
    Social,
    Static,
}

impl Kind {
    fn of(command: &str) -> Option<Self> {
        Some(match command {
            "createDynamicBadge" => Self::Dynamic,
            "createEndpointBadge" => Self::Endpoint,
            "createSocialBadge" => Self::Social,
            "createStaticBadge" => Self::Static,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Dynamic => "dynamic",
            Self::Endpoint => "endpoint",
            Self::Social => "social",
            Self::Static => "static",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Dynamic => "Dynamic Badge",
            Self::Endpoint => "Endpoint Badge",
            Self::Social => "Social Badge",
            Self::Static => "Static Badge",
        }
    }

    /// The settings a person can type, with their label and an example.
    fn fields(self) -> &'static [(&'static str, &'static str, &'static str)] {
        const LABEL: (&str, &str, &str) = ("label", "Label", "The left part");
        const MESSAGE: (&str, &str, &str) = ("message", "Message", "The right part");
        const COLOR: (&str, &str, &str) = ("color", "Color", "blue, or 4C1");
        const LABEL_COLOR: (&str, &str, &str) = ("labelColor", "Label Color", "555");
        const LOGO_COLOR: (&str, &str, &str) = ("logoColor", "Logo Color", "white");
        const URL: (&str, &str, &str) = ("url", "URL", "https://example.com/data.json");
        match self {
            Self::Dynamic => &[
                URL,
                ("query", "Query", "$.version, or an XPath for XML"),
                ("prefix", "Prefix", "Text before the value"),
                ("suffix", "Suffix", "Text after the value"),
                LABEL,
                COLOR,
                LABEL_COLOR,
                LOGO_COLOR,
            ],
            Self::Endpoint => &[URL, LABEL, COLOR, LABEL_COLOR, LOGO_COLOR],
            Self::Social | Self::Static => &[LABEL, MESSAGE, COLOR, LABEL_COLOR, LOGO_COLOR],
        }
    }

    fn required(self, field: &str) -> bool {
        matches!((self, field), (Self::Dynamic, "url" | "query") | (Self::Endpoint, "url"))
    }

    /// The badge a command starts with. Keys that start with `$` do not go into the query.
    fn first(self) -> Value {
        match self {
            Self::Dynamic => json!({
                "$type": "json",
                "url": "https://github.com/raycast/extensions/raw/main/extensions/badges/package.json",
                "query": "$.title",
                "label": "Dynamic Badge",
            }),
            Self::Endpoint => json!({
                "url": "https://gist.githubusercontent.com/LitoMore/aae8985fe6c2b4429db05570247d2a7a/raw/endpoint-badge-example",
            }),
            Self::Social => json!({
                "$icon": {"title": "Raycast", "slug": "raycast", "hex": "FF6363"},
                "logo": "raycast", "label": "Raycast", "color": "FF6363", "logoColor": readable_on("FF6363"),
            }),
            Self::Static => json!({"label": "label", "message": "message", "color": "blue"}),
        }
    }

    fn documentation(self, badge: &Value) -> String {
        match self {
            Self::Dynamic => format!("https://shields.io/badges/dynamic-{}-badge", data_type(badge)),
            Self::Endpoint => "https://shields.io/badges/endpoint-badge".into(),
            Self::Social | Self::Static => "https://shields.io/badges".into(),
        }
    }
}

// ---------------------------------------------------------------- The address

fn data_type(badge: &Value) -> &'static str {
    let chosen = ui::text(badge, "$type");
    TYPES.iter().copied().find(|known| *known == chosen).unwrap_or("json")
}

/// The parts of `/badge/label-message-color`, where a dash and an underscore have a meaning.
fn path_part(text: &str) -> String {
    let text = text.replace('-', "--").replace('_', "__");
    sdk::encode_component(&text).replace('(', "%28").replace(')', "%29").replace('\'', "%27")
}

fn address(kind: Kind, badge: &Value) -> String {
    let in_path = matches!(kind, Kind::Social | Kind::Static);
    let base = match kind {
        Kind::Dynamic => format!("https://img.shields.io/badge/dynamic/{}", data_type(badge)),
        Kind::Endpoint => "https://img.shields.io/endpoint".into(),
        Kind::Social | Kind::Static => {
            let parts: Vec<String> =
                ["label", "message", "color"].iter().map(|key| ui::text(badge, key)).filter(|t| !t.is_empty()).map(path_part).collect();
            // One part alone needs an empty label before it.
            let lead = if parts.len() == 1 { "-" } else { "" };
            format!("https://img.shields.io/badge/{lead}{}", parts.join("-"))
        }
    };
    let mut query = form_urlencoded::Serializer::new(String::new());
    for key in ["url", "query", "prefix", "suffix", "label", "message", "color", "labelColor", "logo", "logoColor", "logoSize", "style"] {
        let value = ui::text(badge, key);
        if !value.is_empty() && !(in_path && matches!(key, "label" | "message" | "color")) {
            query.append_pair(key, value);
        }
    }
    let query = query.finish();
    if query.is_empty() { base } else { format!("{base}?{query}") }
}

/// Black or white, whichever can be read on the color.
fn readable_on(hex: &str) -> &'static str {
    let digits: Vec<u32> = hex.chars().filter_map(|c| c.to_digit(16)).collect();
    let (r, g, b) = match digits[..] {
        [r, g, b] => (r * 17, g * 17, b * 17),
        [r1, r2, g1, g2, b1, b2] => (r1 * 16 + r2, g1 * 16 + g2, b1 * 16 + b2),
        _ => return "fff",
    };
    if f64::from(299 * r + 587 * g + 114 * b) / 255_000.0 <= 0.69 { "fff" } else { "333" }
}

/// A color name or a hex value without `#`, the form that addresses use.
fn color(text: &str) -> Result<String, String> {
    let text = text.trim().trim_start_matches('#');
    if text.len() <= 40 && text.chars().all(|c| c.is_ascii_alphanumeric() || "(),.% ".contains(c)) {
        Ok(text.to_owned())
    } else {
        Err("A color is a name such as blue, or a hex value such as 4C1".into())
    }
}

fn set(badge: &mut Value, key: &str, value: &str) {
    if let Some(badge) = badge.as_object_mut() {
        if value.is_empty() {
            badge.remove(key);
        } else {
            badge.insert(key.into(), json!(value));
        }
    }
}

/// Takes over what was typed in the form. The badge changes only when all of it is usable.
fn edited(kind: Kind, badge: &Value, form: &Value) -> Result<Value, String> {
    let mut next = badge.clone();
    for (field, title, _) in kind.fields() {
        let Some(typed) = form[*field].as_str() else { continue };
        let typed = ui::clean_line(typed, 1000);
        if typed.is_empty() && kind.required(field) {
            return Err(format!("{title} is required"));
        }
        let value = match *field {
            "url" => web::safe_link(&typed).ok_or("The URL has to start with https://")?,
            name if name.to_lowercase().ends_with("color") => color(&typed)?,
            _ => typed,
        };
        set(&mut next, field, &value);
    }
    let choice = |name: &str, known: &[&str]| form[name].as_str().filter(|v| known.contains(v)).map(str::to_owned);
    if let Some(data) = choice("type", TYPES).filter(|_| kind == Kind::Dynamic) {
        set(&mut next, "$type", &data);
    }
    if let Some(size) = choice("logoSize", SIZES) {
        set(&mut next, "logoSize", if size == "default" { "" } else { &size });
    }
    if let Some(style) = choice("style", STYLES) {
        let before = ui::text(badge, "style").to_owned();
        let style = if style == "flat" { "" } else { &style };
        set(&mut next, "style", style);
        if kind == Kind::Social && before != style {
            restyle(&mut next);
        }
    }
    if matches!(kind, Kind::Social | Kind::Static) && ["label", "message"].iter().all(|key| ui::text(&next, key).is_empty()) {
        return Err("Type a label or a message".into());
    }
    Ok(next)
}

/// The social look has a second bubble for the message and draws the logo in its own color.
fn restyle(badge: &mut Value) {
    if ui::text(badge, "style") == "social" {
        if ui::text(badge, "message").is_empty() {
            set(badge, "message", "message");
        }
        set(badge, "logoColor", "");
    } else if badge["$icon"].is_object() {
        let shade = readable_on(ui::text(&badge["$icon"], "hex"));
        set(badge, "logoColor", shade);
    }
}

fn with_logo(kind: Kind, badge: &Value, icon: &Icon) -> Value {
    let mut next = badge.clone();
    next["$icon"] = json!({"title": icon.title, "slug": icon.slug, "hex": icon.hex});
    set(&mut next, "$embedded", "");
    set(&mut next, "logo", &icon.slug);
    if kind == Kind::Social {
        set(&mut next, "label", &icon.title);
        set(&mut next, "message", "");
        set(&mut next, "color", &icon.hex);
        set(&mut next, "labelColor", "");
        restyle(&mut next);
    } else {
        set(&mut next, "logoColor", "");
    }
    next
}

fn without_logo(badge: &Value) -> Value {
    let mut next = badge.clone();
    for key in ["$icon", "$embedded", "logo", "logoColor", "logoSize"] {
        set(&mut next, key, "");
    }
    next
}

// ---------------------------------------------------------------- Logos

#[derive(Debug)]
struct Icon {
    title: String,
    slug: String,
    hex: String,
    /// Other names, in lower case.
    also: String,
}

static LOGOS: Memory<Vec<Icon>> = Memory::new();

fn is_slug(text: &str) -> bool {
    !text.is_empty() && text.len() <= 100 && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn read_icons(bytes: &[u8]) -> Vec<Icon> {
    let data: Value = serde_json::from_slice(bytes).unwrap_or_default();
    // Older releases keep the list one level deeper.
    let entries = if data.is_array() { &data } else { &data["icons"] };
    let icon = |entry: &Value| {
        let (slug, hex) = (ui::text(entry, "slug"), ui::text(entry, "hex"));
        let title = ui::clean_line(ui::text(entry, "title"), 100);
        if !is_slug(slug) || title.is_empty() || hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let names = shared::list(&entry["aliases"]["aka"]).iter().filter_map(Value::as_str);
        let doubles = shared::list(&entry["aliases"]["dup"]).iter().map(|d| ui::text(d, "title"));
        let also = names.chain(doubles).collect::<Vec<_>>().join(" ").to_lowercase();
        Some(Icon { title, slug: slug.into(), hex: hex.into(), also })
    };
    shared::list(entries).iter().filter_map(icon).collect()
}

async fn logos(ctx: &ExtensionContext, force: bool) -> Result<shared::Loaded<Vec<Icon>>, String> {
    let key = ctx.paths.data_dir.display().to_string();
    LOGOS
        .load(&key, force, async {
            let request = web::Request::get(format!("{ICONS}data/simple-icons.json")).follow().timeout(30);
            let place = Place { folder: "logos", name: "list", max_age: 7 * DAY };
            let stored = shared::fetch(ctx, place, force, request, |bytes| !read_icons(bytes).is_empty()).await?;
            Ok((read_icons(&stored.bytes), stored.notice))
        })
        .await
}

fn matching<'a>(icons: &'a [Icon], query: &str) -> Vec<&'a Icon> {
    let query = query.trim().to_lowercase();
    let rank = |icon: &Icon| {
        let title = icon.title.to_lowercase();
        if title == query || icon.slug == query {
            Some(0)
        } else if title.starts_with(&query) || icon.slug.starts_with(&query) {
            Some(1)
        } else if title.contains(&query) || icon.slug.contains(&query) {
            Some(2)
        } else {
            icon.also.contains(&query).then_some(3)
        }
    };
    let mut found: Vec<(i32, &Icon)> = icons.iter().filter_map(|icon| Some((rank(icon)?, icon))).collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, icon)| icon).collect()
}

/// Puts the drawing itself into the badge, so that it does not depend on the logo's name.
async fn embedded(ctx: &ExtensionContext, badge: &Value) -> Result<Value, String> {
    let icon = &badge["$icon"];
    let slug = ui::text(icon, "slug");
    if !is_slug(slug) {
        return Err("Choose a logo first".into());
    }
    let is_drawing = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        text.trim_start().starts_with("<svg ") && text.trim_end().ends_with("</svg>") && !text.contains("<script")
    };
    let request = web::Request::get(format!("{ICONS}icons/{slug}.svg")).follow().limit(64 * 1024);
    let place = Place { folder: "drawings", name: slug, max_age: 30 * DAY };
    let stored = shared::fetch(ctx, place, false, request, is_drawing).await?;
    let chosen = color(ui::text(badge, "logoColor")).unwrap_or_default();
    let chosen = if chosen.is_empty() { ui::text(icon, "hex").to_owned() } else { chosen };
    let is_hex = matches!(chosen.len(), 3 | 6 | 8) && chosen.bytes().all(|b| b.is_ascii_hexdigit());
    let fill = if is_hex { format!("#{chosen}") } else { chosen };
    let drawing = String::from_utf8_lossy(&stored.bytes).replacen("<svg ", &format!("<svg fill=\"{fill}\" "), 1);
    let mut next = badge.clone();
    set(&mut next, "logo", &format!("data:image/svg+xml;base64,{}", STANDARD.encode(drawing)));
    set(&mut next, "$embedded", "yes");
    Ok(next)
}

// ---------------------------------------------------------------- The command

async fn save(ctx: &ExtensionContext, kind: Kind, badge: &Value) -> Result<(), String> {
    let badge = badge.clone();
    sdk::update_store(ctx, STORE, move |store| {
        store[kind.name()] = badge;
        Ok(())
    })
    .await
    .map(|_| ())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let kind = Kind::of(command).ok_or("Unknown command")?;
    let mut force = false;
    match op {
        RUN => {
            // A store that cannot be read only means starting with the first badge.
            let stored = sdk::read_store(ctx, STORE).await.unwrap_or_default();
            let badge = Some(stored[kind.name()].clone()).filter(Value::is_object).unwrap_or_else(|| kind.first());
            *state = json!({"badge": badge, "screen": "badge", "query": "", "shown": PAGE});
        }
        SEARCH => {
            state["query"] = json!(shared::typed(payload));
            state["shown"] = json!(PAGE);
        }
        MORE => state["shown"] = json!(state["shown"].as_u64().unwrap_or(0).saturating_add(PAGE as u64)),
        REFRESH => force = true,
        ACT => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if verb == "refresh" {
                    force = true;
                } else if let Some(done) = act(ctx, kind, (&verb, &data), payload, state).await? {
                    return Ok(done);
                }
            }
        }
        _ => {}
    }
    match ui::text(state, "screen") {
        "form" => Ok(form(kind, state)),
        "logos" => Ok(logo_list(ctx, force, state).await),
        _ => Ok(preview(kind, state)),
    }
}

/// Runs an action. `None` means that the current screen is drawn again.
async fn act(
    ctx: &ExtensionContext,
    kind: Kind,
    (verb, data): (&str, &Value),
    payload: &Value,
    state: &mut Value,
) -> Result<Option<Value>, String> {
    let badge = state["badge"].clone();
    let next = match verb {
        "copy-badge" => {
            let reply = ui::copy_text(ctx, &address(kind, &badge), "Badge URL copied").await?;
            if payload["preferences"]["resetOnCopy"] != true {
                return Ok(Some(reply));
            }
            state["badge"] = kind.first();
            save(ctx, kind, &state["badge"]).await?;
            let mut view = preview(kind, state);
            view["effects"] = reply["effects"].clone();
            return Ok(Some(view));
        }
        "screen" => {
            state["screen"] = data.clone();
            state["query"] = json!("");
            state["shown"] = json!(PAGE);
            return Ok(None);
        }
        "submit" => {
            let next = edited(kind, &badge, &payload["formValues"])?;
            // The color is part of an embedded drawing.
            let redraw = next["$embedded"].is_string() && next["logoColor"] != badge["logoColor"];
            if redraw { embedded(ctx, &next).await? } else { next }
        }
        "logo" => {
            let logos = logos(ctx, false).await?;
            let icon = logos.data.iter().find(|icon| data == icon.slug.as_str()).ok_or("This logo is no longer listed")?;
            with_logo(kind, &badge, icon)
        }
        "remove-logo" => without_logo(&badge),
        "embed" if badge["$embedded"].is_string() => {
            let mut next = badge.clone();
            set(&mut next, "logo", ui::text(&badge["$icon"], "slug"));
            set(&mut next, "$embedded", "");
            next
        }
        "embed" => embedded(ctx, &badge).await?,
        "reset" => kind.first(),
        _ => return shared::common(ctx, verb, data).await.transpose(),
    };
    save(ctx, kind, &next).await?;
    state["badge"] = next;
    state["screen"] = json!("badge");
    Ok(None)
}

// ---------------------------------------------------------------- Screens

fn preview(kind: Kind, state: &mut Value) -> Value {
    let badge = state["badge"].clone();
    let link = address(kind, &badge);
    let mut view = ui::View::default();
    let mut ids = vec![
        view.action("Copy URL to Clipboard", "copy-badge", Value::Null),
        view.action("Edit Badge", "screen", "form"),
        view.action("Choose Logo", "screen", "logos"),
    ];
    let has_icon = badge["$icon"].is_object();
    if has_icon {
        let title = if badge["$embedded"].is_string() { "Use Logo Name" } else { "Embed Logo as Base64" };
        ids.push(view.action(title, "embed", Value::Null));
        ids.push(view.action("Remove Logo", "remove-logo", Value::Null));
    }
    if let Ok(model) = Url::parse_with_params("https://3d.shields.io", [("badgeUrl", &link)]) {
        ids.push(view.action("Get Badge3D Model", "open", String::from(model)));
    }
    ids.push(view.action("API Documentation", "open", kind.documentation(&badge)));
    ids.push(view.action("Reset", "reset", Value::Null));
    let markdown = format!("# {}\n\n![Badge]({link})\n\n{}", kind.title(), shared::code_block("markdown", &link));
    let mut rows = vec![];
    if kind == Kind::Dynamic {
        rows.push(shared::label("Detail", "Type", data_type(&badge)));
    }
    let shown = |key: &str| Some(ui::clean_line(ui::text(&badge, key), 200)).filter(|t| !t.is_empty()).unwrap_or("default".into());
    for (field, title, _) in kind.fields() {
        rows.push(shared::label("Detail", title, &shown(field)));
    }
    let logo = if has_icon { ui::text(&badge["$icon"], "title") } else { "none" };
    rows.push(shared::label("Detail", "Logo", logo));
    rows.push(shared::label("Detail", "Logo Size", &shown("logoSize")));
    let style = ui::text(&badge, "style");
    rows.push(shared::label("Detail", "Style", if style.is_empty() { "flat" } else { style }));
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    view.finish(state, kind.title(), root)
}

fn choices(id: &str, title: &str, selected: &str, options: &[&str]) -> Value {
    let items = options.iter().map(|value| ui::node("Form.Dropdown.Item", json!({"value": value, "title": value}), vec![])).collect();
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "value": selected}), items)
}

fn form(kind: Kind, state: &mut Value) -> Value {
    let badge = state["badge"].clone();
    let mut view = ui::View::default();
    let submit = view.submit("Save Badge", "submit", Value::Null);
    let back = view.callback("screen", "badge");
    let mut fields = vec![];
    if kind == Kind::Dynamic {
        fields.push(choices("type", "Type", data_type(&badge), TYPES));
    }
    for (field, title, example) in kind.fields() {
        let props = json!({
            "id": field, "title": title, "placeholder": example,
            "value": ui::text(&badge, field), "required": kind.required(field),
        });
        fields.push(ui::node("Form.TextField", props, vec![]));
    }
    let size = ui::text(&badge, "logoSize");
    fields.push(choices("logoSize", "Logo Size", if size.is_empty() { "default" } else { size }, SIZES));
    let style = ui::text(&badge, "style");
    fields.push(choices("style", "Style", if style.is_empty() { "flat" } else { style }, STYLES));
    fields.push(ui::node("Form.Description", json!({"text": "Colors are names such as blue, or hex values such as 4C1."}), vec![]));
    let root = ui::node("Form", json!({"actionIds": [submit], "backActionId": back}), fields);
    view.finish(state, &format!("Edit {}", kind.title()), root)
}

async fn logo_list(ctx: &ExtensionContext, force: bool, state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let shown = usize::try_from(state["shown"].as_u64().unwrap_or(PAGE as u64)).unwrap_or(PAGE);
    let mut view = ui::View::default();
    let mut more = false;
    let children = match logos(ctx, force).await {
        Err(reason) => vec![shared::trouble(&mut view, "The logo list did not load", &reason, &[])],
        Ok(loaded) => {
            let found = matching(&loaded.data, &query);
            more = found.len() > shown;
            let mut parts = vec![];
            if let Some(reason) = &loaded.notice {
                parts.push(shared::stale_row(&mut view, reason));
            }
            if found.is_empty() {
                let refresh = view.action("Refresh", "refresh", Value::Null);
                parts.push(ui::empty("List.EmptyView", "No such logo", "Try another brand name.", &[refresh]));
            } else {
                let rows = found.iter().take(shown).map(|icon| {
                    let ids = vec![
                        view.action("Use This Logo", "logo", icon.slug.as_str()),
                        view.action("Copy Logo Name", "copy", icon.slug.as_str()),
                        view.action("Refresh", "refresh", Value::Null),
                    ];
                    let color = format!("#{}", icon.hex);
                    let mut row = ui::list_item(&icon.slug, &icon.title, &icon.slug, Some(&color), ids);
                    row["props"]["icon"] = json!({"source": "Circle", "tintColor": color});
                    row
                });
                let rows = rows.collect();
                parts.push(ui::section(&format!("{} logos", found.len()), rows));
            }
            parts
        }
    };
    let mut root = shared::search_list("List", &query, "Search Simple Icons", children);
    root["props"]["__hasMore"] = json!(more);
    root["props"]["backActionId"] = json!(view.callback("screen", "badge"));
    view.finish(state, "Choose Logo", root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_badges_have_the_documented_addresses() {
        let link = |kind: Kind| address(kind, &kind.first());
        assert_eq!(link(Kind::Static), "https://img.shields.io/badge/label-message-blue");
        assert_eq!(link(Kind::Social), "https://img.shields.io/badge/Raycast-FF6363?logo=raycast&logoColor=fff");
        assert_eq!(
            link(Kind::Dynamic),
            "https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fgithub.com%2Fraycast%2Fextensions%2Fraw%2Fmain%2Fextensions%2Fbadges%2Fpackage.json&query=%24.title&label=Dynamic+Badge"
        );
        assert!(link(Kind::Endpoint).starts_with("https://img.shields.io/endpoint?url=https%3A%2F%2Fgist"));
    }

    #[test]
    fn labels_are_encoded_for_the_path() {
        let of = |badge: Value| address(Kind::Static, &badge);
        assert_eq!(of(json!({"label": "a-b_c d", "message": "50%", "color": "red"})), "https://img.shields.io/badge/a--b__c%20d-50%25-red");
        assert_eq!(of(json!({"message": "only"})), "https://img.shields.io/badge/-only");
        assert_eq!(of(json!({"label": "Привет", "message": "(🙂)"})), "https://img.shields.io/badge/%D0%9F%D1%80%D0%B8%D0%B2%D0%B5%D1%82-%28%F0%9F%99%82%29");
    }

    #[test]
    fn the_form_is_checked_before_it_changes_the_badge() {
        let badge = Kind::Dynamic.first();
        let form = json!({"type": "yaml", "url": "https://a.example/x", "query": "$.v", "label": "", "color": "#4c1", "style": "plastic", "logoSize": "auto"});
        let next = edited(Kind::Dynamic, &badge, &form).unwrap();
        assert_eq!(
            address(Kind::Dynamic, &next),
            "https://img.shields.io/badge/dynamic/yaml?url=https%3A%2F%2Fa.example%2Fx&query=%24.v&color=4c1&logoSize=auto&style=plastic"
        );
        let refused = |change: Value| edited(Kind::Dynamic, &badge, &change).unwrap_err();
        assert!(refused(json!({"url": "file:///x"})).contains("https://"));
        assert_eq!(refused(json!({"query": " "})), "Query is required");
        assert!(refused(json!({"color": "red\"><"})).contains("color"));
        assert!(edited(Kind::Static, &Kind::Static.first(), &json!({"label": "", "message": ""})).is_err());
    }

    #[test]
    fn the_social_style_changes_message_and_logo_color() {
        let badge = Kind::Social.first();
        let social = edited(Kind::Social, &badge, &json!({"style": "social"})).unwrap();
        assert_eq!((&social["message"], &social["logoColor"]), (&json!("message"), &Value::Null));
        let flat = edited(Kind::Social, &social, &json!({"style": "flat"})).unwrap();
        assert_eq!((&flat["style"], &flat["logoColor"]), (&Value::Null, &json!("fff")));
        assert_eq!((readable_on("FFFFFF"), readable_on("000"), readable_on("oops")), ("333", "fff", "fff"));
    }

    #[test]
    fn logos_are_read_and_found() {
        let icons = read_icons(
            json!([{"title": ".NET", "slug": "dotnet", "hex": "512BD4"}, {"title": "Dotenv", "slug": "dotenv", "hex": "ECD53F", "aliases": {"aka": ["Env File"]}},
                {"title": "Bad", "slug": "../x", "hex": "000000"}, {"title": "Bad", "slug": "bad", "hex": "\"/>"}, 7])
            .to_string()
            .as_bytes(),
        );
        assert_eq!(icons.len(), 2);
        let find = |query: &str| matching(&icons, query).iter().map(|i| i.slug.as_str()).collect::<Vec<_>>();
        assert_eq!((find("dotnet"), find("env file"), find("DOT").len()), (vec!["dotnet"], vec!["dotenv"], 2));
        assert!(find("логотип 🙂").is_empty() && read_icons(b"<html>").is_empty());
        let next = with_logo(Kind::Static, &Kind::Static.first(), &icons[0]);
        assert_eq!(address(Kind::Static, &next), "https://img.shields.io/badge/label-message-blue?logo=dotnet");
        assert_eq!(address(Kind::Static, &without_logo(&next)), "https://img.shields.io/badge/label-message-blue");
        let social = with_logo(Kind::Social, &Kind::Social.first(), &icons[1]);
        assert_eq!(address(Kind::Social, &social), "https://img.shields.io/badge/Dotenv-ECD53F?logo=dotenv&logoColor=333");
    }
}
