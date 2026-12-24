//! Regular Expressions Search: a list of common JavaScript patterns, and the postal code pattern
//! of each country from the address data that Google publishes for Chrome.
use crate::{kit, regions};
use chrono::Utc;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::{task::JoinSet, time::Instant};

const COUNTRIES: &str = "https://chromium-i18n.appspot.com/ssl-address/data";
const COUNTRY: &str = "https://www.gstatic.com/chrome/autofill/libaddressinput/chromium-i18n/ssl-address/data";
const STORE: &str = "postal-codes";
const KEPT_MS: i64 = 30 * 24 * 3600 * 1000;
const AT_ONCE: usize = 16;
/// Less than the time limit of the command, so that a slow network still shows what arrived.
const LONGEST: Duration = Duration::from_secs(40);

const CATEGORIES: [(&str, &str); 14] = [
    ("all", "All"),
    ("digits", "Numbers"),
    ("characters", "Characters"),
    ("email", "Email"),
    ("password", "Password"),
    ("url", "Web Addresses"),
    ("ip", "Network Addresses"),
    ("dates", "Dates"),
    ("time", "Time"),
    ("html", "HTML and CSS"),
    ("filePath", "Files"),
    ("phone", "Phone Numbers"),
    ("zipcode", "ZIP Codes"),
    ("payments", "Payments"),
];

struct Pattern {
    category: &'static str,
    name: &'static str,
    /// Without the slashes around it. A `/` inside is not escaped.
    source: &'static str,
    flags: &'static str,
    /// A text that matches.
    sample: &'static str,
}

const fn pattern(
    category: &'static str,
    name: &'static str,
    source: &'static str,
    flags: &'static str,
    sample: &'static str,
) -> Pattern {
    Pattern { category, name, source, flags, sample }
}

