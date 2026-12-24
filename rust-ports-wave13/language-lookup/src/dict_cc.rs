//! dict.cc: translations of one term, read from the page the site shows for it.
use crate::shared::{self, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use std::io::Write;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const LANGUAGES: [(&str, &str); 27] = [
    ("sq", "Albanian"), ("bs", "Bosnian"), ("bg", "Bulgarian"), ("hr", "Croatian"), ("cs", "Czech"),
    ("da", "Danish"), ("nl", "Dutch"), ("en", "English"), ("eo", "Esperanto"), ("fi", "Finnish"),
    ("fr", "French"), ("de", "German"), ("el", "Greek"), ("hu", "Hungarian"), ("is", "Icelandic"),
    ("it", "Italian"), ("la", "Latin"), ("no", "Norwegian"), ("pl", "Polish"), ("pt", "Portuguese"),
    ("ro", "Romanian"), ("ru", "Russian"), ("sr", "Serbian"), ("sk", "Slovakian"), ("es", "Spanish"),
    ("sv", "Swedish"), ("tr", "Turkish"),
];

fn language(code: &str) -> Option<&'static str> {
    LANGUAGES.iter().find(|(c, _)| *c == code).map(|(_, name)| *name)
}

#[derive(Debug, PartialEq)]
struct Query {
    source: String,
    target: String,
    term: String,
}

/// "en de Home" overrides the languages from the settings; anything else is the term itself.
fn query(text: &str, preferences: &Value) -> Query {
    let mut parts = text.splitn(3, ' ');
    if let (Some(a), Some(b), Some(term)) = (parts.next(), parts.next(), parts.next()) {
        if language(a).is_some() && language(b).is_some() {
            return Query { source: a.into(), target: b.into(), term: term.into() };
        }
    }
    let chosen = |key: &str, default: &str| match ui::text(preferences, key) {
        "" => default.to_owned(),
        code => code.to_owned(),
    };
    Query { source: chosen("sourceLanguage", "de"), target: chosen("targetLanguage", "en"), term: text.into() }
}

fn page_url(q: &Query) -> String {
    format!("https://{}{}.dict.cc/?s={}", q.source, q.target, sdk::encode_form_query(&q.term))
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let from = text.find(start)? + start.len();
    let length = text[from..].find(end)?;
    Some(&text[from..from + length])
}

/// Drops every `<name ...>...</name>`: subject labels and vote counts sit inside the cell text.
fn without(html: &str, name: &str) -> String {
    let (open, close) = (format!("<{name}"), format!("</{name}>"));
    let mut out = String::new();
    let mut rest = html;
    while let Some(at) = rest.find(&open) {
        out.push_str(&rest[..at]);
        match rest[at..].find(&close) {
            Some(end) => rest = &rest[at + end + close.len()..],
            None => return out,
        }
    }
    out + rest
}

#[derive(Debug, PartialEq)]
struct Side {
    text: String,
    /// `<abbreviations>`, `[comments]` and `{word classes}`, each joined.
    notes: [String; 3],
}

fn side(cell: &str) -> Side {
    let mut text = ui::clean_line(&shared::html_text(&without(&without(cell, "dfn"), "div")), 2000);
    let notes = [('<', '>'), ('[', ']'), ('{', '}')].map(|(open, close)| {
        let mut found = vec![];
        while let Some(start) = text.find(open) {
            let Some(length) = text[start..].find(close) else { break };
            found.push(text[start + 1..start + length].trim().to_owned());
            text.replace_range(start..=start + length, " ");
        }
        found.join(", ")
    });
    Side { text: ui::clean_line(&text, 2000), notes }
}

#[derive(Debug)]
struct Page {
    /// Codes of the left and the right column.
    columns: [String; 2],
    rows: Vec<([Side; 2], u64)>,
}

fn parse(html: &str) -> Result<Page, String> {
    let changed = "dict.cc answered with a page this extension cannot read";
    let code = |name: &str| between(html, &format!("var {name}=\""), "\"").map(str::to_lowercase);
    // The site names its dictionary "right column, left column".
    let (Some(right), Some(left)) = (code("lpp1"), code("lpp2")) else {
        return Err(changed.into());
    };
    let ids: Vec<u64> = between(html, "var idArr = new Array(", ")")
        .map(|list| list.split(',').map(|id| id.trim().trim_matches(['"', '\'']).parse().unwrap_or(0)).collect())
        .unwrap_or_default();
    let mut rows = vec![];
    for block in html.split("<tr id=").skip(1) {
        let Some(number) = block.get(1..).and_then(|b| b.strip_prefix("tr")) else { continue };
        let number: usize = number.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0);
        let block = block.split("</tr>").next().unwrap_or_default();
        let mut cells = block.split("<td").filter_map(|cell| {
            let (attributes, inner) = cell.split_once('>')?;
            attributes.contains("td7nl").then(|| side(inner.split("</td>").next().unwrap_or_default()))
        });
        if let (Some(a), Some(b)) = (cells.next(), cells.next()) {
            if !a.text.is_empty() && !b.text.is_empty() {
                rows.push(([a, b], ids.get(number).copied().unwrap_or(0)));
            }
        }
    }
    if rows.is_empty() && ids.len() > 1 {
        return Err(changed.into());
    }
    rows.truncate(100);
    Ok(Page { columns: [left, right], rows })
}

