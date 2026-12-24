//! An MLA citation for a web page. formatically.com reads the page, the citation is put together here.
use crate::{
    kit,
    task::{self, Fault, Page, Run},
};
use chrono::{Datelike, NaiveDate};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui,
    web::{self, Request},
};

const SERVICE: &str = "https://formatically.com/api/website";
const WEBSITE: &str = "https://formatically.com";
const MONTHS: [&str; 12] = ["Jan.", "Feb.", "Mar.", "Apr.", "May", "June", "July", "Aug.", "Sept.", "Oct.", "Nov.", "Dec."];

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, _)) = task::step(op, payload, state) else { return Ok(sdk::unchanged()) };
    if let Some(reply) = task::common(ctx, payload, &verb).await? {
        return Ok(reply);
    }
    match verb.as_str() {
        "edit" => task::forget(payload),
        "website" => return ui::open_url(ctx, WEBSITE).await,
        "submit" => {
            let typed = task::typed(payload, "url", "Paste the address of a web page first")?;
            state["text"] = json!(address(&typed)?);
            send(ctx, payload, state)?;
        }
        "again" => send(ctx, payload, state)?,
        _ => {}
    }
    let Some(run) = task::run(payload) else {
        let field = json!({"id": "url", "title": "URL", "placeholder": "https://example.com/article", "line": true, "noSettings": true});
        return task::ask_form(state, "Generate Citation", "Generate Citation", field, vec![]);
    };
    let shape = Page {
        title: "MLA Citation",
        waiting: "Reading the page…",
        failed: "The citation could not be made",
        copy: "Copy Citation",
        paste: "Paste Citation",
        edit: "Cite Another Page",
        plain: true,
        no_settings: true,
        rows: vec![kit::label("Detail", "Page", ui::text(state, "text"))],
        // The same service also has a page of its own.
        other: Some(("Open formatically.com", "website")),
        ..Page::default()
    };
    Ok(task::page(state, &run, shape))
}

/// The address of a page, also when it was typed without "https://".
fn address(typed: &str) -> Result<String, String> {
    const HELP: &str = "This is not the address of a web page. It looks like https://example.com/article";
    let typed = typed.trim();
    let whole = if typed.contains("://") { typed.to_owned() } else { format!("https://{typed}") };
    let safe = web::safe_link(&whole).ok_or(HELP)?;
    let host = url::Url::parse(&safe).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
    if host.contains('.') && !typed.contains(char::is_whitespace) { Ok(safe) } else { Err(HELP.into()) }
}

fn send(ctx: &ExtensionContext, payload: &Value, state: &Value) -> Result<(), String> {
    let page = ui::text(state, "text").to_owned();
    task::start(ctx, payload, move |ctx, run| cite(ctx, run, page)).map(|_| ())
}

async fn cite(ctx: ExtensionContext, run: Arc<Run>, page: String) -> Result<(), Fault> {
    let reply = Request::post(SERVICE, json!({"url": page})).timeout(30).send().await?;
    let found = kit::read(reply, "")?;
    let citation = citation(&found, &page, chrono::Local::now().date_naive()).ok_or("formatically.com found neither a title nor a name for this page.")?;
    run.append(&citation)?;
    let copied = ui::copy_text(&ctx, &citation, "").await.is_ok();
    let first = if copied { "Copied to the clipboard." } else { "Tezbar could not copy it. Use Copy Citation." };
    run.add("note", format!("{first} Names and dates are read from the page by a program, so compare them with the page before you use the citation."));
    Ok(())
}