/// None of these repeats a repetition of the same characters, so long texts stay fast.
#[rustfmt::skip]
const PATTERNS: [Pattern; 49] = [
    pattern("digits", "Whole number", r"^\d+$", "", "2048"),
    pattern("digits", "Whole number with an optional sign", r"^[+-]?\d+$", "", "-17"),
    pattern("digits", "Decimal number", r"^[+-]?\d+(?:\.\d+)?$", "", "3.1415"),
    pattern("digits", "Number with thousands separators", r"^\d{1,3}(?:,\d{3})*(?:\.\d+)?$", "", "1,250,000.50"),
    pattern("digits", "Hexadecimal number", r"^0x[0-9a-f]+$", "i", "0xFF7A"),
    pattern("digits", "Fraction", r"^\d+/[1-9]\d*$", "", "3/4"),
    pattern("characters", "Latin letters only", r"^[A-Za-z]+$", "", "Tezbar"),
    pattern("characters", "Letters of any alphabet", r"^\p{L}+$", "u", "Алматы"),
    pattern("characters", "Letters and digits", r"^[A-Za-z0-9]+$", "", "Room101"),
    pattern("characters", "User name, 3 to 16 characters", r"^[A-Za-z0-9_-]{3,16}$", "", "jane_doe-7"),
    pattern("characters", "Slug", r"^[a-z0-9]+(?:-[a-z0-9]+)*$", "", "my-first-post"),
    pattern("characters", "Several spaces in a row", r"\s{2,}", "g", "too  wide"),
    pattern("characters", "Repeated word", r"\b(\w+)\s+\1\b", "gi", "over the the hill"),
    pattern("email", "Email address, simple check", r"^[^\s@]+@[^\s@]+\.[^\s@]+$", "", "jane@example.com"),
    pattern("email", "Email address, strict check", r"^[A-Z0-9._%+-]+@(?:[A-Z0-9-]+\.)+[A-Z]{2,}$", "i", "jane.doe+news@mail.example.com"),
    pattern("email", "Email addresses in a text", r"[A-Z0-9._%+-]+@(?:[A-Z0-9-]+\.)+[A-Z]{2,}", "gi", "Write to jane@example.com today"),
    pattern("password", "At least 8 characters with a letter and a digit", r"^(?=.*[A-Za-z])(?=.*\d).{8,}$", "", "sunrise42"),
    pattern("password", "At least 8 characters in both cases with a digit", r"^(?=.*[a-z])(?=.*[A-Z])(?=.*\d).{8,}$", "", "Sunrise42"),
    pattern("password", "At least 10 characters in both cases with a digit and a symbol", r"^(?=.*[a-z])(?=.*[A-Z])(?=.*\d)(?=.*[^\w\s]).{10,}$", "", "Sunrise-42!"),
    pattern("url", "Web address", r"^https?://[^\s/?#]+\S*$", "i", "https://example.com/a?b=c"),
    pattern("url", "Web address, https:// optional", r"^(?:https?://)?(?:[a-z0-9-]+\.)+[a-z]{2,}(?::\d{1,5})?(?:[/?#]\S*)?$", "i", "example.com:8080/docs"),
    pattern("url", "Domain name", r"^(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,}$", "i", "docs.example.com"),
    pattern("url", "YouTube video with its id", r"^https?://(?:(?:www|m)\.)?(?:youtube\.com/watch\?(?:\S*&)?v=|youtu\.be/)([\w-]{11})", "", "https://youtu.be/dQw4w9WgXcQ"),
    pattern("ip", "IPv4 address", r"^(?:(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)\.){3}(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)$", "", "192.168.0.1"),
    pattern("ip", "IPv4 network", r"^(?:(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)\.){3}(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)/(?:3[0-2]|[12]?\d)$", "", "10.0.0.0/8"),
    pattern("ip", "IPv6 address, full form", r"^(?:[0-9a-f]{1,4}:){7}[0-9a-f]{1,4}$", "i", "2001:db8:0:0:0:0:0:1"),
    pattern("ip", "MAC address", r"^[0-9a-f]{2}(?:[:-][0-9a-f]{2}){5}$", "i", "00:1A:2B:3C:4D:5E"),
    pattern("dates", "YYYY-MM-DD", r"^\d{4}-(?:0[1-9]|1[0-2])-(?:0[1-9]|[12]\d|3[01])$", "", "2026-12-24"),
    pattern("dates", "DD.MM.YYYY", r"^(?:0[1-9]|[12]\d|3[01])\.(?:0[1-9]|1[0-2])\.\d{4}$", "", "24.12.2026"),
    pattern("dates", "DD/MM/YYYY", r"^(?:0[1-9]|[12]\d|3[01])/(?:0[1-9]|1[0-2])/\d{4}$", "", "24/12/2026"),
    pattern("dates", "MM/DD/YYYY", r"^(?:0[1-9]|1[0-2])/(?:0[1-9]|[12]\d|3[01])/\d{4}$", "", "12/24/2026"),
    pattern("dates", "ISO 8601 date and time", r"^\d{4}-(?:0[1-9]|1[0-2])-(?:0[1-9]|[12]\d|3[01])T(?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d(?:\.\d+)?(?:Z|[+-][01]\d:[0-5]\d)$", "", "2026-12-24T18:30:00+05:00"),
    pattern("time", "HH:MM, 24 hours", r"^(?:[01]\d|2[0-3]):[0-5]\d$", "", "18:30"),
    pattern("time", "HH:MM:SS, 24 hours", r"^(?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d$", "", "18:30:59"),
    pattern("time", "H:MM AM or PM", r"^(?:0?[1-9]|1[0-2]):[0-5]\d\s?[ap]m$", "i", "6:30 PM"),
    pattern("html", "HTML tag", r"</?[a-z][a-z0-9-]*(?:\s[^<>]*)?>", "gi", r#"<a href="/docs">Docs</a>"#),
    pattern("html", "HTML comment", r"<!--[\s\S]*?-->", "g", "<!-- draft -->"),
    pattern("html", "Color as #RGB or #RRGGBB", r"^#(?:[0-9a-f]{3}|[0-9a-f]{6})$", "i", "#1E90FF"),
    pattern("filePath", "Windows path", r#"^[a-z]:\\(?:[^/\\:*?"<>|\r\n]+\\)*[^/\\:*?"<>|\r\n]*$"#, "i", r"C:\Users\Public\notes.txt"),
    pattern("filePath", "macOS or Linux path", r"^(?:/[^/\n]+)+/?$", "", "/usr/local/bin"),
    pattern("filePath", "File extension", r"\.([A-Za-z0-9]+)$", "", "archive.tar.gz"),
    pattern("filePath", "Image file", r"\.(?:png|jpe?g|gif|webp|svg|avif)$", "i", "holiday.JPG"),
    pattern("phone", "International number (E.164)", r"^\+[1-9]\d{6,14}$", "", "+14155550132"),
    pattern("phone", "US and Canada", r"^(?:\+?1[ .-]?)?(?:\(\d{3}\)|\d{3})[ .-]?\d{3}[ .-]?\d{4}$", "", "(415) 555-0132"),
    pattern("payments", "Visa", r"^4\d{12}(?:\d{3}){0,2}$", "", "4111111111111111"),
    pattern("payments", "Mastercard", r"^(?:5[1-5]\d{2}|222[1-9]|22[3-9]\d|2[3-6]\d{2}|27[01]\d|2720)\d{12}$", "", "5555555555554444"),
    pattern("payments", "American Express", r"^3[47]\d{13}$", "", "378282246310005"),
    pattern("payments", "Card expiry date, MM/YY", r"^(?:0[1-9]|1[0-2])/\d{2}$", "", "09/29"),
    pattern("payments", "IBAN", r"^[A-Z]{2}\d{2}[A-Z0-9]{11,30}$", "", "GB82WEST12345698765432"),
];

/// The pattern as it is written in JavaScript.
fn literal(source: &str, flags: &str) -> String {
    format!("/{}/{flags}", source.replace('/', "\\/"))
}

fn playground(source: &str, flags: &str, sample: &str) -> String {
    let fields = [("regex", source.replace('/', "\\/")), ("testString", sample.to_owned())];
    let fields: Vec<_> = fields.iter().map(|(name, value)| (*name, value.as_str())).collect();
    let link = kit::link("https://regex101.com/", &fields);
    let flags = if flags.is_empty() { String::new() } else { format!("&flags={flags}") };
    format!("{link}{flags}&flavor=javascript")
}

// ---------------------------------------------------------------- Postal codes

/// `[code, name, pattern, example]`, or `None` for a country without postal codes.
fn country(code: &str, answer: &Value) -> Option<Value> {
    let zip = ui::text(answer, "zip");
    if zip.is_empty() || zip.len() > 1000 {
        return None;
    }
    let named = ui::clean_line(ui::text(answer, "name"), 100);
    let words = named.split(' ').map(|word| {
        let mut letters = word.chars();
        letters.next().map_or_else(String::new, |first| format!("{first}{}", letters.as_str().to_lowercase()))
    });
    let titled = words.collect::<Vec<_>>().join(" ");
    let name = regions::name(code).unwrap_or(if titled.is_empty() { code } else { &titled });
    let sample = ui::text(answer, "zipex").split(',').next().unwrap_or_default();
    Some(json!([code, name, format!("^(?:{zip})$"), ui::clean_line(sample, 100)]))
}

async fn fetch_country(code: String) -> Result<Option<Value>, String> {
    let reply = web::Request::get(format!("{COUNTRY}/{code}")).timeout(12).send().await?;
    Ok(country(&code, &reply.success()?.json()?))
}

/// Every country that arrived in time, and how many did not.
async fn fetch() -> Result<(Vec<Value>, usize), String> {
    let until = Instant::now() + LONGEST;
    let answer = web::Request::get(COUNTRIES).timeout(15).send().await?.success()?.json()?;
    let codes = ui::text(&answer, "countries").split('~');
    let codes: Vec<_> = codes.filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase())).take(400).collect();
    if codes.is_empty() {
        return Err("The address service answered in an unknown format".into());
    }
    let (mut waiting, mut running) = (codes.iter(), JoinSet::new());
    let (mut rows, mut answered, mut reason) = (vec![], 0, None);
    for code in waiting.by_ref().take(AT_ONCE) {
        running.spawn(fetch_country((*code).to_owned()));
    }
    while let Ok(Some(done)) = tokio::time::timeout_at(until, running.join_next()).await {
        match done.map_err(|_| "A request was interrupted".to_owned()).and_then(|result| result) {
            Ok(row) => {
                answered += 1;
                rows.extend(row);
            }
            Err(error) => reason = Some(error),
        }
        if let Some(code) = waiting.next() {
            running.spawn(fetch_country((*code).to_owned()));
        }
    }
    if rows.is_empty() {
        return Err(reason.unwrap_or_else(|| "The address service did not answer in time".into()));
    }
    rows.sort_by_key(|row| row[1].as_str().unwrap_or_default().to_lowercase());
    Ok((rows, codes.len() - answered))
}

