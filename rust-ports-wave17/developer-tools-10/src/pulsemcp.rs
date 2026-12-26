//! PulseMCP: searches the registry of MCP servers. The registry wants a key of the user's own.
use crate::kit::{self, After, App, Fact, Fault, Row, View};
use chrono::Utc;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SERVERS: &str = "https://api.pulsemcp.com/v0.1/servers";
const ABOUT_KEYS: &str = "https://www.pulsemcp.com/api";
const STATS: &str = "com.pulsemcp/server";
const RELEASE: &str = "com.pulsemcp/server-version";

struct Registry;

fn transport(value: &Value) -> String {
    kit::line(value).to_lowercase()
}

/// The parts of an entry that are shown. An entry without a name is no server.
fn slim(entry: &Value) -> Option<Value> {
    let (server, stats, release) = (&entry["server"], &entry["_meta"][STATS], &entry["_meta"][RELEASE]);
    let name = Some(kit::line(&server["name"])).filter(|name| !name.is_empty())?;
    let first = |options: [&Value; 2]| options.map(kit::line).into_iter().find(|text| !text.is_empty()).unwrap_or_default();
    let remotes: Vec<Value> = kit::array(&server["remotes"]).iter().take(30).map(|remote| json!({"type": transport(&remote["type"]), "url": kit::line(&remote["url"])})).collect();
    let packages: Vec<Value> = kit::array(&server["packages"])
        .iter()
        .take(30)
        .map(|package| {
            json!({
                "registry": first([&package["registry_name"], &package["registryType"]]), "name": first([&package["name"], &package["identifier"]]),
                "version": kit::line(&package["version"]), "type": transport(&package["transport"]["type"]),
            })
        })
        .collect();
    Some(json!({
        "name": name, "title": first([&server["title"], &server["name"]]), "about": kit::line(&server["description"]), "version": kit::line(&server["version"]),
        "source": web::safe_link(&kit::line(&server["repository"]["url"])), "site": web::safe_link(&first([&server["websiteUrl"], &server["repository"]["url"]])),
        "schema": server["$schema"].is_string(), "official": stats["isOfficial"] == true, "remotes": remotes, "packages": packages,
        "total": stats["visitorsEstimateTotal"].as_u64(), "month": stats["visitorsEstimateLastFourWeeks"].as_u64(), "week": stats["visitorsEstimateMostRecentWeek"].as_u64(),
        "published": kit::line(&release["publishedAt"]), "updated": kit::line(&release["updatedAt"]),
    }))
}

/// Does the server speak over the network ("http") or as a local program ("stdio")?
fn speaks(server: &Value, wanted: &str) -> bool {
    let mut kinds = kit::array(&server["remotes"]).iter().chain(kit::array(&server["packages"])).map(|part| kit::text(part, "type"));
    match wanted {
        "http" => kinds.any(|kind| kind == "streamable-http" || kind == "sse"),
        "stdio" => kinds.any(|kind| kind == "stdio"),
        _ => true,
    }
}

/// How fresh a server is, and the colour for it.
fn freshness(updated: &str) -> Option<(&'static str, &'static str)> {
    let days = Utc::now().signed_duration_since(kit::moment(updated)?).num_days();
    Some(match days {
        ..=90 => ("Updated < 3 months ago", "green"),
        91..=180 => ("Updated > 3 months ago", "orange"),
        _ => ("Updated > 6 months ago", "red"),
    })
}

/// Who made it: the owner on GitHub, or else the first part of the name.
fn author(server: &Value) -> (String, Option<String>) {
    let source = kit::text(server, "source");
    let owner = source.split_once("github.com/").and_then(|(_, path)| path.split('/').next()).filter(|owner| kit::plain_name(owner));
    match owner {
        Some(owner) => (owner.into(), Some(format!("https://github.com/{owner}"))),
        None => (kit::text(server, "name").split('/').next().unwrap_or_default().into(), None),
    }
}

fn date(raw: &str) -> String {
    kit::moment(raw).map(|at| at.format("%d.%m.%Y").to_string()).unwrap_or_default()
}

