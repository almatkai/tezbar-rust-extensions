//! Cache-Control Builder: puts together the value of the response header step by step.
use crate::kit::{self, array, detail, list, note, text, After, App, Call, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const REFERENCE: &str = "https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Cache-Control";
const STORE: &str = "cache-control";
const UNITS: [(&str, f64); 7] = [
    ("seconds", 1.0),
    ("minutes", 60.0),
    ("hours", 3_600.0),
    ("days", 86_400.0),
    ("weeks", 604_800.0),
    ("months", 86_400.0 * 365.25 / 12.0),
    ("years", 86_400.0 * 365.25),
];
const CHECKS: [&str; 3] = ["immutable", "must-revalidate", "proxy-revalidate"];
const TIMES: [&str; 3] = ["s-maxage", "stale-while-revalidate", "stale-if-error"];

/// Every directive in the order in which the header names them, with a line and an explanation.
const DIRECTIVES: [(&str, &str, &str); 13] = [
    ("private", "Only the browser may keep it", "Only a cache that serves one person, such as the browser, may keep the response. Use it for pages that depend on who is signed in, so that a proxy or a CDN never hands them to somebody else."),
    ("public", "Every cache may keep it, even after a request with an Authorization header", "Any cache may keep the response, also a shared one. A shared cache normally leaves answers to requests with an `Authorization` header alone; this directive lifts that. Without such a header it is rarely needed."),
    ("no-cache", "Keep it, but ask the server before every use", "Caches may keep the response but have to ask the server whether it is still current each time before they use it. The name misleads: to keep the response out of caches altogether, use `no-store`."),
    ("max-age", "How long it stays fresh", "The response is fresh for this many seconds after the server made it. Until then a cache can use it without asking. The time it already spent in other caches, given in the `Age` header, counts too."),
    ("s-maxage", "How long it stays fresh in shared caches", "The same as `max-age`, but only for shared caches such as a CDN. They follow this value instead of `max-age`; browsers ignore it."),
    ("stale-while-revalidate", "Use the old copy while a new one is fetched", "For this many seconds after the response is no longer fresh, a cache may still answer with it at once while it fetches a new one in the background."),
    ("stale-if-error", "Use the old copy when the server fails", "For this many seconds after the response is no longer fresh, a cache may still use it if the server answers with an error such as 500, 502, 503 or 504."),
    ("immutable", "It never changes, for example a file with a hash in its name", "The content does not change while it is fresh, so a browser does not have to ask again even when the page is reloaded. It fits files that get a new address with every version."),
    ("must-revalidate", "Never use an old copy without asking", "Once the response is no longer fresh, a cache must ask the server before it uses it again, and answers with an error when the server cannot be reached."),
    ("proxy-revalidate", "The same for shared caches only", "Works like `must-revalidate`, but only for shared caches such as proxies and CDNs."),
    ("no-transform", "Nobody on the way may change the content", "Proxies and other servers on the way must not change the content, for example by making images smaller."),
    ("must-understand", "Keep it only if the status code is understood", "A cache may keep the response only if it knows the caching rules for its status code. It is sent together with `no-store`, which caches that do not know this directive follow instead."),
    ("no-store", "Do not keep it at all", "No cache of any kind may keep the response. Use it for content that must not stay on a disk."),
];

fn known(directive: &str) -> usize {
    let name = directive.split('=').next().unwrap_or_default();
    DIRECTIVES.iter().position(|(known, ..)| *known == name).unwrap_or(DIRECTIVES.len())
}

fn summary(directive: &str) -> &'static str {
    DIRECTIVES.get(known(directive)).map_or("", |(_, summary, _)| summary)
}

/// The title in explanations: `max-age=N` for the ones with a time.
fn heading(directive: &str) -> String {
    let name = directive.split('=').next().unwrap_or_default();
    if name == "max-age" || TIMES.contains(&name) { format!("{name}=N") } else { name.to_owned() }
}

fn explanation(directive: &str) -> String {
    DIRECTIVES.get(known(directive)).map_or(String::new(), |(.., text)| format!("#### {}\n\n{text}\n\n", heading(directive)))
}

fn header(directives: &[String], separator: &str) -> String {
    let mut sorted = directives.to_vec();
    sorted.sort_by_key(|d| known(d));
    sorted.join(separator)
}

/// Seconds in what was typed, such as "1.5" with the unit "hours".
fn seconds(typed: &str, unit: &str) -> Option<String> {
    let typed = typed.trim_start();
    let mut dot = false;
    let end = typed.find(|c: char| !c.is_ascii_digit() && !(c == '.' && !std::mem::replace(&mut dot, true))).unwrap_or(typed.len());
    let number: f64 = typed.get(..end)?.parse().ok()?;
    let factor = UNITS.iter().find(|(name, _)| *name == unit).map_or(3_600.0, |(_, factor)| *factor);
    let total = (number * factor).round();
    // Beyond this a number is no longer exact.
    (1.0..=9.0e15).contains(&total).then(|| format!("{total:.0}"))
}