/// Which column holds the searched word: 0 left, 1 right. dict.cc searches both languages, so a
/// word of the target language is translated back.
fn source_column(page: &Page, q: &Query) -> usize {
    let term = q.term.to_lowercase();
    let hits = |column: usize| page.rows.iter().filter(|(sides, _)| sides[column].text.to_lowercase().contains(&term)).count();
    match hits(0).cmp(&hits(1)) {
        std::cmp::Ordering::Greater => 0,
        std::cmp::Ordering::Less => 1,
        std::cmp::Ordering::Equal => usize::from(page.columns[0] != q.source),
    }
}

async fn load(q: &Query) -> Result<Page, String> {
    if language(&q.source).is_none() || language(&q.target).is_none() || q.source == q.target {
        return Err("Choose two different languages in the extension settings".into());
    }
    let reply = web::Request::get(page_url(q)).send().await?;
    if reply.status == 404 || (300..400).contains(&reply.status) {
        return Err("dict.cc has no dictionary for these two languages. One of them must usually be German or English.".into());
    }
    if matches!(reply.status, 401 | 403) {
        return Err("dict.cc refused the request. Open the page in your browser instead.".into());
    }
    parse(&reply.success()?.text())
}

async fn show(state: &mut Value, preferences: &Value) -> Value {
    let text = ui::text(state, "query").to_owned();
    let q = query(&text, preferences);
    let mut view = ui::View::default();
    let mut rows = vec![];
    if q.term.is_empty() {
        let hint = match ui::text(state, "hint") {
            "" => "For example \"Home\", or \"en de Home\" to choose the languages.",
            hint => hint,
        };
        rows.push(ui::empty("List.EmptyView", "Type a word to translate", hint, &[]));
    } else {
        let url = page_url(&q);
        match load(&q).await {
            Err(error) => {
                let actions = [
                    view.action("Refresh", "refresh", Value::Null),
                    view.action("Open in Browser", "open", url),
                    view.action("Open Settings", "settings", Value::Null),
                ];
                rows.push(ui::empty("List.EmptyView", "Could not load translations", &error, &actions));
            }
            Ok(page) if page.rows.is_empty() => {
                let actions = [view.action("Open in Browser", "open", url)];
                rows.push(ui::empty("List.EmptyView", "No translations found", &format!("dict.cc does not know \"{}\".", q.term), &actions));
            }
            Ok(page) => {
                let from = source_column(&page, &q);
                let to = 1 - from;
                let pair = format!("{}{}", page.columns[1], page.columns[0]).to_uppercase();
                let mut found = vec![];
                for (index, (sides, id)) in page.rows.iter().enumerate() {
                    let mut actions = vec![view.action("Copy Text", "copy", sides[to].text.as_str())];
                    if *id != 0 {
                        let audio = format!(
                            "https://audio.dict.cc/speak.audio.v2.php?type=mp3&id={id}&lang={}_rec_ip&lp={pair}",
                            page.columns[to]
                        );
                        actions.push(view.action("Play Audio", "play", audio));
                    }
                    actions.push(view.action("Open in Browser", "open", url.as_str()));
                    let mut row = ui::list_item(&index.to_string(), &sides[to].text, &sides[from].text, None, actions);
                    let notes = sides[to].notes.iter().filter(|n| !n.is_empty());
                    row["props"]["accessories"] = notes.map(|n| json!({"text": n})).collect();
                    found.push(row);
                }
                let name = |column: usize| language(&page.columns[column]).unwrap_or("Unknown");
                rows.push(ui::section(&format!("{} to {}: {} results", name(from), name(to), found.len()), found));
            }
        }
    }
    let root = shared::search_list(&text, "Search a term, for example \"Home\" or \"en de Home\"", rows);
    shared::finish(view, state, "dict.cc", root)
}

