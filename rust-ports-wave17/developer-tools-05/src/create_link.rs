//! Links to the page in the browser in several text formats, and a titled link for Slack.
use crate::process::Call;
use crate::tabs::{self, Tab};
use crate::{kit, places};
use reqwest::redirect::Policy;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};
use tezbar_port_kit::web;
use url::Url;

/// How much of a page is read while looking for its title.
const MOST_HTML: usize = 1024 * 1024;

fn for_html(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn for_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "[]()\"`*_{}\\#+-.!".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn anchor(url: &str, title: &str) -> String {
    format!("<a href=\"{}\">{}</a>", for_html(url), for_html(title))
}

/// Fills the placeholders in one pass, so that a page title cannot add another one.
fn custom(format: &str, tab: &Tab) -> String {
    let icon = Url::parse(&tab.url).ok().and_then(|url| url.join("/favicon.ico").ok()).map_or(String::new(), String::from);
    let (mut out, mut rest) = (String::new(), format);
    while let Some(start) = rest.find('{') {
        let (before, from) = rest.split_at(start);
        out.push_str(before);
        let found = from.find('}').and_then(|end| {
            let value = match &from[..=end] {
                "{url}" => tab.url.clone(),
                "{title}" => tab.title.clone(),
                "{title_html_escaped}" => for_html(&tab.title),
                "{title_markdown_escaped}" => for_markdown(&tab.title),
                "{id}" => tab.id.clone(),
                "{favicon}" => icon.clone(),
                _ => return None,
            };
            Some((value, &from[end + 1..]))
        });
        match found {
            Some((value, after)) => {
                out.push_str(&value);
                rest = after;
            }
            None => {
                out.push('{');
                rest = &from[1..];
            }
        }
    }
    out + rest
}

fn formatted(kind: &str, tab: &Tab, format: &str) -> Result<String, String> {
    Ok(match kind {
        "html" => anchor(&tab.url, &tab.title),
        // A bracket in the address would end the link too early.
        "markdown" => format!("[{}]({})", for_markdown(&tab.title), tab.url.replace('(', "%28").replace(')', "%29")),
        "custom" if format.trim().is_empty() => return Err("No custom format is set. Add one in the extension settings.".into()),
        "custom" => custom(format, tab),
        _ => tab.url.clone(),
    })
}

fn kind_name(kind: &str) -> &'static str {
    match kind {
        "html" => "HTML",
        "markdown" => "Markdown",
        "custom" => "Custom",
        _ => "Plain Text",
    }
}

async fn copy_front(ctx: &ExtensionContext, kind: &str, payload: &Value) -> CoreResult {
    let tab = tabs::open(false).await?.into_iter().next().ok_or(tabs::NOTHING)?;
    let text = formatted(kind, &tab, ui::text(&payload["preferences"], "customFormat"))?;
    ui::checked(sdk::copy(ctx, &text).await?, "Tezbar could not write to the clipboard")?;
    let title = if tab.title.trim().is_empty() { &tab.url } else { &tab.title };
    Ok(sdk::no_view(&format!("{} link copied: {}", kind_name(kind), ui::clean_line(title, 160))))
}

// ------------------------------------------------------------------ titles of pages

fn entities(text: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.char_indices().take(12).find(|(_, c)| *c == ';').map(|(at, _)| at);
        let letter = end.and_then(|end| {
            let name = &rest[1..end];
            let number = match name.strip_prefix('#') {
                Some(hex) if hex.starts_with(['x', 'X']) => u32::from_str_radix(&hex[1..], 16).ok(),
                Some(digits) => digits.parse().ok(),
                None => {
                    let known = [
                        ("amp", '&'), ("lt", '<'), ("gt", '>'), ("quot", '"'), ("apos", '\''), ("nbsp", ' '), ("mdash", '—'),
                        ("ndash", '–'), ("hellip", '…'), ("laquo", '«'), ("raquo", '»'), ("middot", '·'), ("bull", '•'),
                        ("lsquo", '‘'), ("rsquo", '’'), ("ldquo", '“'), ("rdquo", '”'), ("copy", '©'), ("reg", '®'),
                    ];
                    return known.into_iter().find(|(known, _)| *known == name).map(|(_, c)| (c, end));
                }
            };
            Some((number.filter(|n| *n != 0).and_then(char::from_u32).unwrap_or('\u{fffd}'), end))
        });
        let (letter, end) = letter.unwrap_or(('&', 0));
        out.push(letter);
        rest = &rest[end + 1..];
    }
    out + rest
}

