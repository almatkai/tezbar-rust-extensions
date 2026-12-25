//! Follows the redirects of an address one by one and shows each answer.
//!
//! Every visit is a plain GET without cookies or passwords, and only the head of the answer is
//! read. The number of redirects, the time and the length of addresses are limited, and a circle
//! of redirects ends the trace.
use crate::kit::{self, text, After, App, Fault, View};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    error::Error,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::Url;

/// From this length on, an address on the clipboard is offered when the command opens.
const LONG: usize = 500;
const LONGEST: usize = 32_000;
const MOST_REDIRECTS: i64 = 50;
const WHOLE_TRACE: Duration = Duration::from_secs(150);
/// How much of the headers of one answer is kept.
const HEADERS: usize = 32_000;

// ---- Following ----

/// The address the user means: `https://` is added when no scheme is given.
fn wanted(raw: &str) -> Result<Url, String> {
    let raw: String = raw.trim().chars().filter(|c| !c.is_control()).collect();
    if raw.len() > LONGEST {
        return Err("This address is too long.".into());
    }
    let lower = raw.to_ascii_lowercase();
    let full = if lower.starts_with("http://") || lower.starts_with("https://") {
        raw
    } else if lower.contains("://") && !lower.split("://").next().unwrap_or_default().contains(['/', '?', '.']) {
        return Err("Only addresses with http or https can be traced.".into());
    } else {
        format!("https://{raw}")
    };
    let url = Url::parse(&full).map_err(|_| "This is not a valid web address.")?;
    Ok(without_password(url))
}

/// A name and password in an address would be sent along as a sign-in.
fn without_password(mut url: Url) -> Url {
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url
}

/// Where an answer sends the visitor.
fn next(current: &Url, location: &str) -> Result<Url, String> {
    let url = current.join(location.trim()).map_err(|_| "The redirect leads to an address that is not valid.")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(format!("The redirect leads out of the web, to {}", kit::clip(url.as_str(), 200)));
    }
    if url.as_str().len() > LONGEST {
        return Err("The redirect leads to an address that is too long.".into());
    }
    Ok(without_password(url))
}

fn explain(error: &reqwest::Error, timeout: Duration) -> String {
    if error.is_timeout() {
        return format!("No answer within {} ms", timeout.as_millis());
    }
    let (mut reasons, mut cause) = (String::new(), error.source());
    while let Some(inner) = cause {
        reasons.push_str(&inner.to_string().to_lowercase());
        cause = inner.source();
    }
    let known = [
        ("dns", "The domain was not found"),
        ("certificate", "The security certificate of the server is not valid"),
        ("refused", "The server refused the connection"),
    ];
    known.iter().find(|(sign, _)| reasons.contains(sign)).map_or("The server could not be reached", |(_, words)| words).into()
}

fn kept(headers: &reqwest::header::HeaderMap) -> serde_json::Map<String, Value> {
    let (mut used, mut kept) = (0, serde_json::Map::new());
    for (name, value) in headers {
        let value = kit::plain(&String::from_utf8_lossy(value.as_bytes()), 8192);
        used += name.as_str().len() + value.len();
        if used > HEADERS {
            break;
        }
        // A header may come more than once.
        let joined = match kept.get(name.as_str()).and_then(Value::as_str) {
            Some(before) => format!("{before}, {value}"),
            None => value,
        };
        kept.insert(name.as_str().to_owned(), json!(joined));
    }
    kept
}

