//! Mozaika: the design system of a website, and a library of real product screens.
use crate::shared;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};
use url::Url;

const SITE: &str = "https://mozaika.design";
const ROLES: [(&str, &str); 6] =
    [("background", "Background"), ("text", "Text"), ("primary", "Primary"), ("accent", "Accent"), ("link", "Link"), ("button_bg", "Button")];

fn page(name: &str) -> String {
    format!("{SITE}/{name}")
}

/// `linear.app` or a full address becomes an address that can be decoded.
fn website(typed: &str) -> Option<String> {
    let typed = typed.trim();
    let full = if typed.contains("://") { typed.to_owned() } else { format!("https://{typed}") };
    let link = web::safe_link(&full)?;
    let named = Url::parse(&link).ok()?.host_str().is_some_and(|host| host.contains('.'));
    named.then_some(link)
}

fn host(link: &str) -> String {
    let host = Url::parse(link).ok().and_then(|url| url.host_str().map(str::to_owned));
    host.map_or_else(|| link.to_owned(), |host| host.trim_start_matches("www.").to_owned())
}

fn request(payload: &Value, address: String) -> web::Request {
    let token = ui::text(&payload["preferences"], "mozaikaToken").trim();
    let request = web::Request::get(address).header("Accept", "application/json");
    if token.is_empty() { request } else { request.bearer(token) }
}

// ---------------------------------------------------------------- decoding

/// The parts worth copying: without bookkeeping, and bounded in case the answer is huge.
fn cleaned(system: &Value) -> Value {
    let mut copy = system.clone();
    if let Some(fields) = copy.as_object_mut() {
        for noise in ["cached", "source", "confidence"] {
            fields.remove(noise);
        }
    }
    copy
}

fn pretty(system: &Value) -> String {
    serde_json::to_string_pretty(&cleaned(system)).unwrap_or_default()
}

/// Known colours by role: `(label, value)`.
fn colors(system: &Value) -> Vec<(&'static str, String)> {
    ROLES
        .iter()
        .filter_map(|(key, label)| {
            let value = ui::clean_line(system["colors"][key].as_str()?, 40);
            (!value.is_empty()).then_some((*label, value))
        })
        .collect()
}

fn agent_prompt(system: &Value) -> String {
    let name = ui::clean_line(ui::text(system, "site"), 120);
    let link = ui::text(system, "url");
    format!(
        "Build the interface in the visual style of {name} ({}). The JSON below is its measured design system. \
         Use each color for the role it is listed under, and keep the fonts, type sizes, spacing and corner radii. \
         If a value is missing, derive it from the ones given instead of inventing a new style.\n\n{}",
        host(link),
        pretty(system)
    )
}