/// The app plays MP3 files from the extension's own temporary folder and keeps its own copy.
async fn play(ctx: &ExtensionContext, url: &str) -> CoreResult {
    if !ctx.supports("audio.local.v1") {
        return Err("This version of Tezbar cannot play audio for extensions".into());
    }
    let reply = web::Request::get(url).send().await?.success()?;
    let is_mp3 = reply.body.starts_with(b"ID3") || matches!(reply.body[..], [0xFF, second, ..] if second & 0xE0 == 0xE0);
    if !is_mp3 {
        return Err("dict.cc has no recording for this translation".into());
    }
    let folder = ctx.paths.temp_dir.clone();
    let file = tokio::task::spawn_blocking(move || {
        let mut file = tempfile::Builder::new().prefix("dict-cc-").suffix(".mp3").tempfile_in(folder)?;
        file.write_all(&reply.body)?;
        Ok::<_, std::io::Error>(file.into_temp_path())
    })
    .await
    .map_err(|_| "Could not prepare the recording")?
    .map_err(|_| "Could not save the recording")?;
    ctx.play_audio(&file.to_string_lossy()).await.map_err(|_| "Tezbar could not play the recording")?;
    Ok(sdk::unchanged())
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let preferences = &payload["preferences"];
    match op {
        RUN => {
            let (text, hint) = match command {
                "translate-from-clipboard" => (shared::clipboard(ctx).await, "The clipboard holds no text. Type a word instead."),
                "translate-from-selection" => (shared::selection(ctx).await, "No text is selected. Type a word instead."),
                _ => (String::new(), ""),
            };
            state["query"] = json!(shared::term(&text));
            state["hint"] = json!(hint);
            Ok(show(state, preferences).await)
        }
        SEARCH => {
            state["query"] = json!(shared::term(ui::text(payload, "searchText")));
            state["hint"] = json!("");
            if state["query"] != "" {
                tokio::time::sleep(shared::TYPING_PAUSE).await;
            }
            Ok(show(state, preferences).await)
        }
        ACT => match ui::route(state, payload) {
            Some((verb, data)) => {
                let value = data.as_str().unwrap_or_default();
                match verb.as_str() {
                    "open" => ui::open_url(ctx, value).await,
                    "copy" => ui::copy_text(ctx, value, "Translation copied").await,
                    "play" => play(ctx, value).await,
                    "settings" => shared::open_settings(ctx).await,
                    _ => Ok(show(state, preferences).await),
                }
            }
            None => Ok(show(state, preferences).await),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(rows: &str, ids: &str) -> String {
        format!("<script>var lpp1=\"DE\";var lpp2=\"EN\";</script><table>{rows}</table><script>var idArr = new Array({ids});</script>")
    }

    fn row(n: usize, left: &str, right: &str) -> String {
        format!("<tr id='tr{n}'><td class=\"td7cml\"></td><td class=\"td7nl\" dir=\"ltr\">{left}</td><td class=\"td7nl\" dir=\"ltr\">{right}</td></tr>")
    }

    #[test]
    fn languages_before_the_term_override_the_settings() {
        let settings = json!({"sourceLanguage": "de", "targetLanguage": "en"});
        let make = |s: &str, t: &str, term: &str| Query { source: s.into(), target: t.into(), term: term.into() };
        assert_eq!(query("en fr old house", &settings), make("en", "fr", "old house"));
        assert_eq!(query("en fr", &settings), make("de", "en", "en fr"));
        assert_eq!(query("xx de house", &settings), make("de", "en", "xx de house"));
        assert_eq!(page_url(&make("en", "ru", "дом & x")), "https://enru.dict.cc/?s=%D0%B4%D0%BE%D0%BC+%26+x");
    }

    #[test]
    fn cells_lose_labels_and_keep_notes() {
        let cell = "<div style=\"float:right\">41</div><dfn title=\"Law\">law</dfn> <a href=\"/?s=x\">to <b>glim</b></a> <var>{verb}</var> <kbd>[old</kbd> <kbd>use]</kbd> &lt;gl.&gt; (sth.) No. 7";
        assert_eq!(side(cell), Side { text: "to glim (sth.) No. 7".into(), notes: ["gl.".into(), "old use".into(), "verb".into()] });
    }

    #[test]
    fn the_searched_word_decides_the_direction() {
        let html = page(&(row(1, "lamp", "Glimm") + &row(2, "light", "Glimmer")), "0,11,22");
        let parsed = parse(&html).unwrap();
        assert_eq!(parsed.columns, ["en", "de"]);
        assert_eq!(parsed.rows.iter().map(|r| r.1).collect::<Vec<_>>(), [11, 22]);
        let settings = json!({"sourceLanguage": "de", "targetLanguage": "en"});
        assert_eq!(source_column(&parsed, &query("glimm", &settings)), 1);
        assert_eq!(source_column(&parsed, &query("lamp", &settings)), 0);
        assert_eq!(source_column(&parsed, &query("plural form", &settings)), 1);
    }

    #[test]
    fn unknown_pages_are_errors_and_empty_pages_are_not() {
        assert!(parse("<html>Blocked</html>").is_err());
        assert!(parse("").is_err());
        assert!(parse(&page("<tr>new layout</tr>", "0,5")).is_err());
        assert!(parse(&page("", "0")).unwrap().rows.is_empty());
        assert!(parse(&page("<tr id=<tr id='trж'><td class=td7nl>x<tr id='tr1'><td class=\"td7nl\">[а 😀<td class=\"td7nl\">{", "0")).is_ok());
    }
}
