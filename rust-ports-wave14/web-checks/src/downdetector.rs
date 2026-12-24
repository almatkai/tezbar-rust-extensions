//! Downdetector: search a service, see its reports of the last day, report a problem.
//!
//! The website usually answers apps with a browser check. This port does not pretend to be a
//! browser; it says so and leads to the right page of the website instead.
use base64::Engine;
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

use crate::{
    html,
    shared::{self, list, Message, Step},
};

const TITLE: &str = "Check Service Status";
const HISTORY: &str = "history";
const KEPT: usize = 10;
const BLOCKED: &str = "Downdetector asks for a browser check and does not let apps read its pages.";
/// Kinds of problems of the website's report form.
const PROBLEMS: [(&str, &str); 5] = [
    ("1", "Internet connectivity"),
    ("2", "Total outage"),
    ("4", "Website connection"),
    ("5", "Mobile app"),
    ("8", "Slow performance"),
];

/// One regional website with its translated paths.
#[derive(Clone, Copy)]
struct Region {
    host: &'static str,
    search: &'static str,
    status: &'static str,
}

impl Region {
    fn of(payload: &Value) -> Self {
        let (host, search, status) = match payload["preferences"]["locale"].as_str() {
            Some("fr") => ("https://downdetector.fr", "recherche", "statut"),
            Some("co.uk") => ("https://downdetector.co.uk", "search", "status"),
            Some("de") => ("https://downdetector.de", "suche", "status"),
            Some("es") => ("https://downdetector.es", "busqueda", "estado"),
            _ => ("https://downdetector.com", "search", "status"),
        };
        Self { host, search, status }
    }

    fn page(self, slug: &str) -> String {
        format!("{}/{}/{slug}/", self.host, self.status)
    }

    fn results(self, query: &str) -> String {
        shared::address(&format!("{}/{}/", self.host, self.search), &[("q", query)])
    }
}

// ---- Loading ----

/// When the website last asked for a browser check. Typing on does not ask it again.
static REFUSED: Mutex<Option<Instant>> = Mutex::new(None);

fn refused() -> bool {
    let at = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    at.is_some_and(|at| at.elapsed() < Duration::from_secs(300))
}

fn set_refused(at: Option<Instant>) {
    *REFUSED.lock().unwrap_or_else(|e| e.into_inner()) = at;
}

fn is_check(reply: &web::Reply) -> bool {
    matches!(reply.status, 401 | 403) || reply.header("cf-mitigated").is_some()
}

/// A page and its final address; `None` when there is no such page.
async fn load(url: &str) -> Result<Option<(web::Reply, String)>, String> {
    let (reply, address) = shared::page(url, false).await?;
    if is_check(&reply) {
        set_refused(Some(Instant::now()));
        return Err(BLOCKED.into());
    }
    set_refused(None);
    if reply.status == 404 {
        return Ok(None);
    }
    Ok(Some((reply.success()?, address)))
}

/// A name that is safe inside an address of the website.
fn safe(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 100
        && !slug.starts_with('.')
        && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// The name a service most likely has on the website: "Société Générale" is `societe-generale`.
fn slugify(text: &str) -> Option<String> {
    let mut out = String::new();
    for c in text.to_lowercase().chars() {
        let plain = match c {
            'à'..='å' => "a",
            'ç' => "c",
            'è'..='ë' => "e",
            'ì'..='ï' => "i",
            'ñ' => "n",
            'ò'..='ö' => "o",
            'ù'..='ü' => "u",
            'ß' => "ss",
            'a'..='z' | '0'..='9' => {
                out.push(c);
                continue;
            }
            '\'' | '’' => continue,
            _ => "-",
        };
        if plain != "-" || !(out.is_empty() || out.ends_with('-')) {
            out.push_str(plain);
        }
    }
    let slug = out.trim_end_matches('-').to_owned();
    safe(&slug).then_some(slug)
}

// ---- Reading pages ----

/// "ok", "warning", "danger" or "" from the classes the website puts on its marks.
fn level(tags: &[html::Tag]) -> &'static str {
    let mut found = "";
    for class in tags.iter().filter_map(|tag| tag.get("class")).flat_map(str::split_whitespace) {
        let known = ["signal-", "status-", "legend-"].iter().find_map(|mark| class.split_once(mark));
        match known.map(|(_, level)| level) {
            Some("danger") => return "danger",
            Some("warning") => found = "warning",
            Some("ok" | "success") if found.is_empty() => found = "ok",
            _ => {}
        }
    }
    found
}