fn joined(parts: impl Iterator<Item = String>) -> String {
    parts.filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn metadata(system: &Value) -> Value {
    let line = |value: &Value| ui::clean_line(value.as_str().unwrap_or_default(), 200);
    let roles = &system["font_roles"];
    let mut fonts = joined([line(&roles["heading"]), line(&roles["body"])].into_iter());
    if fonts.is_empty() {
        fonts = joined(shared::list(&system["fonts"]).iter().take(8).map(line));
    }
    let scale = [("h1", "H1"), ("h2", "H2"), ("body", "Body")].into_iter().map(|(key, label)| {
        let size = line(&system["type_scale"][key]);
        if size.is_empty() { size } else { format!("{label} {size}") }
    });
    let radius = match line(&system["radius"]) {
        empty if empty.is_empty() => line(&system["spacing"]["radius"]),
        radius => radius,
    };
    let mut node = shared::labels(
        "Detail",
        &[
            ("Scheme", line(&system["color_scheme"])),
            ("Fonts", fonts),
            ("Type scale", joined(scale)),
            ("Radius", radius),
            ("Framework", line(&system["framework"])),
        ],
    );
    if let Some(rows) = node["children"].as_array_mut() {
        let tags: Vec<Value> = colors(system)
            .into_iter()
            .map(|(label, color)| ui::node("Detail.Metadata.TagList.Item", json!({"text": format!("{label} {color}"), "color": color}), vec![]))
            .collect();
        if !tags.is_empty() {
            rows.push(ui::node("Detail.Metadata.TagList", json!({"title": "Colors"}), tags));
        }
        if let Some(link) = web::safe_link(ui::text(system, "url")) {
            rows.push(ui::node("Detail.Metadata.Link", json!({"title": "Source", "target": link, "text": host(&link)}), vec![]));
        }
    }
    node
}

enum Decoded {
    System(Value),
    Limit,
    Failed(String),
}

async fn decode(payload: &Value, site: &str) -> Decoded {
    let address = format!("{SITE}/api/decode?url={}", sdk::encode_component(site));
    let reply = match request(payload, address).timeout(80).send().await {
        Ok(reply) => reply,
        Err(reason) => return Decoded::Failed(reason),
    };
    if reply.status == 429 {
        return Decoded::Limit;
    }
    // The service explains a site it cannot decode in `detail`, with a 5xx status.
    let said = reply.json().ok().map(|data| ui::clean_line(ui::text(&data, "detail"), 300)).unwrap_or_default();
    if !reply.ok() && !said.is_empty() && reply.status != 401 {
        return Decoded::Failed(said);
    }
    match reply.success().and_then(|reply| reply.json()) {
        Ok(system) if system.is_object() && system["colors"].is_object() => Decoded::System(system),
        Ok(_) => Decoded::Failed("Mozaika found no design system on that page. Try its home page.".into()),
        Err(reason) => Decoded::Failed(reason),
    }
}

fn show(payload: &Value, state: &mut Value, found: Decoded) -> Value {
    let site = ui::text(state, "site").to_owned();
    let mut view = View::default();
    let empty = match found {
        Decoded::System(system) => {
            let mut ids = vec![view.action("Copy Agent Prompt", "copy", agent_prompt(&system)), view.action("Copy Design System as JSON", "copy", pretty(&system))];
            ids.push(view.action(&format!("Open {}", host(&site)), "open", site.as_str()));
            ids.push(view.action("Open Mozaika Library", "open", page("browse")));
            ids.push(view.action("See Mozaika Plans", "open", page("pricing")));
            ids.push(view.action("Decode Again", "refresh", Value::Null));
            let name = ui::clean_line(ui::text(&system, "site"), 120);
            let mut text = format!("# {}\n\n", ui::escape_markdown(if name.is_empty() { &site } else { &name }));
            let table = colors(&system);
            if !table.is_empty() {
                text.push_str("| Role | Color |\n| --- | --- |\n");
                table.iter().for_each(|(label, color)| text.push_str(&format!("| {label} | {} |\n", ui::escape_markdown(color))));
            }
            // A fence inside the data must not end the code block.
            let code = ui::bounded(&pretty(&system), 40_000).replace("```", "'''");
            text.push_str(&format!("\n## Design system\n\n```json\n{code}\n```"));
            let mut root = ui::node("Detail", json!({"markdown": text, "actionIds": ids}), vec![]);
            root["metadata"] = metadata(&system);
            return shared::finish(view, state, &format!("Design of {}", host(&site)), root);
        }
        Decoded::Limit => {
            let ids = vec![view.action("See Mozaika Plans", "open", page("pricing")), view.action("Get a Token", "open", page("connect"))];
            let text = if ui::text(&payload["preferences"], "mozaikaToken").trim().is_empty() {
                "The free decodes for today are used up. Try again tomorrow, or enter a Mozaika token in the extension settings."
            } else {
                "Mozaika does not accept more decodes today. Check your token in the extension settings."
            };
            shared::nothing(&mut view, false, "Daily limit reached", text, ids)
        }
        Decoded::Failed(reason) => {
            let ids = vec![view.action("Open the Site", "open", site.as_str()), view.action("Open Mozaika", "open", page("browse"))];
            shared::nothing(&mut view, false, &format!("Could not decode {}", host(&site)), &reason, ids)
        }
    };
    shared::finish(view, state, "Decode a Site", ui::node("List", json!({}), vec![empty]))
}

fn ask(state: &mut Value, typed: &str, problem: Option<&str>) -> Value {
    let mut view = View::default();
    let ids = [view.submit("Decode", "decode", Value::Null)];
    let mut fields = vec![ui::node("Form.TextField", json!({"id": "url", "title": "Site", "placeholder": "linear.app", "value": typed}), vec![])];
    if let Some(problem) = problem {
        fields.push(ui::node("Form.Description", json!({"text": problem}), vec![]));
    }
    shared::finish(view, state, "Decode a Site", ui::node("Form", json!({"actionIds": ids}), fields))
}

async fn start(payload: &Value, state: &mut Value, typed: &str) -> Value {
    let typed = ui::clean_line(typed, 2000);
    let Some(site) = website(&typed) else {
        return ask(state, &typed, (!typed.is_empty()).then_some("Enter an address such as linear.app or stripe.com."));
    };
    *state = json!({"site": site});
    let found = decode(payload, &site).await;
    show(payload, state, found)
}

// ---------------------------------------------------------------- library

fn reference(raw: &Value) -> Option<Value> {
    let slug = ui::text(raw, "slug");
    if slug.is_empty() || slug.len() > 200 || !slug.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) {
        return None;
    }
    let picture = ["thumb", "thumbnail"].iter().map(|key| ui::text(raw, key)).find(|link| !link.is_empty());
    let picture = picture.and_then(|link| Url::parse(SITE).ok()?.join(link).ok()).filter(|link| link.scheme() == "https");
    Some(json!({
        "slug": slug,
        "title": ui::clean_line(ui::text(raw, "title"), 200),
        "site": ui::clean_line(ui::text(raw, "site"), 100),
        "visit": website(ui::text(raw, "site_url")),
        "image": picture.map(String::from),
    }))
}

