//! Checks a website and opens outside sources about an address, domain, URL or file hash.
mod checks;
mod ioc;
mod net;

use crate::kit::{self, array, lock, strings, text, After, App, Fault, Page, View};
use checks::Check;
use ioc::{Ioc, Kind, Source, SOURCES};
use serde_json::{json, Value};
use std::sync::Mutex;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{safe_link, Request}};
use url::Url;

const FAVORITES: &str = "favorites";
const ENDINGS: &str = "endings";
/// All top-level domains that exist.
const LIST: &str = "https://data.iana.org/TLD/tlds-alpha-by-domain.txt";
const FRESH: i64 = 30 * 24 * 3600;
const RETRY: i64 = 300;

/// When the list of endings could not be fetched, so that typing does not ask for it again.
static FAILED: Mutex<i64> = Mutex::new(0);

struct Osint<'a> {
    settings: &'a Value,
    argument: &'a str,
}

fn read_endings(list: &str) -> Vec<String> {
    let fits = |line: &&str| !line.is_empty() && line.len() <= 63 && line.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    list.lines().map(str::trim).filter(fits).map(str::to_lowercase).collect()
}

/// Whether a name can exist. Without the list every ending of letters is taken.
async fn exists(ctx: &ExtensionContext, name: &str) -> bool {
    let ending = name.rsplit('.').next().unwrap_or_default();
    if ioc::reserved(ending) {
        return false;
    }
    let now = chrono::Utc::now().timestamp();
    let saved = sdk::read_store(ctx, ENDINGS).await.unwrap_or_default();
    let known = |list: &Value| array(list).iter().any(|one| one == ending);
    let age = saved["time"].as_i64().and_then(|time| now.checked_sub(time));
    let recent = |then: i64, limit: i64| now.checked_sub(then).is_some_and(|age| (0..limit).contains(&age));
    if age.is_some_and(|age| (0..FRESH).contains(&age)) || (saved["names"].is_array() && recent(*lock(&FAILED), RETRY)) {
        return known(&saved["names"]);
    }
    if !recent(*lock(&FAILED), RETRY) {
        let list = Request::get(LIST).timeout(6).send().await.and_then(|reply| reply.success()).map(|reply| read_endings(&reply.text())).unwrap_or_default();
        if list.len() > 500 {
            let list = json!(list);
            let found = known(&list);
            // Without the copy the list is only read again next time.
            let _ = sdk::update_store(ctx, ENDINGS, move |store| {
                *store = json!({"time": now, "names": list});
                Ok(())
            })
            .await;
            return found;
        }
        *lock(&FAILED) = now;
    }
    if saved["names"].is_array() { known(&saved["names"]) } else { ending.starts_with("xn--") || ending.chars().all(|c| c.is_ascii_alphabetic()) }
}

fn stored(screen: &Value) -> Option<Ioc> {
    Some(Ioc { kind: Kind::named(text(&screen["ioc"], "kind"))?, value: text(&screen["ioc"], "value").to_owned() })
}

fn category(name: &str) -> String {
    let sign = match name {
        "Multi-Purpose" => "🎯",
        "IP Intelligence" => "🌐",
        "Malware Analysis" => "🦠",
        "Certificate Analysis" => "🔒",
        _ => "🔗",
    };
    format!("{sign} {name}")
}

fn about(source: &Source, ioc: &Ioc, url: &str) -> String {
    let kinds = source.kinds.iter().map(|kind| kind.name()).collect::<Vec<_>>().join(", ");
    let (facts, what) = (format!("- **Category**: {}\n- **Free**: Yes\n- **Requires Authentication**: No\n- **Supported IOC Types**: {kinds}", source.category), ui::escape_markdown(source.about));
    format!("# {}\n\n{what}.\n\n## Information\n\n{facts}\n\n## Search Details\n\n{}\n\n{}", ui::escape_markdown(source.name), kit::fenced(&ioc.value, ""), kit::fenced(url, ""))
}