/// The value of an attribute of a tag, given without its brackets.
fn attribute(tag: &str, wanted: &str) -> Option<String> {
    let mut rest = tag;
    while let Some(equals) = rest.find('=') {
        let name = rest[..equals].trim_end().rsplit(|c: char| c.is_whitespace() || c == '"' || c == '\'').next().unwrap_or_default();
        let value = rest[equals + 1..].trim_start();
        let (value, after) = match value.chars().next().filter(|c| matches!(c, '"' | '\'')) {
            Some(quote) => value[1..].split_once(quote)?,
            None => value.split_once(char::is_whitespace).unwrap_or((value, "")),
        };
        if name.eq_ignore_ascii_case(wanted) {
            return Some(value.to_owned());
        }
        rest = after;
    }
    None
}

/// The text up to the bracket that ends a tag. Brackets inside quotes do not count.
fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    text.char_indices().find_map(|(at, c)| {
        match (quote, c) {
            (Some(open), _) if open == c => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(at),
            _ => {}
        }
        None
    })
}

/// The title in the part of a page that has arrived. `None` when more is needed.
fn page_title(html: &str, complete: bool) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let head = lower.find("</head").unwrap_or(html.len());
    let tags = |name: &'static str| {
        lower[..head].match_indices(name).filter_map(move |(at, _)| {
            let inside = &html[at + name.len()..head];
            let real = inside.starts_with(|c: char| c.is_whitespace() || c == '>' || c == '/');
            tag_end(inside).filter(|_| real).map(|end| (&inside[..end], at + name.len() + end + 1))
        })
    };
    let clean = |text: &str| Some(ui::clean_line(&entities(text), 1000)).filter(|t| !t.is_empty());
    for (_, start) in tags("<title") {
        match lower[start..].find("</title") {
            Some(length) => {
                if let Some(title) = clean(&html[start..start + length]) {
                    return Some(title);
                }
            }
            None if !complete => return None,
            None => {}
        }
    }
    if head == html.len() && !complete {
        return None;
    }
    let shared = tags("<meta").find_map(|(tag, _)| {
        let named = attribute(tag, "property").is_some_and(|p| p.eq_ignore_ascii_case("og:title"));
        attribute(tag, "content").filter(|_| named).and_then(|text| clean(&text))
    });
    Some(shared.unwrap_or_default())
}

/// Tests only: the same rerouting as `web::Request`.
fn address(url: Url) -> Url {
    #[cfg(feature = "fixture-network")]
    if let Some(mut routed) = std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN").ok().and_then(|origin| Url::parse(&origin).ok()) {
        if routed.host_str() == Some("127.0.0.1") {
            routed.set_path(&format!("/{}{}", url.host_str().unwrap_or_default(), url.path()));
            routed.set_query(url.query());
            return routed;
        }
    }
    url
}

