//! .new: searches the short addresses that start something new, such as docs.new, and opens them.
//!
//! The list comes from the public directory of the registry of `.new` domains and is kept for a day.
use crate::shared::{self, Step};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const DIRECTORY: &str = "https://whats.new/shortcuts/";
const STORE: &str = "directory";
const DAY: i64 = 86_400;
const SHOWN: usize = 100;

#[derive(Debug, PartialEq)]
enum Part {
    /// The host of a link to a `.new` address.
    Link(String),
    Text(String),
}

/// The few named characters a page of names and sentences has.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.char_indices().take(10).find(|(_, c)| *c == ';').map(|(end, _)| end);
        let found = end.and_then(|end| {
            let c = match &rest[1..end] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                name => match name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                    Some(hex) => char::from_u32(u32::from_str_radix(hex, 16).ok()?)?,
                    None => char::from_u32(name.strip_prefix('#')?.parse().ok()?)?,
                },
            };
            Some((c, end + 1))
        });
        let (c, length) = found.unwrap_or(('&', 1));
        out.push(c);
        rest = &rest[length..];
    }
    out + rest
}

/// The host of `https://name.new/…`.
fn host(link: &str) -> Option<String> {
    let url = url::Url::parse(link).ok().filter(|url| url.scheme() == "https")?;
    let host = url.host_str()?;
    host.strip_suffix(".new").filter(|name| !name.is_empty()).map(|_| host.to_owned())
}

/// Links and the text outside of links, in the order of the page.
fn parts(html: &str) -> Vec<Part> {
    let (mut parts, mut in_link, mut hidden) = (vec![], false, false);
    for piece in html.split('<').skip(1) {
        let Some((tag, text)) = piece.split_once('>') else { continue };
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').find(|s| !s.is_empty()).unwrap_or_default().to_ascii_lowercase();
        let closing = tag.starts_with('/');
        match name.as_str() {
            "a" => {
                in_link = !closing;
                let link = tag.split_once("href=\"").and_then(|(_, rest)| rest.split('"').next());
                parts.extend(link.and_then(|link| host(&unescape(link))).map(Part::Link));
            }
            "script" | "style" | "svg" => hidden = !closing,
            _ => {}
        }
        let text = ui::clean_line(&unescape(text), 400);
        if !in_link && !hidden && !text.is_empty() {
            parts.push(Part::Text(text));
        }
    }
    parts
}

/// A row of the directory is one or more addresses, then the name of the service, then what the
/// address does.
fn shortcuts(html: &str) -> Vec<Value> {
    let start = html.find("<main").or_else(|| html.find("id=\"main\"")).unwrap_or(0);
    let (mut out, mut seen) = (vec![], HashSet::new());
    let (mut hosts, mut texts): (Vec<String>, Vec<String>) = (vec![], vec![]);
    for part in parts(html.get(start..).unwrap_or(html)) {
        match part {
            Part::Link(host) => {
                if !texts.is_empty() {
                    hosts.clear();
                    texts.clear();
                }
                hosts.push(host);
            }
            Part::Text(text) if !hosts.is_empty() && texts.len() < 2 => {
                texts.push(text);
                if let [provider, about] = texts.as_slice() {
                    let new = hosts.iter().filter(|host| seen.insert((*host).clone()));
                    out.extend(new.map(|host| json!({"host": host, "provider": provider, "about": about})));
                }
            }
            Part::Text(_) => {}
        }
    }
    out
}

async fn download(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    let page = Request::get(DIRECTORY).follow().timeout(20).send().await?.success()?.text();
    let rows = shared::blocking(move || Ok(shortcuts(&page))).await?;
    if rows.is_empty() {
        return Err("The directory of .new addresses has changed and could not be read".into());
    }
    let kept = json!({"at": shared::now(), "rows": rows});
    sdk::update_store(ctx, STORE, move |store| {
        *store = kept;
        Ok(())
    })
    .await?;
    Ok(rows)
}

/// The list, and why it is not a new one.
async fn load(ctx: &ExtensionContext, fresh: bool) -> Result<(Vec<Value>, Option<String>), String> {
    let kept = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let rows = shared::list(&kept["rows"]).to_vec();
    let age = shared::now().saturating_sub(shared::int(&kept["at"]).unwrap_or(0));
    if !fresh && !rows.is_empty() && (0..DAY).contains(&age) {
        return Ok((rows, None));
    }
    match download(ctx).await {
        Ok(rows) => Ok((rows, None)),
        Err(reason) if !rows.is_empty() => Ok((rows, Some(reason))),
        Err(reason) => Err(reason),
    }
}

/// Points for a row: the address counts most, then the service, then the description.
fn points(row: &Value, query: &str) -> Option<usize> {
    let texts = ["host", "provider", "about"].map(|key| ui::text(row, key).to_lowercase());
    let mut sum = 0;
    for word in query.to_lowercase().split_whitespace() {
        sum += match texts.iter().position(|text| text.contains(word))? {
            0 if texts[0].starts_with(word) => 4,
            place => 3 - place,
        };
    }
    Some(sum)
}