/// The address a person means by `site.com`.
fn site(raw: &str) -> Option<Url> {
    let raw = raw.trim();
    let whole = if raw.starts_with("http://") || raw.starts_with("https://") { raw.to_owned() } else { format!("https://{raw}") };
    Url::parse(&whole).ok().filter(|url| url.host_str().is_some_and(|host| !host.is_empty()))
}

impl Osint<'_> {
    fn sources(&self, ioc: &Ioc) -> Vec<&'static Source> {
        SOURCES.iter().filter(|source| source.kinds.contains(&ioc.kind) && self.settings[format!("enable_{}", source.id)] != false).collect()
    }

    fn source_row(&self, source: &Source, ioc: &Ioc, favorite: bool, view: &mut View) -> Value {
        let url = ioc.search(source.id);
        let mut ids = vec![view.action(&format!("Search in {}", source.name), "search", json!({"url": url, "copy": ioc.value}))];
        for (title, content, keys) in [("Copy Search URL", url.clone(), &["cmd"][..]), ("Copy IOC", ioc.value.clone(), &["cmd", "shift"]), ("Copy Defanged IOC", ioc::defang(ioc), &["cmd", "opt"])] {
            ids.push(view.action(title, "copy", content));
            kit::key(view, keys, "c");
        }
        ids.push(view.action("Open All Favorites", "all", true));
        kit::key(view, &["cmd", "opt"], "o");
        ids.push(view.action("Open All Sources", "all", false));
        kit::key(view, &["cmd", "shift"], "o");
        ids.push(view.action(if favorite { "Remove from Favorites" } else { "Add to Favorites" }, "favorite", source.id));
        kit::key(view, &["cmd"], "f");
        ids.push(view.action("View Source Details", "push", json!({"kind": "text", "title": source.name, "markdown": about(source, ioc, &url), "url": url, "copy": ioc.value})));
        let facts = vec![kit::note(category(source.category)), kit::note("Free"), kit::note(if favorite { "★" } else { "" })];
        let mut row = kit::row(source.id, source.name, kit::icon("◍", ioc.kind.tint()), facts, ids);
        kit::prop(&mut row, "subtitle", source.about);
        row
    }

    fn draw_home(&self, screen: &Value, view: &mut View) -> Page {
        let mut children = vec![];
        let ioc = stored(screen);
        if let Some(url) = ioc.as_ref().and_then(Ioc::site) {
            let mut ids = vec![view.action("Open Web Check", "push", json!({"kind": "web", "search": true, "url": url}))];
            ids.push(view.action("Open URL in Browser", "search", json!({"url": url, "copy": url})));
            ids.push(view.action("Copy URL", "copy", url.as_str()));
            let mut row = kit::row("web-check", "Web Check", kit::icon("⌕", "blue"), vec![], ids);
            kit::prop(&mut row, "subtitle", ui::clean_line(&url, 300));
            children.push(ui::section("Web Check", vec![row]));
        }
        if let Some(ioc) = &ioc {
            let favorites = strings(&screen["favorites"]);
            let rows: Vec<Value> = self.sources(ioc).into_iter().map(|source| self.source_row(source, ioc, favorites.iter().any(|one| one == source.id), view)).collect();
            if !rows.is_empty() {
                let mut part = ui::section("External OSINT Lookups", rows);
                let count = part["children"].as_array().map_or(0, Vec::len);
                kit::prop(&mut part, "subtitle", format!("{count} sources available"));
                children.push(part);
            }
        }
        if children.is_empty() {
            let (title, message) = if text(screen, "query").is_empty() {
                ("Search for an IOC or enter a URL", "Enter a URL, domain, IP address or file hash to check a website and look it up in other sources.")
            } else if ioc.is_some() {
                ("No Sources Available", "Every source for this input is switched off in the settings.")
            } else {
                ("Invalid IOC", "This is not a valid URL, domain, IP address or hash (MD5, SHA-1 or SHA-256).")
            };
            children.push(ui::empty("List.EmptyView", title, message, &[]));
        }
        Page::new("OSINT Web Check", kit::list(screen, "Enter a URL, domain, IP, or hash…", false, children))
    }
}