async fn library(payload: &Value, state: &mut Value) -> Value {
    let query = ui::text(state, "query").to_owned();
    let address = format!("{SITE}/api/inspirations?limit=30&kind=page&q={}", sdk::encode_component(&query));
    let found = request(payload, address).timeout(18).json().await;
    let found = found.and_then(|data| data.as_array().cloned().ok_or_else(|| "Mozaika answered in a new format".into()));
    let mut view = View::default();
    let tiles = match found {
        Err(reason) => vec![shared::nothing(&mut view, true, "Could not load the library", &reason, vec![])],
        Ok(rows) => {
            let mut tiles = vec![];
            for item in rows.iter().take(60).filter_map(reference) {
                let link = page(&format!("inspiration/{}", ui::text(&item, "slug")));
                let mut ids = vec![view.action("Open in Mozaika", "open", link.as_str())];
                if let Some(visit) = item["visit"].as_str() {
                    ids.push(view.action(&format!("Visit {}", ui::text(&item, "site")), "open", visit));
                }
                ids.push(view.action("Copy Screen Link", "copy", link));
                ids.push(view.action("Browse the Full Library", "open", page("browse")));
                ids.push(view.action("See Mozaika Plans", "open", page("pricing")));
                let props = json!({"id": item["slug"], "title": item["site"], "subtitle": item["title"], "content": item["image"], "actionIds": ids});
                tiles.push(ui::node("Grid.Item", props, vec![]));
            }
            if tiles.is_empty() {
                let text = "Try a kind of page, such as pricing or dashboard, or a product name.";
                tiles.push(shared::nothing(&mut view, true, "No screens found", text, vec![]));
            }
            tiles
        }
    };
    let props = json!({
        "columns": 3,
        "searchBarPlaceholder": "Search product screens: pricing, dashboard, onboarding",
        "__hasServerSearch": true,
        "filtering": false,
    });
    shared::finish(view, state, "Design References", ui::node("Grid", props, tiles))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match (command, op) {
        ("decode-site", "extension:run-command") => {
            let typed = ui::text(&payload["argumentValues"], "url");
            Ok(start(payload, state, typed).await)
        }
        ("search-references", "extension:run-command") => {
            *state = json!({"query": ui::clean_line(ui::text(payload, "searchText"), 200)});
            Ok(library(payload, state).await)
        }
        ("search-references", "extension:search-text-changed") => {
            tokio::time::sleep(Duration::from_millis(300)).await;
            state["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 200));
            Ok(library(payload, state).await)
        }
        (_, "extension:invoke-action") => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(done) = shared::common(ctx, &verb, &data).await {
                return done;
            }
            match (command, verb.as_str()) {
                ("search-references", _) => Ok(library(payload, state).await),
                (_, "decode") => Ok(start(payload, state, ui::text(&payload["formValues"], "url")).await),
                (_, "refresh") => {
                    let site = ui::text(state, "site").to_owned();
                    Ok(start(payload, state, &site).await)
                }
                _ => Ok(sdk::unchanged()),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_sites_become_addresses() {
        assert_eq!(website(" linear.app ").as_deref(), Some("https://linear.app/"));
        assert_eq!(website("http://a.b/c").as_deref(), Some("http://a.b/c"));
        assert!(website("пример.рф").is_some_and(|link| link.starts_with("https://xn--")));
        for bad in ["", "localhost", "javascript:alert(1)", "file:///c:/x", "two words", &"a".repeat(9000)] {
            assert_eq!(website(bad), None, "{bad:.30}");
        }
        assert_eq!((host("https://www.stripe.com/x"), host("oops")), ("stripe.com".into(), "oops".into()));
    }

    #[test]
    fn a_design_system_is_summed_up() {
        let system = json!({
            "site": "Линия", "url": "https://linear.app", "cached": true, "source": "x", "confidence": 1,
            "colors": {"background": "#000", "primary": "#5E6AD2", "text": null}, "fonts": ["Inter", "Mono"],
            "type_scale": {"h1": "64px"}, "spacing": {"radius": "8px"},
        });
        assert_eq!(colors(&system), [("Background", "#000".into()), ("Primary", "#5E6AD2".into())]);
        let copy = agent_prompt(&system);
        assert!(copy.contains("Линия (linear.app)") && copy.contains("#5E6AD2") && !copy.contains("confidence") && !copy.contains("cached"));
        let shown = metadata(&system).to_string();
        assert!(["Inter · Mono", "H1 64px", "8px", "Background #000"].iter().all(|part| shown.contains(part)), "{shown}");
        metadata(&json!({"colors": [], "fonts": 5}));
    }

    #[test]
    fn unusable_references_are_dropped() {
        for slug in ["", "../x", "a b", "экран"] {
            assert!(reference(&json!({"slug": slug})).is_none());
        }
        let kept = reference(&json!({"slug": "a-1", "thumb": "", "thumbnail": "/api/files/x.webp", "site_url": "a.b"})).unwrap();
        assert_eq!((&kept["image"], &kept["visit"]), (&json!("https://mozaika.design/api/files/x.webp"), &json!("https://a.b/")));
        assert_eq!(reference(&json!({"slug": "a", "thumb": "http://evil/x"})).unwrap()["image"], Value::Null);
    }
}
