//! WordPress Plugins: the wordpress.org directory, with details and every released version.
use crate::kit::{self, Found, Spec};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.wordpress.org/plugins/info/1.2/";
const SPEC: Spec = Spec {
    title: "Search Plugins",
    placeholder: "Search for a plugin",
    hint: "The directory has no plugins to show",
};

fn read(reply: &Value) -> Result<Found, String> {
    let plugins = reply["plugins"].as_array().ok_or("WordPress.org returned an unexpected answer")?;
    let rows = plugins
        .iter()
        .filter(|plugin| !ui::text(plugin, "slug").is_empty())
        .map(|plugin| {
            let icons = &plugin["icons"];
            let icon = ["2x", "1x", "svg", "default"].iter().find_map(|size| web::safe_link(icons[*size].as_str()?));
            json!({
                "slug": kit::line(plugin, "slug", 200),
                "name": kit::plain(ui::text(plugin, "name"), 300),
                "author": kit::plain(ui::text(plugin, "author"), 200),
                "about": kit::plain(ui::text(plugin, "short_description"), 1000),
                "version": kit::line(plugin, "version", 60), "tested": kit::line(plugin, "tested", 60),
                "updated": kit::line(plugin, "last_updated", 60), "installs": plugin["active_installs"].as_u64(),
                "download": ui::text(plugin, "download_link"), "banner": ui::text(&plugin["banners"], "low"), "icon": icon,
            })
        })
        .collect();
    let page = |key: &str| reply["info"][key].as_u64().unwrap_or_default();
    Ok(Found { rows, more: page("page") < page("pages") })
}

async fn fetch(query: &str, page: u64) -> Result<Found, String> {
    let page = page.to_string();
    let url = kit::address(
        API,
        &[
            ("action", "query_plugins"),
            ("request[search]", query),
            ("request[page]", &page),
            ("request[per_page]", "24"),
            ("request[fields][banners]", "1"),
            // Long texts and the version lists of a whole page would be half a megabyte.
            ("request[fields][description]", "0"),
            ("request[fields][versions]", "0"),
            ("request[fields][ratings]", "0"),
        ],
    );
    web::Request::get(url).timeout(20).json().await.and_then(|reply| read(&reply))
}

async fn search(state: &mut Value) {
    let found = fetch(ui::text(state, "query"), 1).await;
    kit::keep(state, found);
}

/// WordPress.org rounds down: "80,000+", "5+ million".
fn installs(count: Option<u64>) -> String {
    match count {
        None => "Unknown".into(),
        Some(0) => "Fewer than 10".into(),
        Some(n @ 1..=999_999) => format!("{}+", kit::thousands(n)),
        Some(n) => format!("{}+ million", kit::thousands(n / 1_000_000)),
    }
}

fn draw(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let rows = kit::list(&state["rows"])
        .iter()
        .map(|plugin| {
            let mut actions = vec![view.action("Show Details", "details", plugin.clone())];
            let download = format!("Download Version {}", ui::text(plugin, "version"));
            kit::open(&mut view, &mut actions, &download, ui::text(plugin, "download"));
            let icon = plugin["icon"].as_str().unwrap_or("raycast-Plug");
            let (slug, count) = (ui::text(plugin, "slug"), installs(plugin["installs"].as_u64()));
            kit::row(slug, icon, &kit::short(ui::text(plugin, "name"), 70), "", &[ui::text(plugin, "author"), &count], actions)
        })
        .collect();
    let sections = kit::rows_for(state, rows);
    kit::results(view, state, &SPEC, sections, json!({}))
}

fn details(state: &mut Value) -> Value {
    state["screen"] = json!("details");
    let plugin = state["plugin"].clone();
    let slug = ui::text(&plugin, "slug");
    let mut view = ui::View::default();
    let mut actions = vec![];
    kit::open(&mut view, &mut actions, "Visit Plugin Page", &format!("https://wordpress.org/plugins/{}/", kit::path(slug)));
    actions.push(view.action("Show All Versions", "versions", Value::Null));
    actions.push(view.action("Copy Composer Package Name", "copy", format!("wpackagist-plugin/{slug}")));
    let download = format!("Download Version {}", ui::text(&plugin, "version"));
    kit::open(&mut view, &mut actions, &download, ui::text(&plugin, "download"));
    let markdown = format!(
        "# {}\n\nBy {}\n\n{}\n\n{}",
        ui::escape_markdown(ui::text(&plugin, "name")),
        ui::escape_markdown(ui::text(&plugin, "author")),
        kit::image(ui::text(&plugin, "banner")).unwrap_or_default(),
        ui::escape_markdown(ui::text(&plugin, "about"))
    );
    let updated = kit::day(ui::text(&plugin, "updated")).map_or("Unknown".into(), |day| kit::ago(day, kit::today()));
    let metadata = vec![
        kit::label("Detail", "Version", ui::text(&plugin, "version")),
        kit::label("Detail", "Tested up to", &format!("WordPress {}", ui::text(&plugin, "tested"))),
        kit::label("Detail", "Last updated", &updated),
        kit::label("Detail", "Active installations", &installs(plugin["installs"].as_u64())),
    ];
    kit::detail(view, state, ui::text(&plugin, "name"), &markdown, metadata, actions)
}