fn draw_web(screen: &Value, view: &mut View) -> Page {
    let all: Vec<Check> = serde_json::from_value(screen["checks"].clone()).unwrap_or_default();
    let mut rows = vec![];
    for check in all.iter().filter(|check| kit::matches(text(screen, "query"), &check.title)) {
        let open = text(screen, "all") == check.id;
        let (glyph, tint) = match check.good {
            Some(true) => ("✓", "green"),
            Some(false) => ("✕", "red"),
            None => ("•", "secondaryText"),
        };
        let mut ids = vec![];
        if !check.info.is_empty() {
            let markdown = format!("# {}\n\n{}", ui::escape_markdown(&check.title), check.info);
            ids.push(view.action("More Info", "push", json!({"kind": "text", "title": check.title, "markdown": markdown})));
        }
        if check.whole.is_some() && !open {
            ids.push(view.action("Show All Items", "whole", check.id.as_str()));
        }
        kit::link(view, &mut ids, "Open in Browser", &check.open);
        ids.extend(check.copies.iter().map(|(name, content)| view.action(&format!("Copy {}", ui::clean_line(name, 100)), "copy", content.as_str())));
        ids.push(view.action("Check Again", "refresh", Value::Null));
        kit::key(view, &["cmd"], "r");
        let mut row = kit::row(&check.id, &check.title, kit::icon(glyph, tint), vec![], ids);
        match check.whole.as_ref().filter(|_| open) {
            Some((markdown, facts)) => kit::aside(&mut row, markdown, facts),
            None => kit::aside(&mut row, &check.markdown, &check.facts),
        }
        rows.push(row);
    }
    let found = !rows.is_empty();
    if !found {
        rows.push(kit::nothing(screen, "", "", &[]));
    }
    let mut root = kit::list(screen, "Search checks…", false, rows);
    kit::prop(&mut root, "isShowingDetail", found);
    let host = site(text(screen, "url")).map(|url| net::host(&url)).unwrap_or_default();
    Page::new(format!("Web Check for {host}"), root)
}

fn draw_form(screen: &Value, view: &mut View) -> Page {
    let ids = vec![view.submit("Check Website", "check", Value::Null)];
    let field = json!({"id": "url", "title": "URL", "placeholder": "site.com", "defaultValue": text(screen, "url"), "required": true, "error": "This address was not found. Enter a valid http(s) URL."});
    let fields = vec![
        ui::node("Form.Description", json!({"title": "", "text": "Enter the address of a website to check its DNS, certificate, headers and more."}), vec![]),
        ui::node("Form.TextField", field, vec![]),
    ];
    Page::new("Web Check", ui::node("Form", json!({"actionIds": ids}), fields))
}

fn draw_text(screen: &Value, view: &mut View) -> Page {
    let mut ids = vec![];
    let url = text(screen, "url");
    if !url.is_empty() {
        kit::link(view, &mut ids, "Open in Browser", url);
        ids.push(view.action("Copy Search URL", "copy", url));
        ids.push(view.action("Copy IOC", "copy", text(screen, "copy")));
    }
    Page::new(text(screen, "title"), kit::detail(text(screen, "markdown"), ids))
}