fn described(level: &str) -> (&'static str, &'static str) {
    match level {
        "ok" => ("🟢", "No problems reported"),
        "warning" => ("🟡", "Possible problems"),
        "danger" => ("🔴", "Problems reported"),
        _ => ("⚪", "Status unknown"),
    }
}

/// The services a page of search results links to.
fn services(page: &str) -> Vec<Value> {
    let tags = html::tags(page);
    let slug = |tag: &html::Tag| -> Option<String> {
        let path = tag.get("href").filter(|_| tag.name == "a")?;
        let path = path.split(['?', '#']).next()?;
        let mut parts = path.trim_end_matches('/').rsplit('/');
        let (slug, folder) = (parts.next()?, parts.next()?);
        (matches!(folder, "status" | "statut" | "estado") && safe(slug)).then(|| slug.to_owned())
    };
    let links: Vec<(usize, String)> = tags.iter().enumerate().filter_map(|(at, tag)| Some((at, slug(tag)?))).collect();
    let mut out: Vec<Value> = vec![];
    for (index, (at, slug)) in links.iter().enumerate() {
        let next = links.get(index + 1).map_or(tags.len(), |(next, _)| *next);
        let inside = &tags[*at..next];
        let (start, stop) = (tags[*at].end, tags.get(next).map_or(page.len(), |tag| tag.start));
        // The name is the text of the link itself.
        let body = page.get(start..stop).unwrap_or_default();
        let name = body.split("</a").next().map(|link| ui::clean_line(&html::text(link), 200)).unwrap_or_default();
        match out.iter_mut().find(|known| known["slug"] == **slug) {
            Some(known) if known["named"] == false && !name.is_empty() => {
                (known["name"], known["named"]) = (json!(name), json!(true));
            }
            Some(_) => {}
            None => {
                let named = !name.is_empty();
                let name = if named { name } else { slug.replace('-', " ") };
                out.push(json!({"slug": slug, "name": name, "named": named, "level": level(inside)}));
            }
        }
    }
    out.truncate(100);
    out
}

#[derive(Debug, PartialEq)]
struct Point {
    time: String,
    reports: f64,
    usual: f64,
}

/// The numbers behind the chart. The page holds them as JSON inside a JavaScript string.
fn points(page: &str) -> Vec<Point> {
    let Some(at) = page.find("chartData").and_then(|at| Some(at + page[at..].find("dataPoints")?)) else { return vec![] };
    let rest = &page[at..];
    let (Some(open), Some(close)) = (rest.find('['), rest.find(']')) else { return vec![] };
    let Some(raw) = rest.get(open..=close) else { return vec![] };
    let raw = raw.replace("\\\"", "\"");
    let rows: Vec<Value> = serde_json::from_str(&raw).unwrap_or_default();
    let found: Vec<Point> = rows
        .iter()
        .take(2000)
        .filter_map(|row| {
            let reports = row["reportsValue"].as_f64().filter(|n| *n >= 0.0)?;
            let time = chrono::DateTime::parse_from_rfc3339(row["timestampUtc"].as_str()?).ok()?;
            let time = time.with_timezone(&chrono::Local).format("%H:%M").to_string();
            Some(Point { time, reports, usual: row["baselineValue"].as_f64().unwrap_or_default().max(0.0) })
        })
        .collect();
    if found.len() < 6 { vec![] } else { found }
}