/// Reads a page only until its title is known.
async fn load_title(url: Url) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .redirect(Policy::limited(5))
        .timeout(Duration::from_secs(6))
        // Many sites give their real title only to something that looks like a browser.
        .user_agent("Mozilla/5.0 (compatible; Tezbar-Extension/0.1)")
        .build()
        .map_err(|_| "Could not start the HTTP client")?;
    let request = client.get(address(url)).header("Accept", "text/html,application/xhtml+xml;q=0.9,*/*;q=0.5");
    let mut response = request.send().await.map_err(|_| "the page could not be reached")?;
    if !response.status().is_success() {
        return Err(format!("the page answered with HTTP {}", response.status().as_u16()));
    }
    let mut bytes = vec![];
    loop {
        let chunk = response.chunk().await.map_err(|_| "the connection dropped")?;
        let complete = chunk.is_none() || bytes.len() >= MOST_HTML;
        bytes.extend_from_slice(&chunk.unwrap_or_default());
        bytes.truncate(MOST_HTML);
        if let Some(title) = page_title(&String::from_utf8_lossy(&bytes), complete) {
            return match title {
                title if title.is_empty() => Err("the page has no title".into()),
                title if title.contains('\u{fffd}') => Err("the page's title is written in an unknown encoding".into()),
                title => Ok(title),
            };
        }
    }
}

/// The arguments for GitHub's own program that print the title of a pull request, issue or
/// discussion. It is signed in, so it also knows private ones.
fn github_question(url: &Url) -> Option<Vec<String>> {
    if url.host_str() != Some("github.com") {
        return None;
    }
    let parts: Vec<&str> = url.path_segments()?.collect();
    let [owner, name, kind, number, ..] = parts.as_slice() else { return None };
    let plain = |text: &str| !text.is_empty() && !text.starts_with('-') && text.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    if !plain(owner) || !plain(name) || number.is_empty() || number.len() > 12 || !number.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let repository = format!("{owner}/{name}");
    let (owner, name, number) = (format!("owner={owner}"), format!("name={name}"), (*number).to_owned());
    let words: Vec<String> = match *kind {
        "pull" | "issues" => {
            let noun = if *kind == "pull" { "pr" } else { "issue" };
            [noun, "view", &number, "--repo", &repository, "--json", "title", "--jq", ".title"].map(str::to_owned).into()
        }
        "discussions" => {
            let query = "query=query($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){discussion(number:$number){title}}}";
            let number = format!("number={number}");
            ["api", "graphql", "-f", query, "-f", &owner, "-f", &name, "-F", &number, "--jq", ".data.repository.discussion.title // empty"]
                .map(str::to_owned)
                .into()
        }
        _ => return None,
    };
    Some(words)
}

async fn github_title(url: &Url) -> Option<String> {
    let words = github_question(url)?;
    let call = Call::new(&places::program("gh")?, words).seconds(5);
    let done = call.variable("GH_HOST", "github.com").variable("GH_PROMPT_DISABLED", "1").variable("GH_PAGER", "").variable("NO_COLOR", "1").run().await.ok()?;
    let title = ui::clean_line(&done.text(), 1000);
    (done.success && !title.is_empty()).then_some(title)
}

async fn for_slack(ctx: &ExtensionContext) -> CoreResult {
    let held = ctx.host("host.clipboard.read", json!({"format": "text"})).await?;
    let typed = held.as_str().or_else(|| held["text"].as_str()).or_else(|| held["value"].as_str()).unwrap_or_default().trim().to_owned();
    let valid = web::safe_link(&typed).filter(|_| !typed.contains(char::is_whitespace)).and_then(|_| Url::parse(&typed).ok());
    let url = valid.ok_or("The clipboard has no web address. Copy an http or https link first.")?;
    let title = match github_title(&url).await {
        Some(title) => Ok(title),
        None => load_title(url).await,
    };
    match title {
        Ok(title) => {
            let both = json!({"text": typed, "html": anchor(&typed, &title)});
            kit::effect(ctx, "host.clipboard.write", both).await?;
            Ok(sdk::no_view(&format!("Link copied: {}", ui::clean_line(&title, 200))))
        }
        Err(reason) => {
            kit::effect(ctx, "host.clipboard.write", json!({"text": typed})).await?;
            Ok(ui::toast("The plain address is copied without a title", &reason, false))
        }
    }
}

// ------------------------------------------------------------------ the list of tabs

fn host(tab: &Tab) -> String {
    Url::parse(&tab.url).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default()
}