/// Visits `start` and whatever it redirects to.
async fn follow(start: Url, most: usize, timeout: Duration) -> Result<Value, String> {
    let client = kit::client()?;
    let (begun, mut seen) = (Instant::now(), BTreeSet::new());
    let (mut current, mut steps, mut redirects, mut error) = (start.clone(), vec![], 0, None);
    while redirects < most {
        if !seen.insert(current.as_str().to_owned()) {
            error = Some("The addresses redirect in a circle".to_owned());
            break;
        }
        let left = WHOLE_TRACE.saturating_sub(begun.elapsed());
        if left.is_zero() {
            error = Some("The trace took too long and was stopped".into());
            break;
        }
        let request = client.get(kit::routed(&current)).timeout(timeout.min(left)).header("Accept", "text/html,application/xhtml+xml,*/*;q=0.8").header("Accept-Language", "en-US,en;q=0.9").header("Cache-Control", "no-cache");
        // Only the head arrives here; dropping the answer closes the connection.
        let answer = match request.send().await {
            Ok(answer) => answer,
            Err(problem) => {
                error = Some(explain(&problem, timeout));
                break;
            }
        };
        let status = answer.status();
        steps.push(json!({"url": current.as_str(), "status": status.as_u16(), "words": status.canonical_reason().unwrap_or_default(), "headers": kept(answer.headers())}));
        let location = answer.headers().get("location").filter(|_| status.is_redirection()).map(|l| String::from_utf8_lossy(l.as_bytes()).into_owned());
        let Some(location) = location else { break };
        match next(&current, &location) {
            Ok(url) => (current, redirects) = (url, redirects + 1),
            Err(problem) => {
                error = Some(problem);
                break;
            }
        }
    }
    Ok(json!({
        "original": start.as_str(), "final": current.as_str(), "steps": steps, "redirects": redirects,
        "complete": error.is_none() && redirects < most, "error": error,
    }))
}

// ---- Tracking parameters ----

/// Parameters that only serve to follow people around.
const TRACKERS: &[&str] = &[
    // Google
    "utm_source", "utm_medium", "utm_campaign", "utm_term", "utm_content", "gclid", "gclsrc", "dclid", "gbraid", "wbraid", "_ga", "_gl",
    // Facebook, Instagram, Microsoft, X
    "fbclid", "fb_action_ids", "fb_action_types", "fb_ref", "fb_source", "igshid", "igsh", "msclkid", "ref_src", "ref_url", "share", "shared",
    // Newsletters and campaigns
    "mc_cid", "mc_eid", "inf_ver", "inf_ctx", "_hsenc", "_hsmi", "vero_conv", "vero_id", "pk_campaign", "pk_kwd", "mkt_tok", "newsletter_id", "email_id", "subscriber_id", "cmpid", "WT.mc_id", "s_cid", "ncid",
    // Affiliates
    "affiliate_id", "aff_id", "click_id", "clickid", "zanpid", "ranMID", "ranEAID", "ranSiteID", "_branch_match_id", "_branch_referrer", "trk", "trkCampaign", "ref", "referrer", "source", "medium", "campaign",
];

/// The beginnings of names that are used the same way.
const BEGINNINGS: [&str; 11] = ["track", "trk", "tid", "cid", "sid", "eid", "campaign", "source", "medium", "ref", "click"];

fn only(text: &str, more: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c))
}

/// Two capitals, then small letters, then a capital: typical for encoded data.
fn mixed(text: &str) -> bool {
    let kinds: Vec<u8> = text.bytes().map(|b| if b.is_ascii_uppercase() { b'A' } else if b.is_ascii_lowercase() { b'a' } else { b'-' }).collect();
    let mut at = 0;
    while at < kinds.len() {
        let run = kinds[at..].iter().take_while(|kind| **kind == b'a').count();
        if run > 0 && at >= 2 && kinds[at - 2..at] == *b"AA" && kinds.get(at + run) == Some(&b'A') {
            return true;
        }
        at += run.max(1);
    }
    false
}

fn tracks(name: &str, value: &str) -> bool {
    let lower = name.to_lowercase();
    TRACKERS.contains(&name)
        || BEGINNINGS.iter().any(|beginning| lower.starts_with(beginning))
        || (name.len() > 10 && only(name, "_-") && value.len() > 20 && only(value, "_=+/-"))
        || (name.len() > 5 && only(name, "_") && value.len() > 30 && (mixed(value) || only(value.trim_end_matches('='), "+/")))
}