/// Fills `state["countries"]` from the file of the last weeks or from the web.
async fn load(ctx: &ExtensionContext, state: &mut Value, again: bool) {
    let stored = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let age = Utc::now().timestamp_millis().saturating_sub(stored["loaded"].as_i64().unwrap_or_default());
    let has_rows = !kit::list(&stored["countries"]).is_empty();
    if has_rows && !again && (0..KEPT_MS).contains(&age) {
        return kit::keep(state, "countries", Ok(stored["countries"].clone()));
    }
    state["notice"] = Value::Null;
    match fetch().await {
        Ok((rows, missing)) => {
            if missing > 0 {
                state["notice"] = json!(format!("{missing} countries could not be loaded"));
            } else {
                let fresh = json!({"loaded": Utc::now().timestamp_millis(), "countries": rows});
                // Without the file the next start loads the list again.
                let _ = sdk::update_store(ctx, STORE, move |store| {
                    *store = fresh;
                    Ok(())
                })
                .await;
            }
            kit::keep(state, "countries", Ok(json!(rows)));
        }
        Err(error) if has_rows => {
            state["notice"] = json!(format!("Showing the last saved list. {error}"));
            kit::keep(state, "countries", Ok(stored["countries"].clone()));
        }
        Err(error) => kit::keep(state, "countries", Err(error.into())),
    }
}