fn draw(payload: &Value, state: &mut Value, query: &str, domain: &str) -> Value {
    let open: Vec<Tab> = serde_json::from_value(state["tabs"].clone()).unwrap_or_default();
    let mut view = View::default();
    let refresh = view.action("Refresh", "reload", Value::Null);
    let mut hosts: Vec<String> = vec![];
    for name in open.iter().map(host) {
        if !hosts.contains(&name) {
            hosts.push(name);
        }
    }
    let chosen = match ui::text(&payload["preferences"], "defaultCopyFormat") {
        kind @ ("html" | "markdown" | "custom") => kind,
        _ => "plainText",
    };
    let kinds: Vec<&str> = [chosen].into_iter().chain(["html", "markdown", "plainText", "custom"].into_iter().filter(|k| *k != chosen)).collect();
    let mut rows = vec![];
    let shown = open.iter().enumerate().filter(|(_, tab)| domain.is_empty() || host(tab) == domain);
    let shown: Vec<_> = shown.filter(|(_, tab)| kit::matches(query, &format!("{} {}", tab.title, tab.url))).collect();
    for (index, tab) in shown.iter().take(kit::PAGE) {
        let mut actions: Vec<String> =
            kinds.iter().map(|kind| view.action(&format!("Copy as {}", kind_name(kind)), "copy", json!({"kind": kind, "tab": tab}))).collect();
        actions.push(view.action("Open in Browser", "open", tab.url.as_str()));
        actions.push(refresh.clone());
        let title = ui::clean_line(if tab.title.trim().is_empty() { &tab.url } else { &tab.title }, 500);
        let active = if *index == 0 { "Active" } else { "" };
        rows.push(kit::row(&format!("t{index}"), &title, &ui::clean_line(&tab.url, 1000), "Globe", &[active, &tab.browser], actions));
    }
    if let Some(reason) = state["error"].as_str() {
        rows = vec![kit::nothing("The tabs cannot be shown", reason, &[refresh])];
    } else if open.is_empty() {
        rows = vec![kit::nothing("No tabs found", tabs::NOTHING, &[refresh])];
    } else if rows.is_empty() {
        rows = vec![kit::nothing("Nothing found", "No open tab has these words.", &[refresh])];
    } else if shown.len() > kit::PAGE {
        rows = vec![ui::section(&format!("First {} of {}", kit::PAGE, shown.len()), rows)];
    }
    let options = [("", "All Sites")].into_iter().chain(hosts.iter().map(|h| (h.as_str(), h.as_str())));
    let dropdown = view.dropdown("Site", domain, "site", options);
    let mut root = kit::list("Search tabs by title or address", rows);
    kit::set(&mut root, "searchBarAccessory", dropdown);
    let reply = view.finish(state, "Browser Tabs", root);
    if let Some(state) = state.as_object_mut() {
        state.insert("query".into(), json!(query));
        state.insert("domain".into(), json!(domain));
    }
    reply
}

