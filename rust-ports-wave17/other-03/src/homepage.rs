//! Homepage: the services and bookmarks of the user's own gethomepage.dev dashboard.
use crate::kit::{self, After, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::{Host, Url};

/// Groups can hold groups. The dashboard itself draws only a few levels.
const DEEPEST: usize = 8;
const MOST_ENTRIES: usize = 2000;

/// The address from the settings without a slash at its end.
fn base(payload: &Value) -> Result<String, Fault> {
    let raw = kit::setting(payload, "homepageUrl").ok_or_else(|| Fault::setup("Address Missing", "Enter the address of your Homepage in the extension settings."))?;
    let url = web::safe_link(raw).and_then(|url| Url::parse(&url).ok()).filter(|url| url.query().is_none() && url.fragment().is_none());
    let url = url.ok_or_else(|| Fault::setup("Address Not Usable", "The address of your Homepage must look like https://home.example.com or http://192.168.1.5:3000."))?;
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// The entries of all groups in the order of the dashboard, each with the name of its group.
fn entries(groups: &Value, list: &str) -> Option<Vec<Value>> {
    fn walk(groups: &[Value], list: &str, above: &str, depth: usize, found: &mut Vec<Value>) {
        for group in groups {
            let own = kit::show(&group["name"]);
            let name = if above.is_empty() { own } else { format!("{above} › {own}") };
            for entry in kit::array(&group[list]) {
                if found.len() < MOST_ENTRIES && entry.is_object() {
                    let text = |key: &str| kit::show(&entry[key]);
                    found.push(json!({
                        "group": name, "name": text("name"), "description": text("description"), "icon": text("icon"),
                        "abbr": text("abbr"), "href": web::safe_link(kit::text(entry, "href")),
                    }));
                }
            }
            if depth < DEEPEST {
                walk(kit::array(&group["groups"]), list, &name, depth + 1, found);
            }
        }
    }
    let mut found = vec![];
    walk(groups.as_array()?, list, "", 0, &mut found);
    Some(found)
}

/// Splits a colour from the end of a name like "home-#ff0000".
fn colored(name: &str) -> (&str, Option<&str>) {
    let color = name.rsplit_once("-#").filter(|(_, hex)| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()));
    color.map_or((name, None), |(name, hex)| (name, Some(hex)))
}

/// The picture behind an icon name of the dashboard, by the rules of its documentation.
fn icon(name: &str, base: &str) -> Option<Value> {
    let https = |url: &str| web::safe_link(url).filter(|url| url.starts_with("https://")).map(Value::String);
    if name.is_empty() {
        return None;
    }
    if name.contains("://") {
        return https(name);
    }
    if name.starts_with('/') {
        return https(&format!("{base}{name}"));
    }
    if let Some(name) = name.strip_prefix("si-") {
        let (name, color) = colored(name);
        let name = sdk::encode_component(name);
        return Some(match color {
            Some(hex) => json!(format!("https://cdn.simpleicons.org/{name}/{hex}")),
            None => json!({"source": {
                "light": format!("https://cdn.jsdelivr.net/npm/simple-icons@latest/icons/{name}.svg"),
                "dark": format!("https://cdn.simpleicons.org/{name}/white"),
            }}),
        });
    }
    if let Some(name) = name.strip_prefix("mdi-") {
        let (name, color) = colored(name);
        let picture = |hex: &str| format!("https://api.iconify.design/mdi/{}.svg?color=%23{hex}", sdk::encode_component(name));
        return Some(match color {
            Some(hex) => json!(picture(hex)),
            None => json!({"source": {"light": picture("000000"), "dark": picture("ffffff")}}),
        });
    }
    let (folder, name) = match name.strip_prefix("sh-") {
        Some(name) => ("selfhst/icons", name),
        None => ("walkxcode/dashboard-icons", name),
    };
    let (name, kind) = name.rsplit_once('.').filter(|(_, kind)| matches!(*kind, "png" | "svg" | "webp")).unwrap_or((name, "png"));
    Some(json!(format!("https://cdn.jsdelivr.net/gh/{folder}/{kind}/{}.{kind}", sdk::encode_component(name))))
}

/// The icon of a web site. Names that only exist in the user's own network are not sent anywhere.
fn favicon(href: &str) -> Option<Value> {
    let url = Url::parse(href).ok()?;
    let Host::Domain(host) = url.host()? else { return None };
    let (_, ending) = host.trim_end_matches('.').rsplit_once('.')?;
    let private = ["local", "lan", "home", "internal", "localhost", "arpa", "intranet", "private", "corp", "localdomain", "test"].contains(&ending);
    (!private).then(|| json!(format!("https://www.google.com/s2/favicons?sz=64&domain={}", sdk::encode_component(host))))
}

struct Homepage;

impl App for Homepage {
    fn home(&self, command: &str, _: &Value) -> Value {
        json!({"list": if command == "bookmarks" { "bookmarks" } else { "services" }})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let base = base(payload)?;
        let list = kit::text(screen, "list").to_owned();
        let reply = web::Request::get(format!("{base}/api/{list}")).header("Accept", "application/json").allow_http().follow().send().await?;
        if reply.status == 400 && reply.text().contains("Host validation") {
            let message = "Your Homepage refuses this address. Add it to HOMEPAGE_ALLOWED_HOSTS in the settings of the server.";
            return Err(Fault::titled("Address Not Allowed", message).link("Read About Host Validation", "https://gethomepage.dev/installation/#homepage_allowed_hosts"));
        }
        let found = entries(&kit::judge(&reply, "Your Homepage")?, &list);
        screen["entries"] = Value::Array(found.ok_or_else(|| kit::unreadable("Your Homepage"))?);
        screen["base"] = json!(base);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let bookmarks = screen["list"] == "bookmarks";
        let base = kit::text(screen, "base");
        let mut sections: Vec<(&str, Vec<Value>)> = vec![];
        for (index, entry) in kit::array(&screen["entries"]).iter().enumerate() {
            let (name, group, href) = (kit::text(entry, "name"), kit::text(entry, "group"), entry["href"].as_str());
            let site = if bookmarks { href.and_then(favicon) } else { None };
            let fallback = kit::icon(if bookmarks { "globe" } else { "square" }, "secondary");
            let actions = vec![
                match href {
                    Some(href) => kit::open(view, &format!("Open {name}"), href),
                    None => kit::open(view, "Open Homepage", base),
                },
                kit::refresh(view),
            ];
            let row = Row {
                id: &index.to_string(),
                title: name,
                subtitle: kit::text(entry, "description"),
                icon: icon(kit::text(entry, "icon"), base).or(site).unwrap_or(fallback),
                extras: vec![kit::text(entry, "abbr").to_owned()],
                actions,
            };
            match sections.last_mut().filter(|(last, _)| *last == group) {
                Some((_, rows)) => rows.push(row.build()),
                None => sections.push((group, vec![row.build()])),
            }
        }
        let mut nodes: Vec<Value> = sections
            .into_iter()
            .map(|(title, rows)| ui::node("List.Section", json!({"title": title, "subtitle": rows.len().to_string()}), rows))
            .collect();
        let title = if bookmarks { "Bookmarks" } else { "Services" };
        if nodes.is_empty() {
            let actions = [kit::open(view, "Open Homepage", base), kit::refresh(view)];
            nodes.push(kit::nothing(screen, &format!("No {title}"), "Your Homepage does not list any yet.", &actions));
        }
        (title.into(), kit::collection(screen, nodes, json!({"searchBarPlaceholder": format!("Search {}", title.to_lowercase())})))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Homepage, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let of = |url: &str| base(&json!({"preferences": {"homepageUrl": url}}));
        assert_eq!(of(" https://home.example.com/ ").unwrap(), "https://home.example.com");
        assert_eq!(of("http://192.168.1.5:3000/dash/").unwrap(), "http://192.168.1.5:3000/dash");
        for bad in ["", "home.example.com", "ftp://e.org", "https://u:p@e.org", "https://e.org/?a=1", "привет"] {
            assert!(of(bad).unwrap_err().settings, "{bad}");
        }
    }

    #[test]
    fn groups_inside_groups_are_found() {
        let inner = json!({"name": "Inner", "services": [{"name": "B", "href": "javascript:x"}]});
        let groups = json!([{"name": "Медиа 🎬", "services": [{"name": "A", "href": "https://a.org"}], "groups": [inner]}, null, 5]);
        let found = entries(&groups, "services").unwrap();
        assert_eq!((&found[0]["group"], &found[1]["group"]), (&json!("Медиа 🎬"), &json!("Медиа 🎬 › Inner")));
        assert_eq!((&found[0]["href"], &found[1]["href"]), (&json!("https://a.org/"), &Value::Null));
        assert!(entries(&json!({"error": 1}), "services").is_none());
        let mut deep = json!({"services": [{"name": "x"}]});
        for _ in 0..50 {
            deep = json!({"services": [{"name": "x"}], "groups": [deep]});
        }
        assert_eq!(entries(&json!([deep]), "services").map(|found| found.len()), Some(DEEPEST + 1));
    }

    #[test]
    fn icon_names() {
        let of = |name: &str| icon(name, "https://h.org").unwrap_or_default().to_string();
        assert_eq!(of("sonarr"), "\"https://cdn.jsdelivr.net/gh/walkxcode/dashboard-icons/png/sonarr.png\"");
        assert_eq!(of("sonarr.png"), of("sonarr"));
        assert!(of("sonarr.svg").contains("/svg/sonarr.svg") && of("sh-jellyfin").contains("selfhst/icons/png/jellyfin.png"));
        assert!(of("mdi-home-#F0D453").contains("mdi/home.svg?color=%23F0D453"));
        assert!(of("mdi-home").contains("home.svg?color=%23ffffff") && of("si-github").contains("github/white"));
        assert!(of("si-github-#112233").contains("github/112233"));
        assert_eq!(of("/icons/x.png"), "\"https://h.org/icons/x.png\"");
        assert!(of("../x y/я").contains("..%2Fx%20y%2F%D1%8F"));
        assert_eq!((icon("", ""), icon("http://e.org/a.png", ""), icon("/a.png", "http://10.0.0.1")), (None, None, None));
    }

    #[test]
    fn private_names_stay_private() {
        assert!(favicon("https://github.com/x?token=1").is_some_and(|url| url.to_string().ends_with("domain=github.com\"")));
        for own in ["http://nas/", "http://nas.local", "http://192.168.1.2", "http://[::1]/", "http://a.lan./", "http://pc.home.arpa", "nope"] {
            assert_eq!(favicon(own), None, "{own}");
        }
    }
}