/// The address that the typed text itself names.
fn typed(query: &str) -> Option<String> {
    let name = query.trim().to_lowercase();
    let name = name.strip_prefix("https://").unwrap_or(&name).trim_end_matches('/');
    let name = name.strip_suffix(".new").unwrap_or(name);
    let fits = !name.is_empty() && name.len() <= 63 && !name.starts_with('-') && !name.ends_with('-');
    (fits && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).then(|| format!("{name}.new"))
}

fn draw(state: &mut Value, rows: &[Value]) -> Value {
    let query = shared::query(state);
    let mut view = ui::View::default();
    let again = view.action("Refresh List", "refresh", Value::Null);
    let mut found: Vec<(usize, &Value)> = rows.iter().filter_map(|row| Some((points(row, &query)?, row))).collect();
    // The sort keeps the order of the directory among equals.
    found.sort_by_key(|(points, _)| std::cmp::Reverse(*points));
    let total = found.len();
    let mut nodes = vec![];
    for (_, row) in found.into_iter().take(SHOWN) {
        let host = shared::show(&row["host"]);
        let mut actions = view.link_actions("Open in Browser", "Copy Address", &format!("https://{host}"));
        actions.push(again.clone());
        nodes.push(shared::row(&host, &host, &shared::show(&row["about"]), "✨", &[shared::show(&row["provider"])], &actions));
    }
    let title = if total > SHOWN { format!("{SHOWN} of {total} shortcuts") } else { shared::count(total, "shortcut") };
    let mut sections = vec![ui::section(&title, nodes)];
    if let Some(host) = typed(&query).filter(|host| !rows.iter().any(|row| ui::text(row, "host") == host)) {
        let actions = view.link_actions("Open in Browser", "Copy Address", &format!("https://{host}"));
        let row = shared::row("typed", &host, "Not in the directory; it may not exist", "🔗", &[], &actions);
        sections.push(ui::section("What You Typed", vec![row]));
    } else if total == 0 {
        return shared::notice(state, view, "Nothing found", "No .new address fits your search.", &[again], None);
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "What do you want to start?"}), sections);
    shared::finish(state, view, ".new", root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Verb(..) => return Ok(sdk::unchanged()),
        Step::Show { fresh } => fresh,
    };
    match load(ctx, fresh).await {
        Ok((rows, problem)) => {
            let reply = draw(state, &rows);
            Ok(match problem {
                Some(reason) => shared::warn(reply, &format!("The list could not be renewed. {reason}")),
                None => reply,
            })
        }
        Err(reason) => Ok(shared::failed(state, "The list of .new addresses could not be loaded", &reason)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r##"<a href="https://get.new/">Head</a><main id="main"><script>var a = "<a href='x'>";</script>
        <h2>Documents</h2><ul><li><div><ul><li><a href="https://doc.new/" target="_blank"><div>doc.new</div></a></li>
        <li><a href="https://docs.new/?utm=1&amp;b=2"><div>docs.new</div></a></li></ul></div>
        <div><div>Google &amp; Co</div></div><div><div>Starts a &quot;document&quot; &#x1F600;&#33;</div></div></li>
        <li><a href="https://doc.new/">doc.new</a><div>Copy</div><div>Again</div></li>
        <li><a href="https://example.com/">elsewhere</a><div>Wrong</div></li>
        <li><a href="https://menu.new/">menu</a><div>Кафе</div><div>Меню & more</div></li></ul>"##;

    #[test]
    fn the_directory_is_read() {
        let rows = shortcuts(PAGE);
        let hosts: Vec<&str> = rows.iter().map(|row| ui::text(row, "host")).collect();
        assert_eq!(hosts, ["doc.new", "docs.new", "menu.new"], "{rows:?}");
        assert_eq!(rows[1], json!({"host": "docs.new", "provider": "Google & Co", "about": "Starts a \"document\" 😀!"}));
        assert_eq!(rows[2]["about"], "Меню & more");
        assert!(shortcuts("").is_empty() && shortcuts("<a href=\"https://a.new\"").is_empty());
    }

    #[test]
    fn entities_that_are_none_stay() {
        assert_eq!(unescape("a & b &unknown; &#xZZ; &#99999999; &"), "a & b &unknown; &#xZZ; &#99999999; &");
        assert_eq!(unescape("привет &amp; пока"), "привет & пока");
    }

    #[test]
    fn the_address_counts_most() {
        let row = json!({"host": "slides.new", "provider": "Google", "about": "A new deck"});
        assert_eq!([points(&row, "sli"), points(&row, "lide"), points(&row, "goog"), points(&row, "DECK"), points(&row, "")], [Some(4), Some(3), Some(2), Some(1), Some(0)]);
        assert_eq!((points(&row, "slides google"), points(&row, "slides excel")), (Some(6), None));
    }

    #[test]
    fn a_typed_address_must_be_one() {
        assert_eq!(typed("Playlist"), Some("playlist.new".into()));
        assert_eq!(typed("https://repo.new/"), Some("repo.new".into()));
        for bad in ["", "two words", "a.b", "привет", "-a", "a/b", &"a".repeat(64)] {
            assert_eq!(typed(bad), None, "{bad}");
        }
    }
}