async fn load(state: &mut Value) {
    let read = tabs::open(true).await;
    if let Some(state) = state.as_object_mut() {
        state.insert("error".into(), read.as_ref().err().map_or(Value::Null, |reason| json!(reason)));
        state.insert("tabs".into(), json!(read.unwrap_or_default()));
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (query, domain) = (ui::text(state, "query").to_owned(), ui::text(state, "domain").to_owned());
    match op {
        "extension:run-command" => match command {
            "copy-clipboard-for-slack" => for_slack(ctx).await,
            "copy-html" => copy_front(ctx, "html", payload).await,
            "copy-markdown" => copy_front(ctx, "markdown", payload).await,
            "copy-custom" => copy_front(ctx, "custom", payload).await,
            "copy-plain-text" => copy_front(ctx, "plainText", payload).await,
            _ => {
                *state = json!({});
                load(state).await;
                Ok(draw(payload, state, "", ""))
            }
        },
        "extension:search-text-changed" => Ok(draw(payload, state, &ui::bounded(ui::text(payload, "searchText"), 300), &domain)),
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(sdk::unchanged()) };
            match verb.as_str() {
                "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
                "copy" => {
                    let tab: Tab = serde_json::from_value(data["tab"].clone()).unwrap_or_default();
                    let kind = ui::text(&data, "kind");
                    let text = formatted(kind, &tab, ui::text(&payload["preferences"], "customFormat"))?;
                    ui::copy_text(ctx, &text, &format!("Copied as {}", kind_name(kind))).await
                }
                "site" => Ok(draw(payload, state, &query, ui::text(&payload["formValues"], "value"))),
                "reload" => {
                    load(state).await;
                    Ok(draw(payload, state, &query, &domain))
                }
                _ => Ok(sdk::unchanged()),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(title: &str, url: &str) -> Tab {
        Tab { browser: "B".into(), title: title.into(), url: url.into(), id: "7".into() }
    }

    #[test]
    fn links_are_escaped_for_their_format() {
        let page = tab("A & \"B\" [x] <i>", "https://h.org/a_(b)?x=1&y=\"");
        assert_eq!(formatted("html", &page, "").unwrap(), "<a href=\"https://h.org/a_(b)?x=1&amp;y=&quot;\">A &amp; &quot;B&quot; [x] &lt;i&gt;</a>");
        assert_eq!(formatted("markdown", &tab("a_b!", "https://h.org/a_(b)"), "").unwrap(), "[a\\_b\\!](https://h.org/a_%28b%29)");
        assert_eq!(formatted("plainText", &page, "").unwrap(), page.url);
        assert!(formatted("custom", &page, "  ").is_err());
    }

    #[test]
    fn placeholders_are_filled_once() {
        let page = tab("{url} Привет 🚀", "https://h.org/p?q");
        assert_eq!(custom("{title}|{url}|{id}|{favicon}|{none}|{", &page), "{url} Привет 🚀|https://h.org/p?q|7|https://h.org/favicon.ico|{none}|{");
        assert_eq!(custom("{title_html_escaped} {title_markdown_escaped}", &tab("a<b_", "x")), "a&lt;b_ a<b\\_");
        assert_eq!(custom("{{url}}", &page), "{https://h.org/p?q}");
    }

    #[test]
    fn titles_are_found_as_a_page_arrives() {
        assert_eq!(page_title("<html><head><title>Ab", false), None);
        assert_eq!(page_title("<HEAD><Title data-x='>'>\n Caf&eacute; &amp; &#1071;&#x1F680;\n</TITLE>", false).as_deref(), Some("Caf&eacute; & Я🚀"));
        let shared = "<head><title></title><meta name=x content=\"a>b\"><meta content='It&#39;s \"ok\"' property=\"og:title\"></head>";
        assert_eq!(page_title(shared, false).as_deref(), Some("It's \"ok\""));
        assert_eq!(page_title("<head></head><body><title>no</title>", false).as_deref(), Some(""));
        assert_eq!((page_title("", true).as_deref(), page_title("<title", true).as_deref()), (Some(""), Some("")));
        assert_eq!(page_title("<titles>x</titles><title>да</title>", true).as_deref(), Some("да"));
        assert_eq!(entities("&; &#0; &#xZZ; &toolongname; & 🚀&lt;"), "&; \u{fffd} \u{fffd} &toolongname; & 🚀<");
    }

    #[test]
    fn github_is_asked_only_about_real_numbers() {
        let ask = |url: &str| github_question(&Url::parse(url).unwrap());
        assert_eq!(ask("https://github.com/a/b.c/pull/12/files").unwrap()[..5], ["pr", "view", "12", "--repo", "a/b.c"]);
        assert_eq!(ask("https://github.com/a/b/issues/3#x").unwrap()[0], "issue");
        assert!(ask("https://github.com/a/b/discussions/3").unwrap().contains(&"number=3".to_owned()));
        for other in ["https://github.com/a/b", "https://github.com/a/b/pull/x", "https://gitlab.com/a/b/pull/1", "https://github.com/-a/b/pull/1"] {
            assert!(ask(other).is_none(), "{other}");
        }
    }
}