/// The releases, newest first, and the development version at the end.
fn releases(reply: &Value) -> Result<Vec<Value>, String> {
    if !reply["slug"].is_string() {
        return Err("WordPress.org returned an unexpected answer".into());
    }
    // A plugin without releases has an empty list instead of an object.
    let mut found: Vec<(&String, &str)> =
        reply["versions"].as_object().into_iter().flatten().filter_map(|(v, url)| Some((v, url.as_str()?))).collect();
    found.sort_by(|a, b| (a.0 == "trunk").cmp(&(b.0 == "trunk")).then_with(|| kit::version_order(b.0, a.0)));
    Ok(found.into_iter().map(|(version, url)| json!({"version": ui::clean_line(version, 100), "url": url})).collect())
}

async fn load_versions(state: &mut Value) {
    let slug = ui::text(&state["plugin"], "slug").to_owned();
    let url = kit::address(
        API,
        &[
            ("action", "plugin_information"),
            ("request[slug]", &slug),
            ("request[fields][versions]", "1"),
            ("request[fields][sections]", "0"),
        ],
    );
    let found = web::Request::get(url).timeout(20).json().await.and_then(|reply| releases(&reply));
    (state["versions"], state["problem"]) = match found {
        Ok(versions) => (json!(versions), Value::Null),
        Err(reason) => (json!([]), json!(reason)),
    };
}

fn versions(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let slug = ui::text(&state["plugin"], "slug").to_owned();
    if let Some(reason) = state["problem"].as_str() {
        let problem = ui::empty("List.EmptyView", "Could not load the versions", reason, &[]);
        return kit::sublist(view, state, "Versions", false, vec![problem], json!({}));
    }
    let filter = ui::text(state, "filter");
    let found: Vec<&Value> =
        kit::list(&state["versions"]).iter().filter(|v| kit::matches(filter, &[ui::text(v, "version")])).collect();
    let (total, limit) = (found.len(), kit::shown(state));
    let rows: Vec<Value> = found
        .into_iter()
        .take(limit)
        .map(|release| {
            let version = ui::text(release, "version");
            let trunk = version == "trunk";
            let mut actions = vec![];
            kit::open(&mut view, &mut actions, "Download Version", ui::text(release, "url"));
            let wanted = if trunk { "dev-trunk" } else { version };
            actions.push(view.action("Copy Composer Package Entry", "copy", format!("\"wpackagist-plugin/{slug}\": \"{wanted}\"")));
            kit::row(version, "raycast-Tag", version, if trunk { "Development version" } else { "" }, &[], actions)
        })
        .collect();
    let sections = if rows.is_empty() { vec![] } else { vec![ui::section(&slug, rows)] };
    kit::sublist(view, state, "Versions", total > limit, sections, json!({"searchBarPlaceholder": "Search for a version"}))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if kit::above(op, state) && op != kit::ACT {
        let listed = state["screen"] == "versions" && kit::narrow(op, payload, state);
        return Ok(if listed { versions(state) } else { sdk::unchanged() });
    }
    if kit::typing(op, payload, state).await {
        search(state).await;
        return Ok(draw(state));
    }
    match op {
        kit::MORE => {
            let next = kit::next_page(state);
            let found = fetch(ui::text(state, "query"), next).await?;
            kit::append(state, found, "slug");
        }
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            match (verb.as_str(), ui::text(state, "screen")) {
                ("details", _) => {
                    state["plugin"] = data;
                    return Ok(details(state));
                }
                ("versions", _) => {
                    kit::enter(state, "versions");
                    load_versions(state).await;
                    return Ok(versions(state));
                }
                ("refresh", "versions") => {
                    load_versions(state).await;
                    return Ok(versions(state));
                }
                ("back", "versions") | ("refresh", "details") => return Ok(details(state)),
                ("refresh", _) => search(state).await,
                _ => state["screen"] = json!("list"),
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
    fn installations_are_rounded_like_the_directory() {
        let said = [None, Some(0), Some(80_000), Some(1_000_000), Some(12_000_000)].map(installs);
        assert_eq!(said, ["Unknown", "Fewer than 10", "80,000+", "1+ million", "12+ million"]);
    }

    #[test]
    fn versions_are_newest_first_and_trunk_is_last() {
        let reply = json!({"slug": "x", "versions": {"trunk": "https://a.org/t", "1.9": "https://a.org/9", "1.10": "https://a.org/10", "bad": 7}});
        let names: Vec<_> = releases(&reply).unwrap().iter().map(|v| ui::text(v, "version").to_owned()).collect();
        assert_eq!(names, ["1.10", "1.9", "trunk"]);
        assert!(releases(&json!({"slug": "x", "versions": []})).unwrap().is_empty());
        assert!(releases(&json!({"error": "Plugin not found."})).is_err());
    }

    #[test]
    fn plugins_are_read_with_plain_texts() {
        let reply = json!({"info": {"page": 1, "pages": 2}, "plugins": [{"slug": "seo", "name": "SEO &#8211; fast",
            "author": "<a href=\"https://a.org\">Team</a>", "banners": [], "icons": {"1x": "https://a.org/i.png"}}, {}]});
        let found = read(&reply).unwrap();
        assert_eq!((found.rows.len(), found.more), (1, true));
        assert_eq!((ui::text(&found.rows[0], "name"), ui::text(&found.rows[0], "author")), ("SEO \u{2013} fast", "Team"));
        assert_eq!(found.rows[0]["icon"], "https://a.org/i.png");
        assert!(read(&json!({"error": "x"})).is_err());
    }
}