/// An area chart as an image inside the text; the dashed line is the usual number of reports.
fn chart(points: &[Point], level: &str) -> String {
    const WIDTH: f64 = 640.0;
    const HEIGHT: f64 = 140.0;
    let most = points.iter().map(|p| p.reports.max(p.usual)).fold(1.0, f64::max);
    let step = WIDTH / (points.len().max(2) - 1) as f64;
    let path = |value: fn(&Point) -> f64| -> String {
        let spot = |(index, point): (usize, &Point)| {
            format!("{:.1},{:.1}", index as f64 * step, HEIGHT - 4.0 - value(point) / most * (HEIGHT - 12.0))
        };
        points.iter().enumerate().map(spot).collect::<Vec<_>>().join(" ")
    };
    let color = match level {
        "danger" => "#e5484d",
        "warning" => "#f5a524",
        _ => "#30a46c",
    };
    let (line, usual) = (path(|p| p.reports), path(|p| p.usual));
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {WIDTH} {HEIGHT}\" width=\"{WIDTH}\" height=\"{HEIGHT}\">\
         <polygon points=\"0,{HEIGHT} {line} {WIDTH},{HEIGHT}\" fill=\"{color}\" fill-opacity=\"0.25\"/>\
         <polyline points=\"{line}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"2\"/>\
         <polyline points=\"{usual}\" fill=\"none\" stroke=\"#8b8d98\" stroke-width=\"1.5\" stroke-dasharray=\"5 4\"/></svg>"
    );
    format!("data:image/svg+xml;base64,{}", base64::engine::general_purpose::STANDARD.encode(svg))
}

fn heading(page: &str) -> String {
    let start = html::tags(page).into_iter().find(|tag| tag.name == "h1").map(|tag| tag.end);
    let inside = start.and_then(|at| page.get(at..)).and_then(|rest| rest.split("</h1").next());
    ui::clean_line(&html::text(inside.unwrap_or_default()), 200)
}

fn service(page: &str, name: &str) -> Value {
    let title = heading(page);
    let level = level(&html::tags(page));
    let points = points(page);
    let mut out = json!({"name": if title.is_empty() { name } else { &title }, "level": level});
    if let (Some(first), Some(last)) = (points.first(), points.last()) {
        let peak = points.iter().fold(first, |best, point| if point.reports > best.reports { point } else { best });
        out["total"] = json!(points.iter().map(|p| p.reports).sum::<f64>().round() as u64);
        out["peak"] = json!(format!("{} at {}", peak.reports.round() as u64, peak.time));
        out["span"] = json!(format!("{} to {}", first.time, last.time));
        out["chart"] = json!(chart(&points, level));
    }
    out
}

async fn search(region: Region, query: &str, fresh: bool) -> Result<Arc<Value>, String> {
    let url = region.results(query);
    let general = format!("{}/search/?q={}", region.host, sdk::encode_form_query(query));
    let slug = slugify(query);
    shared::cached(&url, fresh, async {
        if refused() && !fresh {
            return Err(BLOCKED.into());
        }
        let mut found = load(&url).await?;
        if found.is_none() && general != url {
            found = load(&general).await?;
        }
        if let Some((reply, address)) = found {
            let page = reply.text();
            // An exact name leads straight to the page of the service.
            let direct = address.strip_prefix(&format!("{}/{}/", region.host, region.status));
            if let Some(slug) = direct.map(|rest| rest.trim_end_matches('/')).filter(|slug| safe(slug)) {
                let one = service(&page, query);
                return Ok(json!([{"slug": slug, "name": one["name"], "level": one["level"]}]));
            }
            return Ok(json!(services(&page)));
        }
        // Without a search page the name of the service itself may still lead somewhere.
        let Some(slug) = slug else { return Ok(json!([])) };
        Ok(match load(&region.page(&slug)).await? {
            Some((reply, _)) => {
                let one = service(&reply.text(), query);
                json!([{"slug": slug, "name": one["name"], "level": one["level"]}])
            }
            None => json!([]),
        })
    })
    .await
}

// ---- History ----

async fn history(ctx: &ExtensionContext) -> Vec<Value> {
    let store = sdk::read_store(ctx, HISTORY).await.unwrap_or_default();
    list(&store["services"]).iter().filter(|s| safe(ui::text(s, "slug"))).take(KEPT).cloned().collect()
}

async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), String> {
    let done = sdk::update_store(ctx, HISTORY, move |store| {
        let mut services = list(&store["services"]).to_vec();
        edit(&mut services);
        services.truncate(KEPT);
        store["services"] = json!(services);
        Ok(())
    });
    done.await.map(|_| ()).map_err(|_| "The history could not be saved".into())
}

async fn note(ctx: &ExtensionContext, service: &Value) -> Result<(), String> {
    let entry = json!({"slug": service["slug"], "name": service["name"], "level": service["level"]});
    change(ctx, move |services| {
        services.retain(|known| known["slug"] != entry["slug"]);
        services.insert(0, entry);
    })
    .await
}

// ---- Screens ----