fn markdown(server: &Value) -> String {
    let safe = |key: &str| ui::escape_markdown(kit::text(server, key));
    let mut out = format!("# {}\n\n{}\n", safe("title"), safe("about"));
    let remotes = kit::array(&server["remotes"]);
    if !remotes.is_empty() {
        out.push_str("\n## Connect Remotely\n");
        for remote in remotes {
            out.push_str(&format!("\n**{}**\n\n{}\n", ui::escape_markdown(kit::text(remote, "type")), kit::fenced("", kit::text(remote, "url"))));
        }
    }
    let packages: Vec<&Value> = kit::array(&server["packages"]).iter().filter(|package| !kit::text(package, "name").is_empty()).collect();
    if !packages.is_empty() {
        out.push_str("\n## Install Locally\n");
        for package in packages {
            let part = |key: &str| ui::escape_markdown(kit::text(package, key));
            let notes: Vec<String> = [("version ", part("version")), ("", part("type"))].into_iter().filter(|(_, text)| !text.is_empty()).map(|(label, text)| format!("{label}{text}")).collect();
            out.push_str(&format!("\n**{}** {}\n\n{}\n", part("registry"), notes.join(", "), kit::fenced("", kit::text(package, "name"))));
        }
    }
    out
}

fn links(server: &Value, view: &mut View) -> Vec<String> {
    let mut actions = vec![];
    let (site, source, name) = (kit::text(server, "site"), kit::text(server, "source"), kit::text(server, "name"));
    if !site.is_empty() {
        actions.push(kit::open(view, "Open Homepage", site));
    }
    if !source.is_empty() {
        actions.push(kit::open(view, "View Source Code", source));
    }
    actions.push(kit::copy(view, "Copy Server Name", name, "Server name copied"));
    if !source.is_empty() {
        actions.push(kit::copy(view, "Copy Source URL", source, "Source URL copied"));
    }
    actions
}

fn page(server: &Value, view: &mut View) -> (String, Value) {
    let (who, profile) = author(server);
    let count = |key: &str| server[key].as_u64().map(kit::grouped).unwrap_or_default();
    let mut tags = vec![];
    if server["official"] == true {
        tags.push(("Official".to_owned(), "green".to_owned()));
    }
    if server["schema"] == true {
        tags.push(("server.json".into(), "#3b82f6".into()));
    }
    tags.extend(freshness(kit::text(server, "updated")).map(|(text, colour)| (text.into(), colour.into())));
    let mut facts = vec![
        Fact::Link("Homepage".into(), "Open".into(), kit::text(server, "site").into()),
        Fact::Link("Source Code".into(), "Open".into(), kit::text(server, "source").into()),
        Fact::Link("PulseMCP".into(), "View".into(), format!("https://www.pulsemcp.com/servers/{}", encode_component(kit::text(server, "name")))),
        Fact::Line,
        Fact::Tags("Status", tags),
        Fact::Label("Version", kit::text(server, "version").into()),
    ];
    facts.push(match profile {
        Some(url) => Fact::Link("Author".into(), who, url),
        None => Fact::Label("Author", who),
    });
    facts.extend([
        Fact::Label("Published", date(kit::text(server, "published"))),
        Fact::Label("Updated", date(kit::text(server, "updated"))),
        Fact::Label("Visitors in Total", count("total")),
        Fact::Label("Visitors in 4 Weeks", count("month")),
        Fact::Label("Visitors This Week", count("week")),
    ]);
    let actions = links(server, view);
    (kit::text(server, "title").into(), kit::detail(&markdown(server), facts, actions))
}

/// Turns a choice in the menu into the order or the filter it stands for.
fn choose(screen: &mut Value, choice: &str) {
    let part = match choice {
        "sort:popularity" | "sort:name" => "sort",
        "transport:all" | "transport:http" | "transport:stdio" => "transport",
        _ => return,
    };
    screen["choice"] = json!(choice);
    screen[part] = json!(choice.split_once(':').map_or("", |(_, value)| value));
}