/// The address without tracking parameters. Nothing else in it changes.
fn clean(address: &str) -> String {
    let Ok(mut url) = Url::parse(address) else { return address.to_owned() };
    let parts: Vec<(String, String, String)> = url
        .query()
        .unwrap_or_default()
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (name, value) = url::form_urlencoded::parse(part.as_bytes()).next().unwrap_or_default();
            (part.to_owned(), name.into_owned(), value.into_owned())
        })
        .collect();
    let left: Vec<&str> = parts.iter().filter(|(_, name, value)| !tracks(name, value)).map(|(part, ..)| part.as_str()).collect();
    if left.len() < parts.len() {
        let query = left.join("&");
        url.set_query(Some(query.as_str()).filter(|query| !query.is_empty()));
    }
    // Some links carry their parameters in the path, without a question mark.
    if let Some((path, _)) = url.path().to_owned().split_once('&') {
        url.set_path(path);
    }
    url.into()
}

// ---- Texts ----

/// The address with at most the beginning of its query.
fn short(address: &str) -> String {
    match address.split_once('?') {
        Some((page, query)) => format!("{page}?{}", kit::clip(query, 20)),
        None => kit::clip(address, 200),
    }
}

fn length(characters: usize) -> String {
    if characters > 100 { format!("{:.1}k chars", characters as f64 / 1000.0) } else { format!("{characters} chars") }
}

fn answered(step: &Value) -> String {
    format!("{} {}", step["status"], text(step, "words")).trim().to_owned()
}

fn report(trace: &Value) -> String {
    let (last, steps) = (text(trace, "final"), kit::array(&trace["steps"]));
    let mut lines = vec!["Redirect trace".to_owned(), format!("Original: {}", text(trace, "original")), format!("Final: {last}")];
    if clean(last) != last {
        lines.push(format!("Clean: {}", clean(last)));
    }
    lines.push(format!("Redirects: {}", trace["redirects"]));
    lines.push(String::new());
    lines.extend(steps.iter().enumerate().map(|(index, step)| format!("{}. {} - {}", index + 1, answered(step), text(step, "url"))));
    if let Some(error) = trace["error"].as_str() {
        lines.extend([String::new(), format!("Error: {error}")]);
    }
    lines.join("\n")
}

fn addresses(steps: &[Value]) -> String {
    steps.iter().map(|step| text(step, "url")).collect::<Vec<_>>().join("\n")
}

// ---- Views ----

struct Tracer {
    payload: Value,
}

async fn clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    let reply = ctx.host("host.clipboard.read", json!({"format": "content"})).await?;
    Ok(text(&reply, "text").trim().to_owned())
}

fn is_web(raw: &str) -> bool {
    raw.starts_with("http://") || raw.starts_with("https://")
}

fn page(view: &mut View, action: &str, title: &str, url: &str) -> String {
    view.action(action, "push", json!({"title": title, "url": url}))
}

impl Tracer {
    fn setting(&self, name: &str, usual: i64) -> i64 {
        kit::preference(&self.payload, name).parse().unwrap_or(usual)
    }

    fn start_page(&self, screen: &Value, view: &mut View) -> Value {
        let waiting = text(screen, "clipboard");
        if !waiting.is_empty() {
            let trace = view.action("Trace This URL", "trace", Value::Null);
            let copy = kit::copy(view, "Copy Full URL", waiting, "Copied the Full URL");
            let clear = view.action("Clear Clipboard Detection", "clear", Value::Null);
            let row = kit::row("clipboard", "Trace the Long URL From the Clipboard", &short(waiting), "raycast-clipboard", &[&length(waiting.len())], vec![trace, copy, clear]);
            return ui::section("Clipboard URL Detected", vec![row]);
        }
        let check = view.action("Check Clipboard", "check", Value::Null);
        let rows = vec![
            kit::row("type", "Type or Paste an Address", "Web addresses, short links, links from mails", "raycast-link", &[], vec![check.clone()]),
            kit::row("long", "Trace a Very Long Address", "Copy it first, then choose Check Clipboard", "raycast-clipboard", &[], vec![check]),
        ];
        ui::section("How to Use", rows)
    }

