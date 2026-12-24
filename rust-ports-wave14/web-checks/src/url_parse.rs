//! URL Parse: the parts of a URL as JSON, with a private list of the URLs parsed before.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::Url;

use crate::shared::{self, Step};

const STORE: &str = "urls";
const KEPT: usize = 200;
const TITLE: &str = "URL Parse";
/// Parts in the order they are shown, with the name of their copy and paste actions.
const PARTS: [(&str, &str); 8] = [
    ("href", "Href"),
    ("protocol", "Protocol"),
    ("hostname", "Hostname"),
    ("port", "Port"),
    ("origin", "Origin"),
    ("hash", "Hash"),
    ("path", "Path"),
    ("queries", "Queries"),
];

/// Percent-decoding that refuses broken sequences, like a browser does.
fn decoded(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(byte) = bytes.get(at) {
        if *byte == b'%' {
            let digits = std::str::from_utf8(bytes.get(at + 1..at + 3)?).ok()?;
            out.push(u8::from_str_radix(digits, 16).ok()?);
            at += 3;
        } else {
            out.push(*byte);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The parts of a URL. A password is replaced by asterisks: the list is kept on disk.
fn parse(raw: &str) -> Option<Value> {
    let mut url = Url::parse(raw.trim()).ok()?;
    if url.password().is_some() {
        url.set_password(Some("***")).ok()?;
    }
    let queries: Vec<Value> = url.query_pairs().map(|(key, value)| json!([key, value])).collect();
    Some(json!({
        "href": url.as_str(),
        "protocol": format!("{}:", url.scheme()),
        "hostname": url.host_str().unwrap_or_default(),
        "port": url.port().map(|port| port.to_string()).unwrap_or_default(),
        "origin": url.origin().ascii_serialization(),
        "hash": url.fragment().map(|hash| format!("#{hash}")).unwrap_or_default(),
        "path": decoded(url.path()).unwrap_or_else(|| url.path().to_owned()),
        "queries": queries,
    }))
}

/// Query parameters as a JSON object in their own order. A repeated one becomes an array.
fn queries(parsed: &Value, indent: &str) -> String {
    let mut merged: Vec<(&str, Vec<&Value>)> = vec![];
    for pair in shared::list(&parsed["queries"]) {
        let key = pair[0].as_str().unwrap_or_default();
        match merged.iter_mut().find(|(known, _)| *known == key) {
            Some((_, values)) => values.push(&pair[1]),
            None => merged.push((key, vec![&pair[1]])),
        }
    }
    if merged.is_empty() {
        return "{}".into();
    }
    let (open, close) = if indent.is_empty() { (String::new(), String::new()) } else { (format!("\n{indent}  "), format!("\n{indent}")) };
    let space = if indent.is_empty() { "" } else { " " };
    let rows: Vec<String> = merged
        .iter()
        .map(|(key, values)| {
            let value = match values.as_slice() {
                [one] => one.to_string(),
                many => json!(many).to_string(),
            };
            format!("{open}{}:{space}{value}", json!(key))
        })
        .collect();
    format!("{{{}{close}}}", rows.join(","))
}

fn part(parsed: &Value, key: &str) -> String {
    if key == "queries" { queries(parsed, "") } else { ui::text(parsed, key).to_owned() }
}

fn report(parsed: &Value) -> String {
    let rows: Vec<String> = PARTS
        .iter()
        .map(|(key, _)| {
            let value = if *key == "queries" { queries(parsed, "  ") } else { parsed[*key].to_string() };
            format!("  {}: {value}", json!(key))
        })
        .collect();
    let body = format!("{{\n{}\n}}", rows.join(",\n"));
    // The fence has to be longer than any run of backticks inside.
    let fence = "`".repeat(3.max(longest_run(&body) + 1));
    let length = ui::text(parsed, "href").chars().count();
    format!("## URL Details\n\n{length} characters\n\n{fence}json\n{body}\n{fence}")
}

fn longest_run(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or_default()
}

fn looks_like_url(text: &str) -> bool {
    text.trim().split_once("://").is_some_and(|(scheme, rest)| {
        !rest.is_empty() && !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    })
}

async fn saved(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    let store = sdk::read_store(ctx, STORE).await.map_err(|_| "The saved URLs could not be read")?;
    // Parsed again on every read, so a changed file cannot put other values on screen.
    Ok(shared::list(&store["urls"]).iter().filter_map(|href| parse(href.as_str()?)).collect())
}

async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), String> {
    let done = sdk::update_store(ctx, STORE, move |store| {
        let mut urls = shared::list(&store["urls"]).to_vec();
        edit(&mut urls);
        urls.truncate(KEPT);
        store["urls"] = json!(urls);
        Ok(())
    });
    done.await.map(|_| ()).map_err(|_| "The list of URLs could not be saved".into())
}

async fn add(ctx: &ExtensionContext, state: &mut Value, text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("Type a URL first".into());
    }
    if text.len() > 16 * 1024 {
        return Err("That text is too long for a URL".into());
    }
    let parsed = parse(text).ok_or("That is not a complete URL. It needs a scheme, such as https://")?;
    let href = parsed["href"].clone();
    change(ctx, move |urls| {
        urls.retain(|known| *known != href);
        urls.insert(0, href);
    })
    .await?;
    // The new URL is on top, and the text that was typed no longer filters the list.
    shared::change_top(state, &json!({"q": "", "pages": 1}));
    Ok(())
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let screen = shared::top(state);
    let query = shared::query(&screen).to_owned();
    let urls = match saved(ctx).await {
        Ok(urls) => urls,
        Err(reason) => return Ok(shared::failed(state, TITLE, "Could not open the list", &reason, None)),
    };
    let mut view = ui::View::default();
    let new = parse(&query).filter(|_| looks_like_url(&query) || !query.contains(' '));
    let limit = shared::pages(&screen) * 40;
    let found: Vec<&Value> =
        urls.iter().filter(|url| shared::matches(&query, [ui::text(url, "href"), ui::text(url, "path")])).collect();
    let add = (!query.is_empty()).then(|| view.action("Parse URL", "parse", query.clone()));
    let paste = view.action("Parse URL from Clipboard", "clipboard", Value::Null);
    let clear = (!urls.is_empty()).then(|| view.action("Clear History", "clear", Value::Null));
    let general: Vec<String> = add.clone().into_iter().chain([paste]).chain(clear).collect();
    if found.is_empty() && new.is_none() {
        let text = if query.is_empty() {
            "Type a URL, or take one from the clipboard."
        } else {
            "No saved URL matches. A new one needs a scheme, such as https://"
        };
        let heading = if query.is_empty() { "Parse a URL" } else { "Not a complete URL" };
        return Ok(shared::notice(state, view, TITLE, shared::Message { heading, text }, &general));
    }
    let mut rows = vec![];
    // What is typed is shown at once; parsing it also saves it.
    if let (Some(new), Some(add)) = (&new, add) {
        if !found.iter().any(|url| url["href"] == new["href"]) {
            let row = shared::row("new", ui::text(new, "href"), "Enter saves it", "➕", &[], &[add]);
            rows.push(shared::with_detail(row, Some(report(new)), vec![]));
        }
    }
    for parsed in found.iter().take(limit) {
        let href = ui::text(parsed, "href");
        let mut actions = vec![];
        for (verb, label) in [("copy-part", "Copy"), ("paste-part", "Paste")] {
            for (key, name) in PARTS {
                actions.push(view.action(&format!("{label} {name}"), verb, json!([href, key])));
            }
        }
        actions.push(view.action("Copy as JSON", "copy-part", json!([href, "json"])));
        actions.push(view.action("Delete", "delete", href));
        rows.push(shared::with_detail(shared::row(href, href, "", "🔗", &[], &actions), Some(report(parsed)), vec![]));
    }
    let root = ui::node(
        "List",
        json!({
            "isShowingDetail": true,
            "searchBarPlaceholder": "Type a URL to parse, or search the list",
            "actionIds": general,
            "pagination": {"hasMore": found.len() > limit},
        }),
        rows,
    );
    Ok(shared::finish(state, view, TITLE, root))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Show { .. } => return show(ctx, state).await,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(verb, data) => (verb, data),
    };
    match verb.as_str() {
        "parse" => {
            add(ctx, state, data.as_str().unwrap_or_default()).await?;
            shared::with_notice(show(ctx, state).await?, "URL parsed", true)
        }
        "clipboard" => {
            let text = shared::clipboard(ctx).await?;
            if text.trim().is_empty() {
                return Err("The clipboard has no text".into());
            }
            add(ctx, state, &text).await?;
            shared::with_notice(show(ctx, state).await?, "URL parsed", true)
        }
        "copy-part" | "paste-part" => {
            let parsed = parse(data[0].as_str().unwrap_or_default()).ok_or("That URL is no longer in the list")?;
            let key = data[1].as_str().unwrap_or_default();
            let text = if key == "json" {
                let report = report(&parsed);
                report.split_once("json\n").map(|(_, body)| body.trim_end_matches('`').trim_end().to_owned()).unwrap_or_default()
            } else {
                part(&parsed, key)
            };
            if text.is_empty() {
                return Err("This URL has no such part".into());
            }
            if verb == "copy-part" {
                return ui::copy_text(ctx, &text, "Copied").await;
            }
            let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
            ui::checked(reply, "Tezbar could not paste into the app")?;
            Ok(sdk::no_view("Pasted"))
        }
        "delete" => {
            if !shared::confirm(ctx, "Delete this URL?", "It is removed from the list of parsed URLs.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, move |urls| urls.retain(|known| *known != data)).await?;
            show(ctx, state).await
        }
        "clear" => {
            if !shared::confirm(ctx, "Clear the history?", "All parsed URLs are removed. This cannot be undone.", "Clear").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, Vec::clear).await?;
            show(ctx, state).await
        }
        _ => show(ctx, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_follow_the_browser_rules() {
        let url = parse(" https://example.com:8443/a%20b/%D0%B6?x=1&y=2&x=3#top ").unwrap();
        assert_eq!(url["protocol"], "https:");
        assert_eq!(url["hostname"], "example.com");
        assert_eq!(url["port"], "8443");
        assert_eq!(url["origin"], "https://example.com:8443");
        assert_eq!(url["hash"], "#top");
        assert_eq!(url["path"], "/a b/ж");
        assert_eq!(part(&url, "queries"), r#"{"x":["1","3"],"y":"2"}"#);
        assert_eq!(parse("https://example.com:443").unwrap()["port"], "");
        assert_eq!(parse("mailto:a@b.c").unwrap()["origin"], "null");
        assert_eq!(part(&parse("https://a.b").unwrap(), "queries"), "{}");
    }

    #[test]
    fn a_broken_escape_keeps_the_path_as_written() {
        assert_eq!(parse("https://a.b/100%").unwrap()["path"], "/100%");
        assert_eq!(decoded("%zz"), None);
        assert_eq!(decoded("%ff"), None);
    }

    #[test]
    fn passwords_are_hidden() {
        let shown = parse("https://me:hunter2@a.b/").unwrap().to_string();
        assert!(!shown.contains("hunter2") && shown.contains("me:***@"), "{shown}");
    }

    #[test]
    fn the_report_is_valid_json_in_reading_order() {
        let url = parse("https://a.b/```?z=1&a=\"q\"").unwrap();
        let text = report(&url);
        let body = text.split_once("json\n").unwrap().1.trim_end_matches('`');
        let value: Value = serde_json::from_str(body).unwrap();
        assert_eq!(value["queries"], json!({"z": "1", "a": "\"q\""}));
        assert!(body.find("\"href\"") < body.find("\"protocol\"") && body.find("\"z\"") < body.find("\"a\""), "{body}");
    }

    #[test]
    fn unfinished_text_is_no_url() {
        for text in ["", "example.com", "http://", "ж", "😀 https"] {
            assert!(parse(text).is_none(), "{text}");
        }
        assert!(looks_like_url("https://x") && !looks_like_url("https://") && !looks_like_url("a b://x"));
    }
}