impl App for Osint<'_> {
    fn home(&self) -> Value {
        json!({"kind": "home", "search": true, "reload": true, "query": ui::clean_line(self.argument, 2000)})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "home" => {
                if !screen["favorites"].is_array() {
                    let saved = sdk::read_store(ctx, FAVORITES).await?;
                    kit::set(screen, "favorites", strings(&saved["ids"]));
                }
                let found = match ioc::detect(text(screen, "query")) {
                    Some(ioc) if ioc.kind == Kind::Domain && !exists(ctx, &ioc.value).await => None,
                    found => found,
                };
                kit::set(screen, "ioc", found.map(|ioc| json!({"kind": ioc.kind.name(), "value": ioc.value})));
            }
            "web" => {
                let wanted = text(screen, "url").to_owned();
                let url = match site(&wanted) {
                    Some(url) if net::lookup(&net::host(&url)).await.is_ok() => url,
                    _ => {
                        *screen = json!({"kind": "form", "url": wanted});
                        return Ok(());
                    }
                };
                let checks = serde_json::to_value(checks::run(&url).await).map_err(|error| error.to_string())?;
                kit::set(screen, "checks", checks);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "web" => draw_web(screen, view),
            "form" => draw_form(screen, view),
            "text" => draw_text(screen, view),
            _ => self.draw_home(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "search" => {
                ui::open_url(ctx, text(&data, "url")).await?;
                if self.settings["copy_on_open"] != true {
                    return Ok(After::Stay);
                }
                let copied = text(&data, "copy");
                ui::copy_text(ctx, copied, "").await?;
                Ok(After::Said(format!("{} copied to clipboard", ui::clean_line(copied, 200))))
            }
            "all" => {
                let ioc = stored(screen).ok_or("Enter an indicator first")?;
                let favorites = strings(&screen["favorites"]);
                let wanted: Vec<&Source> = self.sources(&ioc).into_iter().filter(|source| data != true || favorites.iter().any(|one| one == source.id)).collect();
                if wanted.is_empty() {
                    return Err(Fault::new("No Favorites", "None of your favorite sources knows this kind of indicator."));
                }
                for source in &wanted {
                    ui::open_url(ctx, &ioc.search(source.id)).await?;
                }
                Ok(After::Said(format!("Opened {} sources", wanted.len())))
            }
            "favorite" => {
                let id = data.as_str().unwrap_or_default().to_owned();
                let mut all = strings(&screen["favorites"]);
                let before = all.len();
                all.retain(|one| *one != id);
                let added = all.len() == before;
                if added {
                    all.push(id.clone());
                }
                kit::remember(ctx, FAVORITES, "ids".into(), json!(all)).await?;
                kit::set(screen, "favorites", all);
                let name = SOURCES.iter().find(|source| source.id == id).map_or("", |source| source.name);
                Ok(After::Said(if added { format!("{name} added to favorites") } else { format!("{name} removed from favorites") }))
            }
            "whole" => {
                kit::set(screen, "all", data);
                Ok(After::Redraw)
            }
            "check" => {
                let typed = ioc::refang(text(&payload["formValues"], "url"));
                let url = site(&typed).and_then(|url| safe_link(url.as_str())).ok_or_else(|| Fault::new("Invalid Address", "Enter a valid http(s) URL."))?;
                *screen = json!({"kind": "web", "search": true, "url": url});
                Ok(After::Reload)
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Osint { settings: &payload["preferences"], argument: text(&payload["argumentValues"], "url") };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_sites_become_addresses() {
        let of = |raw: &str| site(raw).map(String::from);
        assert_eq!(of(" site.com "), Some("https://site.com/".into()));
        assert_eq!(of("http://пример.рф/a"), Some("http://xn--e1afmkfd.xn--p1ai/a".into()));
        for bad in ["", "a b", "https://", "http://[::1"] {
            assert_eq!(of(bad), None, "{bad}");
        }
    }

    #[test]
    fn endings_are_read() {
        assert_eq!(read_endings("# Version 1, Last Updated\nCOM\nXN--P1AI\r\n\n<html>\n"), ["com", "xn--p1ai"]);
    }

    #[test]
    fn switched_off_sources_disappear() {
        let settings = json!({"enable_shodan": false, "enable_ipinfo": true});
        let app = Osint { settings: &settings, argument: "" };
        let names: Vec<&str> = app.sources(&ioc::detect("8.8.8.8").unwrap()).iter().map(|source| source.id).collect();
        assert_eq!(names, ["virustotal", "alienvault", "pulsedive", "abuseipdb", "ipinfo", "greynoise", "censys"]);
    }
}