    fn summary(&self, trace: &Value, view: &mut View) -> Value {
        let (first, last, steps) = (text(trace, "original"), text(trace, "final"), kit::array(&trace["steps"]));
        let cleaned = clean(last);
        let copy_last = kit::copy(view, "Copy Final URL", last, "Copied the Final URL");
        let open_last = view.action("Open Final URL", "open", last);
        let copy_first = kit::copy(view, "Copy Original URL", first, "Copied the Original URL");
        let copy_report = kit::copy(view, "Copy Full Chain Report", &report(trace), "Copied the Report");
        let copy_all = kit::copy(view, "Copy All URLs", &addresses(steps), "Copied All URLs");
        let copy_clean = kit::copy(view, "Copy Clean URL (No Tracking)", &cleaned, "Copied the Clean URL");
        let show_last = page(view, "Show Full URL", "Full URL", last);
        let show_clean = page(view, "Show Clean URL", "Clean URL", &cleaned);
        let again = kit::refresh(view);
        let redirects = usize::try_from(trace["redirects"].as_u64().unwrap_or(0)).unwrap_or(0);
        let state = if trace["complete"] == true { "Complete" } else { "Incomplete" };
        let mut rows = vec![
            kit::row("summary", &kit::count(redirects, "redirect"), &format!("From: {}", short(first)), "raycast-globe", &[state], vec![copy_last.clone(), open_last.clone(), copy_first.clone(), copy_report.clone(), copy_all, again]),
            kit::row("final", "Final Destination", &short(last), "raycast-checkmark", &[&length(last.len())], vec![copy_last, open_last, copy_clean, copy_first, copy_report, show_last, show_clean.clone()]),
        ];
        if cleaned != last {
            let less = last.len().saturating_sub(cleaned.len());
            let sizes = format!("Original {} characters, clean {}, removed {less}", last.len(), cleaned.len());
            let actions = vec![
                kit::copy(view, "Copy Clean URL", &cleaned, "Copied the Clean URL"),
                view.action("Open Clean URL", "open", cleaned.as_str()),
                kit::copy(view, "Copy Original Final URL", last, "Copied the Final URL"),
                show_clean,
                view.action("Compare URLs", "say", json!({"title": "URL Comparison", "message": sizes})),
            ];
            rows.push(kit::row("clean", "Clean URL (Tracking Removed)", &short(&cleaned), "raycast-minus", &[&format!("{less} chars removed")], actions));
        }
        ui::section("Summary", rows)
    }

    fn step(&self, steps: &[Value], index: usize, view: &mut View) -> Value {
        let step = &steps[index];
        let (url, status) = (text(step, "url"), step["status"].as_u64().unwrap_or(0));
        let headers = serde_json::to_string_pretty(&step["headers"]).unwrap_or_default();
        let cleaned = clean(url);
        let details = format!("Step {}: {}\nURL: {url}\nClean URL: {cleaned}\nHeaders: {headers}", index + 1, answered(step));
        let actions = vec![
            kit::copy(view, "Copy URL", url, "Copied the URL"),
            view.action("Open URL", "open", url),
            kit::copy(view, "Copy Clean URL (No Tracking)", &cleaned, "Copied the Clean URL"),
            kit::copy(view, "Copy Headers", &headers, "Copied the Headers"),
            kit::copy(view, "Copy All URLs up to This Step", &addresses(&steps[..=index]), "Copied the URLs"),
            kit::copy(view, "Copy Step Details", &details, "Copied the Step"),
            page(view, "Show Full URL", "Full URL", url),
            page(view, "Show Clean URL", "Clean URL", &cleaned),
        ];
        let icon = match status {
            200..=299 => kit::tinted("raycast-checkmark", "green"),
            300..=399 => kit::tinted("raycast-arrowright", "orange"),
            400..=499 => kit::tinted("raycast-exclamationmark", "orange"),
            _ => kit::tinted("raycast-xmark", "red"),
        };
        kit::row(&format!("step-{index}"), &answered(step), &short(url), icon, &[&format!("Step {}", index + 1), &length(url.len())], actions)
    }
}

