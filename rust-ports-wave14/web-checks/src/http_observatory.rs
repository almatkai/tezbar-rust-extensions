//! HTTP Observatory: Mozilla's scan of the security headers of a website.
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::{Host, Url};

use crate::{
    html,
    shared::{self, Step},
};

const API: &str = "https://observatory-api.mdn.mozilla.net/api/v2/analyze";
const REPORT: &str = "https://developer.mozilla.org/en-US/observatory/analyze";
const DOCS: &str = "https://developer.mozilla.org";
const TITLE: &str = "HTTP Observatory";

/// A scan takes from a second to half a minute, so it runs beside its screen. `None` while it
/// is running. The key names the session, because closing a session ends its scan.
type Runs = BTreeMap<String, Option<Result<Arc<Value>, String>>>;
static RUNS: Mutex<Runs> = Mutex::new(BTreeMap::new());

fn runs() -> MutexGuard<'static, Runs> {
    RUNS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The host name in what the user typed: a domain or a whole address.
fn domain(input: &str) -> Result<String, String> {
    const HELP: &str = "Enter a public website, such as example.com";
    let word = input.split_whitespace().next().ok_or(HELP)?;
    let address = if word.contains("://") { word.to_owned() } else { format!("https://{word}") };
    let url = Url::parse(&address).map_err(|_| HELP)?;
    match url.host() {
        Some(Host::Domain(host)) if matches!(url.scheme(), "http" | "https") => {
            let host = host.trim_end_matches('.');
            if host.contains('.') { Ok(host.to_owned()) } else { Err(HELP.into()) }
        }
        _ => Err(HELP.into()),
    }
}

async fn scan(host: &str) -> Result<Value, String> {
    let reply = web::Request::get(shared::address(API, &[("host", host)])).timeout(90).send().await?;
    if (400..500).contains(&reply.status) && reply.status != 429 {
        // The service explains here why it cannot scan the site.
        let said = reply.json().map(|body| ui::clean_line(ui::text(&body, "message"), 300)).unwrap_or_default();
        if !said.is_empty() {
            return Err(said);
        }
    }
    let data = reply.success()?.json()?;
    if data["scan"]["grade"].is_string() {
        return Ok(data);
    }
    let reason = ui::clean_line(ui::text(&data["scan"], "error"), 300);
    Err(if reason.is_empty() { "The service did not return a result for this site".into() } else { reason })
}

fn result(test: &Value) -> (u8, &'static str) {
    match test["pass"].as_bool() {
        Some(false) => (0, "❌ Failed"),
        None => (1, "➖ Not applicable"),
        Some(true) => (2, "✅ Passed"),
    }
}

fn markdown(host: &str, data: &Value) -> String {
    let mut out = format!("# {}\n", ui::escape_markdown(host));
    let mut tests: Vec<&Value> = data["tests"].as_object().map(|tests| tests.values().collect()).unwrap_or_default();
    tests.sort_by_key(|test| (result(test).0, ui::text(test, "title").to_owned()));
    if tests.is_empty() {
        out.push_str("\nThe result has no details for the single tests.\n");
    }
    for test in tests.iter().take(60) {
        let title = ui::escape_markdown(&ui::clean_line(ui::text(test, "title"), 200));
        let points = test["score_modifier"].as_i64().unwrap_or_default();
        out.push_str(&format!("\n## {title}\n\n**{}**", result(test).1));
        if points != 0 {
            out.push_str(&format!(" · {points:+} points"));
        }
        out.push_str(&format!("\n\n{}\n", html::prose(ui::text(test, "score_description"))));
        let advice = html::prose(ui::text(test, "recommendation"));
        if test["pass"] == false && !advice.is_empty() {
            out.push_str(&format!("\n**What to do:** {advice}\n"));
        }
        let link = ui::text(test, "link");
        let link = if link.starts_with('/') { format!("{DOCS}{link}") } else { link.to_owned() };
        if let Some(link) = shared::markdown_target(&link) {
            out.push_str(&format!("\n[Read more]({link})\n"));
        }
    }
    out
}

fn moment(raw: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|at| at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|_| "Unknown".into())
}

fn facts(data: &Value) -> Vec<Value> {
    let scan = &data["scan"];
    let number = |key: &str| scan[key].as_i64().map_or("?".into(), |n| n.to_string());
    let grade = ui::clean_line(ui::text(scan, "grade"), 10);
    let mut facts = vec![
        shared::fact("Detail", "Grade", &grade),
        shared::fact("Detail", "Score", &number("score")),
        shared::fact("Detail", "Tests passed", &format!("{} of {}", number("tests_passed"), number("tests_quantity"))),
        shared::fact("Detail", "Scanned", &moment(ui::text(scan, "scanned_at"))),
    ];
    // The last scan with another grade shows which way the site is going.
    let before = shared::list(&data["history"]).iter().rev().find(|old| ui::text(old, "grade") != grade);
    if let Some(old) = before.filter(|old| old["grade"].is_string()) {
        let text = format!("{} on {}", ui::clean_line(ui::text(old, "grade"), 10), moment(ui::text(old, "scanned_at")));
        facts.push(shared::fact("Detail", "Grade before", &text));
    }
    facts
}