// ---------------------------------------------------------------- Screens

/// `text` holds every typed word.
fn matches(text: &str, typed: &str) -> bool {
    let text = text.to_lowercase();
    typed.to_lowercase().split_whitespace().all(|word| text.contains(word))
}

fn pattern_row(view: &mut ui::View, id: &str, name: &str, regexp: (&str, &str, &str)) -> Value {
    let (source, flags, sample) = regexp;
    let ids = vec![
        view.action("Copy RegExp", "copy", literal(source, flags)),
        view.action("Copy Pattern Without Slashes", "copy", source),
        view.action("Try on regex101", "open", playground(source, flags, sample)),
    ];
    kit::row(id, "Code", name, &literal(source, flags), ids)
}

fn draw_patterns(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let typed = ui::text(state, "typed").to_owned();
    let chosen = ui::text(state, "category").to_owned();
    let title = |id: &str| CATEGORIES.iter().find(|(known, _)| *known == id).map_or("", |(_, title)| *title);
    let fits = |category: &str| chosen == "all" || chosen == category;
    let mut rows = vec![];
    for (index, p) in PATTERNS.iter().enumerate() {
        if fits(p.category) && matches(&format!("{} {}", p.name, title(p.category)), &typed) {
            let mut row = pattern_row(&mut view, &format!("pattern:{index}"), p.name, (p.source, p.flags, p.sample));
            kit::note(&mut row, title(p.category));
            rows.push(row);
        }
    }
    if fits("zipcode") && matches("ZIP codes, postal codes, postcodes by country", &typed) {
        let ids = vec![view.action("Show Countries", "countries", Value::Null)];
        let mut row = kit::row("countries", "Globe", "ZIP codes by country", "Postal codes of about 180 countries", ids);
        kit::note(&mut row, title("zipcode"));
        rows.push(row);
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No pattern found", "Try another word or category", &[]));
    }
    let mut props = kit::own_search("Search regular expressions", &typed);
    props["searchBarAccessory"] = view.dropdown("Category", &chosen, "category", CATEGORIES.into_iter());
    kit::finish(view, state, "Regular Expressions", ui::node("List", props, rows))
}