impl App for Tracer {
    fn home(&self) -> Value {
        json!({"search": kit::REMOTE, "fresh": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["url"].is_string() {
            return Ok(());
        }
        if screen["fresh"] == true {
            kit::set(screen, "fresh", false);
            // Without access to the clipboard the command works all the same.
            let copied = clipboard(ctx).await.unwrap_or_default();
            if is_web(&copied) && copied.len() > LONG {
                kit::set(screen, "clipboard", copied);
            }
        }
        let query = text(screen, "query").to_owned();
        if screen["asked"] != query.as_str() {
            kit::set(screen, "asked", query.as_str());
            kit::set(screen, "source", query);
        }
        kit::set(screen, "trace", Value::Null);
        let source = text(screen, "source").to_owned();
        if source.trim().is_empty() {
            return Ok(());
        }
        let start = wanted(&source).map_err(|error| Fault::titled("Cannot Trace This", error))?;
        let most = usize::try_from(self.setting("maxRedirects", 10).clamp(1, MOST_REDIRECTS)).unwrap_or(10);
        let timeout = Duration::from_millis(u64::try_from(self.setting("timeout", 5000).clamp(100, 60_000)).unwrap_or(5000));
        kit::set(screen, "trace", follow(start, most, timeout).await?);
        Ok(())
    }

    fn frame(&self, screen: &Value, _view: &mut View) -> Value {
        kit::searched(screen, "Enter a web address to trace its redirects")
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if let Some(url) = screen["url"].as_str() {
            let actions = vec![kit::copy(view, "Copy URL", url, "Copied the URL"), view.action("Open URL", "open", url)];
            let title = text(screen, "title");
            return (title.to_owned(), kit::detail(&format!("## {title}\n\n{}", ui::escape_markdown(url)), vec![], actions));
        }
        let trace = &screen["trace"];
        let mut sections = vec![];
        if trace.is_object() {
            let steps = kit::array(&trace["steps"]);
            sections.push(self.summary(trace, view));
            if !steps.is_empty() {
                sections.push(ui::section("Redirect Chain", (0..steps.len()).map(|index| self.step(steps, index, view)).collect()));
            }
            if let Some(error) = trace["error"].as_str() {
                let actions = vec![kit::copy(view, "Copy Error", error, "Copied the Error"), kit::refresh(view)];
                sections.push(ui::section("Error", vec![kit::row("error", "Error", error, kit::tinted("raycast-exclamationmark", "red"), &[], actions)]));
            }
        } else {
            sections.push(self.start_page(screen, view));
        }
        ("Trace URL Redirects".into(), ui::node("List", self.frame(screen, view), sections))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "trace" => {
                let (source, query) = (screen["clipboard"].clone(), text(screen, "query").to_owned());
                kit::set(screen, "source", source);
                kit::set(screen, "asked", query);
                Ok(After::Reload)
            }
            "clear" => {
                kit::set(screen, "clipboard", "");
                Ok(After::Redraw)
            }
            _ => {
                let copied = clipboard(ctx).await.map_err(|_| Fault::titled("No Access to the Clipboard", "The clipboard could not be read."))?;
                if copied.is_empty() {
                    return Err(Fault::titled("The Clipboard Is Empty", "Copy a web address first."));
                }
                if !is_web(&copied) {
                    return Err(Fault::titled("Not a Web Address", "The clipboard holds no address that starts with http:// or https://."));
                }
                if copied.len() > LONG {
                    kit::set(screen, "clipboard", copied);
                    return Ok(After::Redraw);
                }
                kit::set(screen, "query", copied);
                Ok(After::Reload)
            }
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Tracer { payload: payload.clone() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_needs_no_scheme_and_loses_its_password() {
        assert_eq!(wanted(" example.com/a b ").unwrap().as_str(), "https://example.com/a%20b");
        assert_eq!(wanted("HTTP://example.com").unwrap().as_str(), "http://example.com/");
        assert_eq!(wanted("https://me:secret@example.com/x").unwrap().as_str(), "https://example.com/x");
        assert_eq!(wanted("example.com/?to=http://b.example").unwrap().host_str(), Some("example.com"));
        assert_eq!(wanted("пример.example").unwrap().as_str(), "https://xn--e1afmkfd.example/");
        for bad in ["file:///etc/passwd", "ftp://example.com", "javascript:alert(1)", "https://", &"a".repeat(LONGEST + 1)] {
            assert!(wanted(bad).is_err(), "{}", kit::clip(bad, 40));
        }
    }

    #[test]
    fn a_redirect_stays_on_the_web() {
        let base = Url::parse("https://a.example/dir/page?x=1").unwrap();
        assert_eq!(next(&base, "/b").unwrap().as_str(), "https://a.example/b");
        assert_eq!(next(&base, "c?y=2").unwrap().as_str(), "https://a.example/dir/c?y=2");
        assert_eq!(next(&base, "//b.example").unwrap().as_str(), "https://b.example/");
        assert_eq!(next(&base, "http://u:p@b.example/").unwrap().as_str(), "http://b.example/");
        for bad in ["javascript:alert(1)", "myapp://open", "file:///x", "https://[bad"] {
            assert!(next(&base, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_tracking_is_removed() {
        assert_eq!(clean("https://a.b/x?utm_source=n&id=5&fbclid=z&q=a+b%20c#top"), "https://a.b/x?id=5&q=a+b%20c#top");
        assert_eq!(clean("https://a.b/x?gclid=1"), "https://a.b/x");
        assert_eq!(clean("https://a.b/x?q=Привет&page=2"), "https://a.b/x?q=%D0%9F%D1%80%D0%B8%D0%B2%D0%B5%D1%82&page=2");
        assert_eq!(clean("https://a.b/x?q=a%20b&page=2"), "https://a.b/x?q=a%20b&page=2");
        assert_eq!(clean("https://a.b/x&utm=1&y=2"), "https://a.b/x");
        assert_eq!(clean("https://a.b/?Ref_code=1&sidebar=1&k=v"), "https://a.b/?k=v");
        assert_eq!(clean("https://a.b/?identification=abcdefghij0123456789X&short=1"), "https://a.b/?short=1");
        assert_eq!(clean("not an address"), "not an address");
        assert!(mixed("12ABcdE") && !mixed("AbcD") && !mixed("ABcd") && !mixed(""));
    }

    #[test]
    fn long_addresses_are_shortened_for_a_row() {
        assert_eq!(short("https://a.b/c?0123456789012345678901234"), "https://a.b/c?01234567890123456789…");
        assert_eq!((length(99), length(1234)), ("99 chars".into(), "1.2k chars".into()));
    }

    #[test]
    fn the_report_names_every_step() {
        let trace = json!({"original": "https://a.b/", "final": "https://c.d/?gclid=1", "redirects": 1, "error": "No answer",
            "steps": [{"url": "https://a.b/", "status": 301, "words": "Moved Permanently"}, {"url": "https://c.d/?gclid=1", "status": 299, "words": ""}]});
        let report = report(&trace);
        assert!(report.contains("1. 301 Moved Permanently - https://a.b/\n2. 299 - https://c.d/?gclid=1"), "{report}");
        assert!(report.contains("Clean: https://c.d/\n") && report.ends_with("Error: No answer"));
    }
}
