//! CRT Name: the subdomains that crt.name found in certificate transparency logs.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://crt.name/v1/search";
const SITE: &str = "https://crt.name/";
/// Large domains have hundreds of thousands of names: google.com is a 15 MB answer.
const LIMIT: usize = 64 * 1024 * 1024;
const FRESH: Duration = Duration::from_secs(15 * 60);
/// The app accepts no larger message from an extension.
const CLIPBOARD_LIMIT: usize = 15 * 1024 * 1024;
const SORTS: [(&str, &str); 3] = [
    ("first-seen-ascending", "First Seen: Oldest First"),
    ("first-seen-descending", "First Seen: Newest First"),
    ("alphabetical", "Alphabetical"),
];

#[derive(Deserialize)]
struct Hit {
    sub: String,
    first_seen: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct Name {
    host: String,
    /// Seconds since 1970, when the date is known.
    seen: Option<i64>,
}

struct Found {
    names: Vec<Name>,
    at: Instant,
}

/// Results are too large for the session state, so they are kept here, by domain.
static FOUND: Mutex<Option<HashMap<String, Arc<Found>>>> = Mutex::new(None);

fn known(apex: &str) -> Option<Arc<Found>> {
    FOUND.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.get(apex).cloned()
}

fn remember(apex: &str, names: Vec<Name>) {
    let mut found = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    let found = found.get_or_insert_default();
    if found.len() >= 8 {
        let oldest = found.iter().min_by_key(|(_, f)| f.at).map(|(apex, _)| apex.clone());
        oldest.and_then(|apex| found.remove(&apex));
    }
    found.insert(apex.to_owned(), Arc::new(Found { names, at: Instant::now() }));
}

/// `https://*.Example.com/x` means example.com.
fn apex(input: &str) -> Option<String> {
    let host = kit::hostname(input)?;
    let host = host.strip_prefix("*.").unwrap_or(&host);
    (host.contains('.') && host.split('.').all(kit::registrable_label)).then(|| host.to_owned())
}

/// One entry per name, with the earliest date that is known for it.
fn normalize(hits: Vec<Hit>) -> Vec<Name> {
    let mut places: HashMap<String, usize> = HashMap::new();
    let mut names: Vec<Name> = vec![];
    for hit in hits {
        let host = ui::clean_line(&hit.sub, 300).trim_end_matches('.').to_lowercase();
        if host.is_empty() {
            continue;
        }
        let seen = hit.first_seen.as_deref().and_then(kit::when).map(|t| t.timestamp());
        match places.get(&host) {
            Some(place) => {
                let known = &mut names[*place].seen;
                *known = [*known, seen].into_iter().flatten().min();
            }
            None => {
                places.insert(host.clone(), names.len());
                names.push(Name { host, seen });
            }
        }
    }
    names
}

/// Names without a date come last in both orders by date.
fn sort(names: &mut [&Name], order: &str) {
    match order {
        "alphabetical" => names.sort_by(|a, b| a.host.cmp(&b.host)),
        "first-seen-descending" => {
            names.sort_by(|a, b| b.seen.cmp(&a.seen).then_with(|| a.host.cmp(&b.host)));
        }
        _ => names.sort_by_key(|name| (name.seen.is_none(), name.seen, name.host.as_str())),
    }
}

fn joined(names: &[&Name]) -> String {
    names.iter().map(|n| n.host.as_str()).collect::<Vec<_>>().join("\n")
}

fn matching<'a>(names: &'a [Name], query: &str) -> Vec<&'a Name> {
    let query = query.trim().to_lowercase();
    names.iter().filter(|n| n.host.contains(&query)).collect()
}

fn order(screen: &Value) -> &str {
    let chosen = text(screen, "sort");
    SORTS.iter().map(|(value, _)| *value).find(|value| *value == chosen).unwrap_or(SORTS[0].0)
}

async fn search(apex: &str) -> Result<(), Fault> {
    let titled = |message: String| Fault {
        link: Some(("Open crt.name".into(), SITE.into())),
        ..Fault::titled("Search Failed", message)
    };
    let query = [("apex", apex), ("format", "json"), ("dates", "1")];
    let url = Url::parse_with_params(API, query).map_err(|_| "That domain cannot be searched")?;
    let reply = web::Request::get(url).limit(LIMIT).timeout(75).send().await.map_err(titled)?;
    if reply.status == 400 {
        let said = ui::clean_line(&reply.text(), 300);
        return Err(titled(format!("crt.name does not accept this domain: {said}")));
    }
    let reply = reply.success().map_err(titled)?;
    let names = tokio::task::spawn_blocking(move || {
        // A domain without results is sent as `null` or as an empty list.
        serde_json::from_slice::<Option<Vec<Hit>>>(&reply.body).map(|hits| normalize(hits.unwrap_or_default()))
    })
    .await
    .ok()
    .and_then(Result::ok)
    .ok_or_else(|| titled("crt.name sent an answer that cannot be read".into()))?;
    remember(apex, names);
    Ok(())
}

struct Crt;