fn draw_countries(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    // The text that led here is about the list before.
    let typed = if state["untouched"] == true { "" } else { ui::text(state, "typed") }.to_owned();
    let refresh = kit::refresh(&mut view);
    let mut children = vec![];
    if state["fault"].is_object() {
        children.push(kit::fault_list(&mut view, "Could not load the ZIP codes", &state["fault"]));
    } else {
        let mut rows = vec![];
        for item in kit::list(&state["countries"]) {
            let part = |index: usize| item[index].as_str().unwrap_or_default();
            if matches(&format!("{} {}", part(0), part(1)), &typed) {
                let mut row = pattern_row(&mut view, part(0), part(1), (part(2), "", part(3)));
                kit::note(&mut row, part(3));
                rows.push(row);
            }
        }
        if rows.is_empty() {
            children.push(ui::empty("List.EmptyView", "No country found", "This country may have no postal codes", &[]));
        } else {
            children.push(ui::section(state["notice"].as_str().unwrap_or("Countries"), rows));
        }
    }
    let mut props = kit::own_search("Search countries", &typed);
    props["actionIds"] = json!([refresh]);
    props["backActionId"] = json!(view.callback("back", Value::Null));
    kit::finish(view, state, "ZIP Codes", ui::node("List", props, children))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        kit::RUN => *state = json!({"typed": kit::searched_text(payload), "category": "all"}),
        kit::SEARCH => {
            state["typed"] = json!(kit::searched_text(payload));
            state["untouched"] = json!(false);
        }
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "category" => {
                    let chosen = kit::chosen(payload, "value", CATEGORIES.iter().map(|(id, _)| *id));
                    state["category"] = json!(if chosen.is_empty() { "all" } else { chosen });
                }
                "countries" => {
                    state["screen"] = json!("countries");
                    state["untouched"] = json!(true);
                    load(ctx, state, false).await;
                }
                "refresh" => load(ctx, state, true).await,
                "back" => state["screen"] = Value::Null,
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(if state["screen"] == "countries" { draw_countries(state) } else { draw_patterns(state) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_has_a_category_and_opens() {
        for p in &PATTERNS {
            assert!(CATEGORIES.iter().any(|(id, _)| *id == p.category), "{}", p.name);
            assert!(web::safe_link(&playground(p.source, p.flags, p.sample)).is_some(), "{}", p.name);
            assert!(!p.source.contains("\\/"), "{}", p.name);
        }
        for (id, _) in CATEGORIES.iter().filter(|(id, _)| !matches!(*id, "all" | "zipcode")) {
            assert!(PATTERNS.iter().any(|p| p.category == *id), "{id}");
        }
    }

    #[test]
    fn literals_escape_slashes() {
        assert_eq!(literal("^a/b$", "gi"), "/^a\\/b$/gi");
        assert_eq!(
            playground(r"^\d+$", "", "1 2"),
            "https://regex101.com/?regex=%5E%5Cd%2B%24&testString=1+2&flavor=javascript"
        );
    }

    #[test]
    fn countries_are_read() {
        let row = country("DE", &json!({"name": "GERMANY", "zip": "\\d{5}", "zipex": "26133,53225"}));
        assert_eq!(row, Some(json!(["DE", "Germany", "^(?:\\d{5})$", "26133"])));
        let other = country("QQ", &json!({"name": "ÅLAND OF  THE NORTH", "zip": "1"}));
        assert_eq!(other, Some(json!(["QQ", "Åland Of The North", "^(?:1)$", ""])));
        assert_eq!(country("AQ", &json!({"name": "ANTARCTICA"})), None);
        assert_eq!(country("QQ", &json!({"zip": "1"})).map(|row| row[1].clone()), Some(json!("QQ")));
    }

    #[test]
    fn every_typed_word_counts() {
        assert!(matches("IPv4 address Network", "ADDRESS ip") && matches("x", " "));
        assert!(!matches("IPv4 address", "ipv6 address"));
    }
}