fn service_row(view: &mut ui::View, service: &Value, saved: bool) -> Value {
    let (slug, level) = (ui::text(service, "slug"), ui::text(service, "level"));
    let (mark, text) = described(level);
    let entry = json!({"slug": slug, "name": service["name"], "level": level});
    let mut actions = vec![
        view.action("View Details", "details", entry.clone()),
        view.action("Open on Downdetector", "visit", entry),
    ];
    if saved {
        // Without a known status the page could not be read before.
        if level.is_empty() {
            actions.swap(0, 1);
        }
        actions.push(view.action("Remove from History", "remove", slug));
        actions.push(view.action("Clear History", "clear", Value::Null));
    }
    shared::row(&format!("service-{slug}"), ui::text(service, "name"), "", mark, &[text.into()], &actions)
}

async fn find(ctx: &ExtensionContext, state: &mut Value, region: Region, screen: &Value, fresh: bool) -> Value {
    let query = shared::query(screen);
    let mut view = ui::View::default();
    let props = json!({"searchBarPlaceholder": "Search a service, for example GitHub"});
    if query.chars().count() < 2 {
        let saved = history(ctx).await;
        if saved.is_empty() {
            let message = Message { heading: "Search a service", text: "Type at least two letters of its name." };
            return shared::notice(state, view, TITLE, message, &[]);
        }
        let rows = saved.iter().map(|service| service_row(&mut view, service, true)).collect();
        return shared::finish(state, view, TITLE, ui::node("List", props, vec![ui::section("Recent", rows)]));
    }
    let site = region.results(query);
    let found = match search(region, query, fresh).await {
        Ok(found) => found,
        Err(reason) if reason == BLOCKED => {
            let refresh = view.action("Try Again", "refresh", Value::Null);
            let name = shared::short(query, 60);
            let open = view.action("Search in Browser", "open", site);
            let mut rows = vec![shared::row("search", &format!("Search Downdetector for “{name}”"), "", "🔎", &[], &[open])];
            if let Some(slug) = slugify(query) {
                let open = view.action("Open Status Page", "visit", json!({"slug": slug, "name": name, "level": ""}));
                let title = format!("Open the status page of “{name}”");
                rows.push(shared::row("page", &title, "", "🌐", &[format!("/{slug}")], &[open]));
            }
            let mut props = props;
            props["actionIds"] = json!([refresh]);
            let note = "Downdetector lets only browsers read its pages. Open it there:";
            return shared::finish(state, view, TITLE, ui::node("List", props, vec![ui::section(note, rows)]));
        }
        Err(reason) => {
            return shared::failed(state, TITLE, "Could not search Downdetector", &reason, Some(("Search in Browser", &site)));
        }
    };
    let general = [view.action("Search in Browser", "open", site), view.action("Refresh", "refresh", Value::Null)];
    if list(&found).is_empty() {
        let message = Message { heading: "No services found", text: "Try another name." };
        return shared::notice(state, view, TITLE, message, &general);
    }
    let rows = list(&found).iter().map(|service| service_row(&mut view, service, false)).collect();
    let mut props = props;
    props["actionIds"] = json!(general);
    shared::finish(state, view, TITLE, ui::node("List", props, rows))
}

async fn details(state: &mut Value, region: Region, screen: &Value, fresh: bool) -> Value {
    let (slug, name) = (ui::text(screen, "slug"), ui::text(screen, "name"));
    let url = region.page(slug);
    let loaded = shared::cached(&url, fresh, async {
        if refused() && !fresh {
            return Err(BLOCKED.into());
        }
        let page = load(&url).await?.ok_or("Downdetector has no page for this service in the chosen region")?;
        Ok(service(&page.0.text(), name))
    })
    .await;
    let mut view = ui::View::default();
    let data = match loaded {
        Ok(data) => data,
        Err(reason) => {
            let actions = [view.action("Open on Downdetector", "open", url), view.action("Try Again", "refresh", Value::Null)];
            let heading = format!("Could not read the status of {name}");
            return shared::notice(state, view, name, Message { heading: &heading, text: &reason }, &actions);
        }
    };
    let name = ui::text(&data, "name");
    let (mark, status) = described(ui::text(&data, "level"));
    let mut text = format!("# {}\n\n## {mark} {status}\n", ui::escape_markdown(name));
    let mut facts = vec![shared::fact("Detail", "Status", status)];
    if let (Some(total), Some(image)) = (data["total"].as_u64(), data["chart"].as_str()) {
        let span = ui::text(&data, "span");
        text.push_str(&format!("\nReports from {span}. The dashed line is the usual number.\n\n![Reports]({image})\n"));
        facts.push(shared::fact("Detail", "Reports in the chart", &shared::thousands(total)));
        facts.push(shared::fact("Detail", "Most at once", ui::text(&data, "peak")));
    } else {
        text.push_str("\nThe page has no numbers that can be read here.\n");
    }
    facts.push(shared::link("Detail", "Source", "Downdetector", &url));
    let actions = [
        view.action("Report a Problem", "push", json!({"slug": slug, "name": name, "report": true})),
        view.action("Open on Downdetector", "open", url),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let mut root = ui::node("Detail", json!({"markdown": text, "actionIds": actions}), vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), facts);
    shared::finish(state, view, name, root)
}