impl App for Crt {
    fn home(&self, payload: &Value) -> Value {
        let argument = text(&payload["argumentValues"], "apex");
        json!({"server": true, "query": "", "asked": ui::clean_line(argument, 300), "apex": apex(argument), "sort": SORTS[0].0})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let Some(apex) = screen["apex"].as_str().map(str::to_owned) else {
            let message = "Run the command again with a domain such as example.com.";
            return Err(Fault::titled("Enter a Valid Domain", message));
        };
        let why = text(screen, "why").to_owned();
        let shown = if why == "more" { screen["shown"].as_u64().unwrap_or(0) + kit::PAGE } else { kit::PAGE };
        screen["shown"] = json!(shown);
        let usable = known(&apex).is_some_and(|found| match why.as_str() {
            "refresh" => false,
            "open" => found.at.elapsed() < FRESH,
            _ => true,
        });
        if !usable {
            search(&apex).await?;
        }
        let total = known(&apex).map_or(0, |found| matching(&found.names, text(screen, "query")).len());
        screen["more"] = json!(total as u64 > shown);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (apex, query) = (text(screen, "apex"), text(screen, "query").trim());
        let found = known(apex);
        let names: &[Name] = found.as_ref().map_or(&[], |f| &f.names);
        let mut hits = matching(names, query);
        sort(&mut hits, order(screen));
        let shown = screen["shown"].as_u64().unwrap_or(kit::PAGE) as usize;
        let rows: Vec<Value> = hits.iter().take(shown).map(|name| row(name, apex, view)).collect();
        let total = kit::thousands(names.len() as u64);
        let children = if rows.is_empty() {
            let mut ids = vec![];
            if !names.is_empty() {
                ids.push(view.action("Copy All Subdomains", "copy-all", Value::Null));
            }
            ids.push(kit::refresh(view));
            ids.push(view.action("Open crt.name", "open", SITE));
            let (title, hint) = if names.is_empty() {
                ("No Subdomains Found", format!("crt.name has no names for {apex}."))
            } else {
                ("No Matching Subdomains", format!("None of the {total} names contains “{query}”."))
            };
            ui::empty("List.EmptyView", title, &hint, &ids)
        } else if query.is_empty() {
            ui::section(&format!("{total} Subdomains"), rows)
        } else {
            ui::section(&format!("{} of {total} Subdomains", kit::thousands(hits.len() as u64)), rows)
        };
        let dropdown = kit::choice(view, "Sort Subdomains", "sort", order(screen), false, &SORTS);
        let props = json!({
            "searchBarPlaceholder": format!("Filter the subdomains of {apex}"),
            "searchBarAccessory": dropdown,
            "pagination": {"hasMore": screen["more"], "pageSize": kit::PAGE},
        });
        Page::new(apex, kit::search_list(vec![children], props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "copy-all" {
            return Ok(After::Redraw);
        }
        let found = known(text(screen, "apex")).ok_or("Refresh the results first")?;
        let mut names: Vec<&Name> = found.names.iter().collect();
        sort(&mut names, order(screen));
        let list = joined(&names);
        if list.len() > CLIPBOARD_LIMIT {
            return Err(Fault::titled("Too Many Subdomains", "This list is too large for the clipboard."));
        }
        let said = format!("Copied {} subdomains", kit::thousands(names.len() as u64));
        Ok(After::Reply(kit::copy_now(ctx, &list, &said).await?))
    }
}

fn row(name: &Name, apex: &str, view: &mut View) -> Value {
    let url = format!("https://{}", name.host);
    let mut actions = vec![];
    // A wildcard is a pattern in a certificate, not a host that can be opened.
    let concrete = !name.host.contains('*');
    if concrete {
        actions.push(view.action("Open Subdomain", "open", url.as_str()));
    }
    actions.push(kit::copy(view, "Copy Subdomain", &name.host, "Copied the subdomain"));
    if concrete {
        actions.push(kit::copy(view, "Copy URL", &url, "Copied the URL"));
    }
    actions.push(view.action("Copy All Subdomains", "copy-all", Value::Null));
    actions.push(kit::refresh(view));
    actions.push(view.action("Open crt.name", "open", SITE));
    let seen = name
        .seen
        .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0))
        .map_or_else(|| "Unknown date".to_owned(), |t| t.format("%b %-d, %Y").to_string());
    Row {
        id: &name.host,
        title: &name.host,
        icon: kit::icon("Globe", if name.host == apex { "green" } else { "blue" }),
        accessories: vec![kit::note(seen)],
        actions,
        ..Default::default()
    }
    .build()
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Crt, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(sub: &str, first_seen: Option<&str>) -> Hit {
        Hit { sub: sub.into(), first_seen: first_seen.map(Into::into) }
    }

    #[test]
    fn the_domain_is_taken_from_any_address() {
        for (input, expected) in [
            ("Example.com", Some("example.com")),
            ("https://*.example.com/a", Some("example.com")),
            ("пример.рф", Some("xn--e1afmkfd.xn--p1ai")),
            ("example", None),
            ("a_b.com", None),
            ("-a.com", None),
            ("1.2.3.4", None),
            ("", None),
        ] {
            assert_eq!(apex(input).as_deref(), expected, "{input}");
        }
    }

    #[test]
    fn repeated_names_keep_the_earliest_real_date() {
        let names = normalize(vec![
            hit("A.example.com.", Some("2020-02-30T00:00:00Z")),
            hit("a.example.com", Some("2021-01-01T00:00:00Z")),
            hit("a.example.com", Some("2020-01-01T02:00:00+02:00")),
            hit(" ", None),
            hit("*.example.com", None),
        ]);
        assert_eq!(names.len(), 2);
        assert_eq!(names[0], Name { host: "a.example.com".into(), seen: Some(1_577_836_800) });
        assert_eq!(names[1].seen, None);
    }

    #[test]
    fn unknown_dates_come_last() {
        let name = |host: &str, seen| Name { host: host.into(), seen };
        let names = [name("b", Some(2)), name("n", None), name("a", Some(2)), name("c", Some(1))];
        for (order, expected) in [("", "c\na\nb\nn"), ("first-seen-descending", "a\nb\nc\nn"), ("alphabetical", "a\nb\nc\nn")] {
            let mut sorted: Vec<&Name> = names.iter().collect();
            sort(&mut sorted, order);
            assert_eq!(joined(&sorted), expected, "{order}");
        }
    }
}