fn start(ctx: &ExtensionContext, key: &str, host: &str) -> Result<(), String> {
    runs().insert(key.to_owned(), None);
    let (session, key, host) = (ctx.clone(), key.to_owned(), host.to_owned());
    ctx.spawn(async move {
        let outcome = scan(&host).await.map(Arc::new);
        // The session may have ended or asked again meanwhile.
        if let Some(run) = runs().get_mut(&key) {
            *run = Some(outcome);
        }
        let _ = session.invalidate();
        // A redraw that met a running action was skipped; ask once more.
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        let _ = session.invalidate();
    })
}

fn draw(state: &mut Value, host: &str, run: Option<Result<Arc<Value>, String>>) -> Value {
    let page = shared::address(REPORT, &[("host", host)]);
    let mut view = ui::View::default();
    let open = view.action("Open Report in Browser", "open", page.as_str());
    state["drawn"] = json!(run.is_some());
    match run {
        None => {
            let text = format!("# Scanning {}\n\nMozilla's service is testing the site. This can take half a minute.", ui::escape_markdown(host));
            let root = ui::node("Detail", json!({"markdown": text, "isLoading": true, "actionIds": [open]}), vec![]);
            shared::finish(state, view, TITLE, root)
        }
        Some(Err(reason)) => {
            let heading = format!("Could not scan {host}");
            shared::failed(state, TITLE, &heading, &reason, Some(("Open Report in Browser", &page)))
        }
        Some(Ok(data)) => {
            let actions = [open, view.action("Copy Result as JSON", "json", Value::Null), view.action("Scan Again", "refresh", Value::Null)];
            let mut root = ui::node("Detail", json!({"markdown": markdown(host, &data), "actionIds": actions}), vec![]);
            root["metadata"] = ui::node("Detail.Metadata", json!({}), facts(&data));
            shared::finish(state, view, TITLE, root)
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let session = ui::text(payload, "sessionId").to_owned();
    if op == "extension:dispose-session" {
        runs().remove(&session);
        return Ok(sdk::unchanged());
    }
    if op == shared::RUN {
        state["host"] = json!(domain(ui::text(&payload["argumentValues"], "url"))?);
    }
    let host = ui::text(state, "host").to_owned();
    if op == shared::REFRESH {
        let run = runs().get(&session).cloned().flatten();
        return Ok(if run.is_some() && state["drawn"] != true { draw(state, &host, run) } else { sdk::unchanged() });
    }
    match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Show { fresh } => {
            let known = runs().get(&session).cloned();
            let run = match known {
                Some(run) if op != shared::RUN && !(fresh && run.is_some()) => run,
                _ => {
                    start(ctx, &session, &host)?;
                    None
                }
            };
            Ok(draw(state, &host, run))
        }
        Step::Done(reply) => Ok(reply),
        Step::Verb(..) => {
            let run = runs().get(&session).cloned().flatten();
            let Some(Ok(data)) = run else { return Err("There is no result to copy".into()) };
            let text = serde_json::to_string_pretty(&*data).map_err(|_| "The result could not be written as JSON")?;
            ui::copy_text(ctx, &text, "Copied").await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_are_taken_from_addresses() {
        for (input, expected) in [
            (" example.com ", "example.com"),
            ("https://www.Example.com:8443/a?b#c", "www.example.com"),
            ("example.com/path and more", "example.com"),
            ("пример.рф", "xn--e1afmkfd.xn--p1ai"),
            ("httpbin.org", "httpbin.org"),
        ] {
            assert_eq!(domain(input).as_deref(), Ok(expected), "{input}");
        }
        for bad in ["", "   ", "localhost", "127.0.0.1", "[::1]", "ftp://example.com", "https://", "😀 x"] {
            assert!(domain(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn failed_tests_come_first_with_advice() {
        let data = json!({"tests": {
            "a": {"title": "Alpha", "pass": true, "score_modifier": 5, "score_description": "<p>Good</p>", "recommendation": "none"},
            "b": {"title": "Beta", "pass": false, "score_modifier": -20, "score_description": "Uses <code>x</code>",
                  "recommendation": "<p>Remove it</p>", "link": "/en-US/docs/x"},
            "c": {"title": "Gamma", "pass": null, "score_modifier": 0},
        }});
        let text = markdown("a.b", &data);
        let at = |needle: &str| text.find(needle).unwrap_or_else(|| panic!("{needle} in {text}"));
        assert!(at("Beta") < at("Gamma") && at("Gamma") < at("Alpha"));
        assert!(at("-20 points") < at("Remove it") && text.contains("+5 points") && !text.contains("none"));
        assert!(text.contains("(https://developer.mozilla.org/en-US/docs/x)") && text.contains("`x`"));
    }

    #[test]
    fn missing_fields_do_not_panic() {
        markdown("", &json!({}));
        markdown("", &json!({"tests": {"a": {}, "b": 1}}));
        assert_eq!(facts(&json!({})).len(), 4);
        let data = json!({"scan": {"grade": "A"}, "history": [{"grade": "F", "scanned_at": "x"}, {"grade": "A"}]});
        assert_eq!(facts(&data)[4]["props"]["text"], "F on Unknown");
    }
}