fn problems(state: &mut Value, region: Region, screen: &Value) -> Value {
    let (slug, name) = (ui::text(screen, "slug"), ui::text(screen, "name"));
    let mut view = ui::View::default();
    let browser = [view.action("Report in Browser", "open", region.page(slug))];
    let rows = PROBLEMS
        .iter()
        .map(|(id, label)| {
            let send = view.action("Send Report", "report", json!({"slug": slug, "name": name, "problem": id}));
            shared::row(id, label, "", "⚠️", &[], &[send])
        })
        .collect();
    let section = ui::section(&format!("What is wrong with {name}?"), rows);
    shared::finish(state, view, "Report a Problem", ui::node("List", json!({"actionIds": browser}), vec![section]))
}

/// Sends one report through the form of the website.
async fn report(region: Region, slug: &str, problem: &str) -> Result<(), String> {
    const NO_FORM: &str = "Downdetector's page has no report form that can be used here. Choose Report in Browser.";
    let url = region.page(slug);
    let (page, _) = load(&url).await?.ok_or("Downdetector has no page for this service")?;
    let cookies = page.headers.get_all("set-cookie").iter().filter_map(|cookie| cookie.to_str().ok()?.split(';').next());
    let cookies = cookies.collect::<Vec<_>>().join("; ");
    let fields = html::tags(&page.text());
    let token = fields.iter().find(|tag| tag.get("name") == Some("csrfmiddlewaretoken"));
    let token = token.and_then(|tag| tag.get("value")).filter(|t| t.bytes().all(|b| b.is_ascii_alphanumeric()));
    let token = token.filter(|token| !token.is_empty()).ok_or(NO_FORM)?;
    let form = vec![("csrfmiddlewaretoken".into(), token.to_owned()), ("problem_type".into(), problem.to_owned())];
    let mut request = web::Request::new(reqwest::Method::POST, format!("{url}report/"))
        .body(web::Body::Form(form))
        .header("Referer", url)
        .header("X-CSRFToken", token);
    if !cookies.is_empty() {
        request = request.header("Cookie", cookies);
    }
    let reply = request.send().await.map_err(|reason| format!("{reason} It is not known whether the report arrived."))?;
    if is_check(&reply) {
        return Err(format!("The report was not sent. {BLOCKED}"));
    }
    if (200..400).contains(&reply.status) { Ok(()) } else { Err(format!("The report was not accepted (HTTP {})", reply.status)) }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let region = Region::of(payload);
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Show { fresh } => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(verb, data) => {
            let name = ui::text(&data, "name").to_owned();
            match verb.as_str() {
                "details" => {
                    // The history is a convenience; the details open without it too.
                    let _ = note(ctx, &data).await;
                    shared::push(state, json!({"slug": data["slug"], "name": name}));
                }
                "visit" => {
                    let reply = ui::open_url(ctx, &region.page(ui::text(&data, "slug"))).await?;
                    let _ = note(ctx, &data).await;
                    return Ok(reply);
                }
                "remove" => {
                    if !shared::confirm(ctx, "Remove this service?", "It is removed from the recent services.", "Remove").await? {
                        return Ok(sdk::unchanged());
                    }
                    change(ctx, move |services| services.retain(|known| known["slug"] != data)).await?;
                }
                "clear" => {
                    if !shared::confirm(ctx, "Clear the history?", "All recent services are removed.", "Clear").await? {
                        return Ok(sdk::unchanged());
                    }
                    change(ctx, Vec::clear).await?;
                }
                _ => {
                    let problem = ui::text(&data, "problem");
                    let label = PROBLEMS.iter().find(|(id, _)| *id == problem).map_or("", |(_, label)| *label);
                    let message = format!("“{label}” is reported publicly for {name} on Downdetector.");
                    if !shared::confirm(ctx, "Send this report?", &message, "Send Report").await? {
                        return Ok(sdk::unchanged());
                    }
                    report(region, ui::text(&data, "slug"), problem).await?;
                    return Ok(ui::hud(&format!("Report sent for {name}")));
                }
            }
            false
        }
    };
    let screen = shared::top(state);
    Ok(if screen["report"] == true {
        problems(state, region, &screen)
    } else if screen["slug"].is_string() {
        details(state, region, &screen, fresh).await
    } else {
        if op == shared::SEARCH && !refused() {
            tokio::time::sleep(shared::TYPING_PAUSE).await;
        }
        find(ctx, state, region, &screen, fresh).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_become_addresses() {
        for (name, slug) in [("GitHub", "github"), ("Société Générale", "societe-generale"), ("AT&T", "at-t"), ("  McDonald's! ", "mcdonalds")] {
            assert_eq!(slugify(name).as_deref(), Some(slug), "{name}");
        }
        for name in ["", "!!", "Сбербанк", "😀", &"x".repeat(200)] {
            assert_eq!(slugify(name), None, "{name}");
        }
    }

    #[test]
    fn regions_have_their_own_addresses() {
        let page = |locale: &str| Region::of(&json!({"preferences": {"locale": locale}})).page("x");
        assert_eq!(page("fr"), "https://downdetector.fr/statut/x/");
        assert_eq!(page("es"), "https://downdetector.es/estado/x/");
        assert_eq!(page("unknown"), "https://downdetector.com/status/x/");
        let results = Region::of(&json!({})).results("a&b ж");
        assert_eq!(results, "https://downdetector.com/search/?q=a%26b+%D0%B6");
    }

    #[test]
    fn results_are_read_once_with_their_names() {
        let page = r#"<style>.status-danger{}</style>
            <a href="/status/github/"><img class="x"></a>
            <a href="/status/github/"><h5>GitHub &amp; Co</h5><i class="signal-warning"></i></a>
            <a href="https://downdetector.com/status/ok-ru/?a=1"><span class="status-ok">OK.ru</span></a>
            <a href="/status/../x/">bad</a><a href="/about/">About</a>"#;
        let found = services(page);
        let rows: Vec<_> = found.iter().map(|s| (ui::text(s, "slug"), ui::text(s, "name"), ui::text(s, "level"))).collect();
        assert_eq!(rows, [("github", "GitHub & Co", ""), ("ok-ru", "OK.ru", "ok")]);
        assert!(services("").is_empty());
    }

    fn page(rows: usize) -> String {
        let points: Vec<Value> = (0..rows)
            .map(|n| json!({"timestampUtc": format!("2026-12-24T{n:02}:00:00+00:00"), "reportsValue": n, "baselineValue": 1}))
            .collect();
        let data = json!({"chartData": {"dataPoints": points}}).to_string().replace('"', "\\\"");
        format!("<h1> Git<b>Hub</b> </h1><p class='signal-danger'></p><script>push(\"{data}\")</script>")
    }

    #[test]
    fn numbers_and_chart_come_from_the_page() {
        let data = service(&page(8), "x");
        assert_eq!((ui::text(&data, "name"), ui::text(&data, "level"), &data["total"]), ("GitHub", "danger", &json!(28)));
        assert!(ui::text(&data, "peak").starts_with("7 at "));
        assert!(ui::text(&data, "chart").starts_with("data:image/svg+xml;base64,"));
    }

    #[test]
    fn pages_without_numbers_are_told_apart() {
        assert_eq!(service(&page(5), "x")["chart"], Value::Null);
        for text in ["", "chartData", "chartData dataPoints [", "chartData dataPoints ] [", "chartData dataPoints [ж]"] {
            assert!(points(text).is_empty(), "{text}");
            assert_eq!(service(text, "Имя")["name"], "Имя");
        }
    }
}