/// `Last, First. "Title." Website, 5 Mar. 2024, address.`
fn citation(found: &Value, page: &str, today: NaiveDate) -> Option<String> {
    let title = line(&found["title"]).replace('"', "'");
    let website = line(&found["websiteTitle"]);
    if title.is_empty() && website.is_empty() {
        return None;
    }
    let mut parts = vec![];
    let people = authors(kit::list(&found["creators"]));
    if !people.is_empty() {
        parts.push(ended(people));
    }
    if !title.is_empty() {
        parts.push(format!("\"{}\"", ended(title)));
    }
    if !website.is_empty() {
        parts.push(format!("{website},"));
    }
    let date = NaiveDate::parse_from_str(line(&found["date"]).get(..10).unwrap_or_default(), "%Y-%m-%d").ok();
    // A date in the future is a mistake of the service, so there is none.
    let date = date.filter(|date| *date <= today);
    if let Some(date) = date {
        parts.push(format!("{},", day(date)));
    }
    let url = web::safe_link(ui::text(found, "url")).unwrap_or_else(|| page.to_owned());
    parts.push(format!("{url}."));
    if date.is_none() {
        parts.push(format!("Accessed {}.", day(today)));
    }
    Some(parts.join(" "))
}

fn line(value: &Value) -> String {
    ui::clean_line(value.as_str().unwrap_or_default(), 1000)
}

fn ended(text: String) -> String {
    if text.ends_with(['.', '?', '!', '…']) { text } else { text + "." }
}

fn day(date: NaiveDate) -> String {
    let month = MONTHS.get(date.month0() as usize).copied().unwrap_or_default();
    format!("{} {month} {}", date.day(), date.year())
}

/// One author in full, two joined by "and", more as "et al.".
fn authors(creators: &[Value]) -> String {
    let names: Vec<(String, String)> = creators
        .iter()
        .filter(|c| c["creatorType"].is_null() || c["creatorType"] == "author")
        .map(|c| (line(&c["firstName"]), line(&c["lastName"])))
        .filter(|(first, last)| !first.is_empty() || !last.is_empty())
        .collect();
    let turned = |(first, last): &(String, String)| match (first.is_empty(), last.is_empty()) {
        (false, false) => format!("{last}, {first}"),
        _ => format!("{last}{first}"),
    };
    match names.as_slice() {
        [] => String::new(),
        [one] => turned(one),
        [one, (first, last)] => format!("{}, and {}", turned(one), format!("{first} {last}").trim()),
        [one, ..] => format!("{}, et al.", turned(one)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cite(found: Value) -> Option<String> {
        citation(&found, "https://a.example/page", NaiveDate::from_ymd_opt(2026, 12, 24)?)
    }

    fn author(first: &str, last: &str) -> Value {
        json!({"creatorType": "author", "firstName": first, "lastName": last})
    }

    #[test]
    fn a_full_citation() {
        let found = json!({"title": "Кто \"там\"?", "websiteTitle": "News", "date": "2024-03-05", "url": "https://n.example/1",
            "creators": [author("Ada", "Lovelace"), {"creatorType": "editor", "firstName": "E", "lastName": "D"}]});
        assert_eq!(cite(found).as_deref(), Some("Lovelace, Ada. \"Кто 'там'?\" News, 5 Mar. 2024, https://n.example/1."));
    }

    #[test]
    fn what_is_missing_is_left_out() {
        let found = json!({"title": "A", "creators": [author("", "")], "date": "2027-11-01", "url": "javascript:x"});
        assert_eq!(cite(found).as_deref(), Some("\"A.\" https://a.example/page. Accessed 24 Dec. 2026."));
        assert_eq!(cite(json!({"date": "2024-01-01"})), None);
        assert_eq!(cite(json!(null)), None);
        assert!(cite(json!({"title": "A", "date": "Приве́т"})).is_some());
    }

    #[test]
    fn several_authors() {
        let [a, b, c] = [author("Ada", "Lovelace"), author("Alan", "Turing"), author("", "NASA")];
        assert_eq!(authors(std::slice::from_ref(&c)), "NASA");
        assert_eq!(authors(&[a.clone(), b.clone()]), "Lovelace, Ada, and Alan Turing");
        assert_eq!(authors(&[a, b, c]), "Lovelace, Ada, et al.");
    }

    #[test]
    fn addresses_are_completed_and_checked() {
        assert_eq!(address(" example.com/a ").as_deref(), Ok("https://example.com/a"));
        assert_eq!(address("http://example.com/a").as_deref(), Ok("http://example.com/a"));
        for bad in ["hello", "two words.com", "file:///etc/passwd", "https://u:p@example.com", "javascript:alert(1)"] {
            assert!(address(bad).is_err(), "{bad}");
        }
    }
}