fn strings(value: &Value) -> Vec<String> {
    array(value).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn with(mut base: Vec<String>, more: impl IntoIterator<Item = String>) -> Vec<String> {
    base.extend(more);
    base
}

/// Everything chosen on the page with the options.
fn chosen(screen: &Value) -> Vec<String> {
    let mut all = strings(&screen["base"]);
    all.extend(screen["check"].as_str().map(str::to_owned));
    all.extend(TIMES.iter().filter_map(|name| Some(format!("{name}={}", screen["times"][*name].as_str()?))));
    if screen["no-transform"] == true {
        all.push("no-transform".into());
    }
    if screen["must-understand"] == true {
        all.extend(["must-understand".into(), "no-store".into()]);
    }
    all
}

fn docs(view: &mut View, directive: &str) -> String {
    view.action(&format!("Explain {}", heading(directive)), "push", json!({"at": "docs", "directive": directive}))
}

fn result(directives: Vec<String>) -> Value {
    json!({"at": "result", "directives": directives})
}

fn duration(directive: &str, base: Vec<String>, times: Value) -> Value {
    json!({"at": "duration", "directive": directive, "base": base, "times": times, "query": "1", "server": true})
}

fn start(view: &mut View) -> Page {
    let mut rows = vec![];
    let anywhere = "Browser, proxies, CDNs";
    for (name, subtitle, place) in [
        ("shared", "Browsers and shared caches may keep it", anywhere),
        ("public", summary("public"), anywhere),
        ("private", summary("private"), "Browser"),
        ("no-store", summary("no-store"), ""),
    ] {
        let base = if name == "shared" { vec![] } else { vec![name.to_owned()] };
        let first = if name == "no-store" { view.action("Finish", "push", result(base)) } else { view.action("Select", "push", duration("max-age", base, Value::Null)) };
        let mut actions = vec![first];
        if name != "shared" {
            actions.push(docs(view, name));
        }
        rows.push(Row { id: name, title: name, subtitle, accessories: vec![note(place)], actions, ..Row::default() }.build());
    }
    Page::new("Cache-Control", list(rows, json!({"searchBarPlaceholder": "Where may the response be kept?"})))
}

fn durations(screen: &Value, view: &mut View) -> Page {
    let (directive, query, unit) = (text(screen, "directive"), text(screen, "query"), text(screen, "unit"));
    let base = || strings(&screen["base"]);
    let main = directive == "max-age";
    let mut rows = vec![];
    if let Some(seconds) = seconds(query, unit) {
        let entry = format!("{directive}={seconds}");
        let mut actions = vec![];
        if main {
            let all = with(base(), [entry]);
            actions.push(view.action("Select", "push", json!({"at": "options", "base": all, "times": {}})));
            actions.push(view.action("Finish", "push", result(all)));
        } else {
            actions.push(view.action("Select", "time", json!(seconds)));
        }
        actions.push(docs(view, directive));
        rows.push(Row { id: "duration", title: &seconds, subtitle: "seconds", actions, ..Row::default() }.build());
    }
    if main {
        let finish = view.action("Finish", "push", result(with(base(), ["no-cache".to_owned()])));
        let actions = vec![finish, docs(view, "no-cache")];
        rows.push(Row { id: "no-cache", title: "no-cache", subtitle: summary("no-cache"), actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "Type a Number", "For example 1 or 1.5. The unit is in the menu beside the search field.", &[]));
    }
    let mut props = kit::searching(query, "How long may it be used?");
    props["searchBarAccessory"] = view.dropdown("Unit", unit, "unit", UNITS.iter().map(|(name, _)| (*name, *name)));
    Page::new(format!("{directive}="), list(rows, props))
}

fn options(screen: &Value, view: &mut View) -> Page {
    let finish = view.action("Finish Header", "push", result(chosen(screen)));
    let split = view.action(if screen["docs"] == true { "Hide Explanations" } else { "Show Explanations Beside" }, "split", Value::Null);
    let row = |view: &mut View, name: &str, set: bool, time: Option<&str>| {
        let first = if TIMES.contains(&name) && !set {
            view.action("Select", "push", duration(name, vec![], screen["times"].clone()))
        } else {
            view.action(if set { "Deselect" } else { "Select" }, "toggle", json!(name))
        };
        let time = time.map(|seconds| note(format!("{seconds} seconds")));
        let mut item = Row {
            id: name,
            title: name,
            subtitle: summary(name),
            icon: json!(if set { "✅" } else { "⚪️" }),
            accessories: time.into_iter().collect(),
            actions: vec![first, finish.clone(), split.clone(), docs(view, name)],
            ..Row::default()
        }
        .build();
        if screen["docs"] == true {
            kit::aside(&mut item, &format!("{}[Reference on MDN]({REFERENCE})", explanation(name)), vec![]);
        }
        item
    };
    let checks = CHECKS.iter().map(|name| row(view, name, screen["check"] == *name, None)).collect();
    let mut others: Vec<Value> = TIMES
        .iter()
        .map(|name| {
            let time = screen["times"][*name].as_str();
            row(view, name, time.is_some(), time)
        })
        .collect();
    others.extend(["no-transform", "must-understand"].map(|name| row(view, name, screen[name] == true, None)));
    let sections = vec![ui::section("Asking the Server Again", checks), ui::section("Other", others)];
    Page::new("Other Options", list(sections, json!({"isShowingDetail": screen["docs"] == true})))
}

struct Builder;

impl App for Builder {
    fn home(&self, _: Call) -> Value {
        json!({"at": "start"})
    }

    async fn load(&self, call: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "at") == "duration" && screen["unit"].is_null() {
            let saved = sdk::read_store(call.ctx, STORE).await?;
            let unit = UNITS.iter().map(|(name, _)| *name).find(|name| saved["unit"] == *name).unwrap_or("hours");
            screen["unit"] = json!(unit);
        }
        Ok(())
    }

    fn draw(&self, _: Call, screen: &Value, view: &mut View) -> Page {
        match text(screen, "at") {
            "duration" => durations(screen, view),
            "options" => options(screen, view),
            "docs" => {
                let directive = text(screen, "directive");
                let actions = view.link_actions("Open Reference on MDN", "Copy Reference Link", REFERENCE);
                Page::new(heading(directive), detail(&format!("{}[Reference on MDN]({REFERENCE})", explanation(directive)), vec![], actions))
            }
            "result" => {
                let directives = strings(&screen["directives"]);
                let spaced = header(&directives, ", ");
                let mut actions = vec![
                    view.action("Copy Header Value", "copy", spaced.as_str()),
                    view.action("Copy Header Value Without Spaces", "copy", header(&directives, ",")),
                ];
                actions.push(view.action("Open Reference on MDN", "open", REFERENCE));
                let mut sorted = directives;
                sorted.sort_by_key(|d| known(d));
                let about: String = sorted.iter().map(|d| explanation(d)).collect();
                Page::new("Cache-Control", detail(&format!("# Cache-Control: {spaced}\n\n{about}[Reference on MDN]({REFERENCE})"), vec![], actions))
            }
            _ => start(view),
        }
    }

    async fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "unit" => {
                let unit = call.field("value").to_owned();
                if !UNITS.iter().any(|(name, _)| *name == unit) {
                    return Ok(After::Stay);
                }
                screen["unit"] = json!(unit);
                kit::change(call.ctx, STORE, move |store| {
                    store["unit"] = json!(unit);
                    Ok(())
                })
                .await?;
            }
            "time" => {
                let mut times = screen["times"].as_object().cloned().unwrap_or_default();
                times.insert(text(screen, "directive").to_owned(), data);
                return Ok(After::Return(json!({"times": times})));
            }
            "split" => screen["docs"] = json!(screen["docs"] != true),
            "toggle" => {
                let name = data.as_str().unwrap_or_default();
                if CHECKS.contains(&name) {
                    screen["check"] = if screen["check"] == name { Value::Null } else { json!(name) };
                } else if TIMES.contains(&name) {
                    if let Some(times) = screen["times"].as_object_mut() {
                        times.remove(name);
                    }
                } else if ["no-transform", "must-understand"].contains(&name) {
                    screen[name] = json!(screen[name] != true);
                }
            }
            _ => return Ok(After::Stay),
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Builder, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_numbers_become_seconds() {
        for (typed, unit, expected) in [
            ("1", "hours", Some("3600")),
            (" 1.5 h", "minutes", Some("90")),
            ("1", "months", Some("2629800")),
            ("1", "years", Some("31557600")),
            ("2", "weeks", Some("1209600")),
            (".5", "days", Some("43200")),
            ("1.2.3", "seconds", Some("1")),
            ("0", "hours", None),
            ("-1", "hours", None),
            ("", "hours", None),
            ("час", "hours", None),
            ("99999999999999999999999", "years", None),
        ] {
            assert_eq!(seconds(typed, unit).as_deref(), expected, "{typed} {unit}");
        }
    }

    #[test]
    fn the_header_has_a_fixed_order() {
        let screen = json!({"base": ["public", "max-age=60"], "check": "immutable", "times": {"stale-if-error": "5", "s-maxage": "10"}, "no-transform": true, "must-understand": true});
        assert_eq!(
            header(&chosen(&screen), ", "),
            "public, max-age=60, s-maxage=10, stale-if-error=5, immutable, no-transform, must-understand, no-store"
        );
        assert_eq!(header(&["no-cache".into(), "private".into()], ","), "private,no-cache");
        assert_eq!((heading("max-age=5"), heading("public")), ("max-age=N".into(), "public".into()));
        for (name, summary, text) in DIRECTIVES {
            assert!(!summary.is_empty() && explanation(name).contains(text));
        }
    }
}