impl App for Registry {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"search": "remote", "query": "", "sort": "popularity", "transport": "all"})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["server"].is_object() {
            return Ok(());
        }
        if !screen["choice"].is_string() {
            choose(screen, kit::saved(ctx, "menu").await.as_str().unwrap_or("sort:popularity"));
        }
        let setup = |title: &str, message: &str| Fault::setup(title, message).link("About PulseMCP Keys", ABOUT_KEYS);
        let (Some(key), Some(tenant)) = (kit::key(payload, "apiKey"), kit::key(payload, "tenantId")) else {
            return Err(setup("PulseMCP Key Missing", "PulseMCP gives every user an API key and a tenant ID on request. Enter both in the extension settings."));
        };
        let query = encode_component(kit::text(screen, "query"));
        let request = web::Request::get(format!("{SERVERS}?search={query}&limit=50&version=latest"));
        let reply = request.header("X-API-Key", key).header("X-Tenant-ID", tenant).send().await?;
        let answer = kit::judge(&reply, "PulseMCP").map_err(|fault| match fault.status {
            401 => setup("Key Not Accepted", "PulseMCP did not accept the API key in the extension settings."),
            403 => setup("No Access", "The API key in the extension settings does not belong to this tenant ID."),
            _ => fault,
        })?;
        let servers = answer["servers"].as_array().ok_or_else(|| kit::unreadable("PulseMCP"))?;
        screen["rows"] = servers.iter().take(100).filter_map(slim).collect();
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let pairs = |pairs: &[(&str, &str)]| pairs.iter().map(|(value, title)| ((*value).to_owned(), (*title).to_owned())).collect();
        let sort = pairs(&[("sort:popularity", "Most Popular"), ("sort:name", "Name (A-Z)")]);
        let transport = pairs(&[("transport:all", "All Transports"), ("transport:http", "HTTP (Remote)"), ("transport:stdio", "stdio (Local)")]);
        (!screen["server"].is_object()).then(|| kit::choices(view, "Sort & Filter", kit::text(screen, "choice"), vec![("Sort By", sort), ("Filter by Transport", transport)]))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["server"].is_object() {
            return page(&screen["server"], view);
        }
        let mut servers: Vec<&Value> = kit::array(&screen["rows"]).iter().filter(|server| speaks(server, kit::text(screen, "transport"))).collect();
        if screen["sort"] == "name" {
            servers.sort_by_cached_key(|server| kit::text(server, "name").to_lowercase());
        } else {
            servers.sort_by_key(|server| std::cmp::Reverse(server["total"].as_u64().unwrap_or(0)));
        }
        let mut items = vec![];
        for server in servers {
            let mut actions = vec![view.action("View Details", "push", json!({"server": server}))];
            actions.extend(links(server, view));
            actions.push(kit::refresh(view));
            let visitors = server["total"].as_u64().filter(|count| *count > 0).map(|count| format!("{} visitors", kit::compact(count))).unwrap_or_default();
            let official = if server["official"] == true { "Official" } else { "" };
            let fresh = freshness(kit::text(server, "updated")).map(|(text, _)| text).unwrap_or_default();
            let row = Row {
                id: kit::text(server, "name"),
                title: kit::text(server, "title"),
                subtitle: kit::text(server, "about"),
                icon: kit::icon("terminal", "secondaryText"),
                extras: vec![official.into(), fresh.into(), visitors],
                actions,
                ..Row::default()
            };
            items.push(row.build());
        }
        if items.is_empty() {
            let refresh = kit::refresh(view);
            items.push(kit::nothing("No Servers Found", "Try another search text or another transport.", &[refresh]));
        }
        ("MCP Servers".into(), kit::list(items, kit::props(screen, "Search MCP servers", false)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "choose" {
            choose(screen, kit::text(&payload["formValues"], "value"));
            let choice = screen["choice"].clone();
            kit::change(ctx, "menu", move |_| choice).await?;
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Registry, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_entries_do_no_harm() {
        for bad in [json!(null), json!([]), json!({"server": 5}), json!({"server": {"name": ""}})] {
            assert!(slim(&bad).is_none(), "{bad}");
        }
        let server = slim(&json!({"server": {"name": "a/b", "remotes": {}, "packages": [5], "repository": "x", "websiteUrl": "javascript:1"}, "_meta": []})).unwrap();
        assert_eq!((&server["title"], &server["site"], author(&server)), (&json!("a/b"), &json!(null), ("a".into(), None)));
        page(&server, &mut View::default());
    }

    #[test]
    fn transports_are_told_apart() {
        let remote = json!({"remotes": [{"type": "sse"}], "packages": []});
        let local = json!({"remotes": [], "packages": [{"type": "stdio"}]});
        assert!(speaks(&remote, "http") && !speaks(&remote, "stdio") && speaks(&remote, "all"));
        assert!(speaks(&local, "stdio") && !speaks(&local, "http"));
    }

    #[test]
    fn the_author_comes_from_github() {
        let server = json!({"name": "io.example/x", "source": "https://github.com/some-one/repo"});
        assert_eq!(author(&server), ("some-one".into(), Some("https://github.com/some-one".into())));
        assert_eq!(date("2026-03-01T23:30:00-05:00"), "02.03.2026");
    }
}
