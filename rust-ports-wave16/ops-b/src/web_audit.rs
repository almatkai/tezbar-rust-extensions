//! Web Audit: what a search engine sees on a page, and general facts about it.
use crate::{
    html::{self, Tag},
    kit::{self, array, text, After, App, Fault, Page, View},
};
use serde_json::{json, Value};
use std::time::Instant;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const FAST: u128 = 700;

struct Audit<'a> {
    command: &'a str,
}

/// Addresses are typed without `https://` more often than not.
fn address(raw: &str) -> Option<Url> {
    let raw = raw.trim();
    let whole = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    let url = Url::parse(&web::safe_link(&whole)?).ok()?;
    let host = url.host_str()?;
    (host.contains('.') || host == "localhost" || host.starts_with('[')).then_some(url)
}

/// The content of the first `<meta>` with one of these names.
fn meta<'a>(tags: &'a [Tag], names: &[&str]) -> &'a str {
    let named = |tag: &&Tag| {
        tag.name == "meta" && tag.attribute("name").or(tag.attribute("property")).is_some_and(|n| names.iter().any(|x| x.eq_ignore_ascii_case(n.trim())))
    };
    tags.iter().filter(named).find_map(|tag| tag.attribute("content").map(str::trim).filter(|c| !c.is_empty())).unwrap_or_default()
}

fn count(tags: &[Tag], names: &[&str]) -> usize {
    tags.iter().filter(|t| !t.closes && names.contains(&t.name.as_str())).count()
}

/// Title, description and so on, for both commands.
fn facts(tags: &[Tag], content_type: &str) -> Value {
    let page = |name: &str| tags.iter().find(|t| t.name == name && !t.closes);
    let declared = tags.iter().filter(|t| t.name == "meta").find_map(|t| t.attribute("charset"));
    let charset = declared.or(content_type.split_once("charset=").map(|(_, c)| c)).unwrap_or_default();
    json!({
        "title": ui::clean_line(page("title").map_or("", |t| &t.text), 1000),
        "description": ui::clean_line(meta(tags, &["description"]), 2000),
        "charset": ui::clean_line(charset.trim_matches(['"', '\'']), 40),
        "language": ui::clean_line(page("html").and_then(|t| t.attribute("lang")).unwrap_or_default(), 40),
        "author": ui::clean_line(meta(tags, &["author", "twitter:site"]), 200),
    })
}

/// Whether robots.txt keeps every crawler away from the whole site.
fn closed(robots: &str) -> bool {
    let (mut everyone, mut rules, mut disallowed) = (false, false, false);
    for line in robots.lines() {
        let line = line.split('#').next().unwrap_or_default();
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "user-agent" => {
                // Agents in a row share the rules that follow them.
                everyone = value == "*" || (everyone && !rules);
                rules = false;
            }
            "disallow" => {
                rules = true;
                disallowed |= everyone && matches!(value, "/" | "/*");
            }
            "allow" => {
                rules = true;
                if everyone && matches!(value, "/" | "/*") {
                    return false;
                }
            }
            _ => {}
        }
    }
    disallowed
}

fn check(good: bool, yes: &str, no: impl Into<String>, tip: &str) -> Value {
    json!({"good": good, "text": if good { yes.to_owned() } else { no.into() }, "tip": tip})
}

fn headings(tags: &[Tag]) -> Value {
    let level = |t: &Tag| match t.name.as_bytes() {
        [b'h', n @ b'1'..=b'6'] if !t.closes => Some(n - b'0'),
        _ => None,
    };
    let levels: Vec<u8> = tags.iter().filter_map(level).collect();
    let problem = if levels.is_empty() {
        "The page has no headings"
    } else if !levels.contains(&1) {
        "There is no main heading (h1)"
    } else {
        "The headings skip a level"
    };
    let good = levels.contains(&1) && levels.windows(2).all(|pair| pair[1] <= pair[0] + 1);
    check(good, "The headings are in order", problem, "Give the page one main heading (h1) and go down one level at a time: an h3 belongs under an h2.")
}

fn checks(tags: &[Tag], forbidden: &str, robots: Option<&str>, took: u128) -> Vec<Value> {
    let images: Vec<&Tag> = tags.iter().filter(|t| t.name == "img" && !t.closes).collect();
    let without = images.iter().filter(|t| t.attribute("alt").is_none()).count();
    let present = [
        ("title", tags.iter().any(|t| t.name == "title" && !t.text.trim().is_empty())),
        ("description", !meta(tags, &["description"]).is_empty()),
        ("viewport", !meta(tags, &["viewport"]).is_empty()),
    ];
    let missing: Vec<&str> = present.iter().filter(|(_, there)| !there).map(|(name, _)| *name).collect();
    let rules = format!("{} {} {forbidden}", meta(tags, &["robots"]), meta(tags, &["googlebot"])).to_lowercase();
    let hidden = rules.split([',', ' ', ':']).any(|word| matches!(word, "noindex" | "none"));
    vec![
        headings(tags),
        check(
            without == 0,
            if images.is_empty() { "There are no images that need a description" } else { "Every image has a description (alt)" },
            format!("{without} of {} images have no description (alt)", images.len()),
            "Add an alt attribute to every image. Leave it empty for images that are only decoration.",
        ),
        check(
            missing.is_empty(),
            "Title, description and viewport are set",
            format!("Missing: {}", missing.join(", ")),
            "Search results show the title and the description. The viewport tag makes the page fit on phones.",
        ),
        check(
            took <= FAST,
            &format!("The page answers fast ({took} ms)"),
            format!("The page answers slowly ({took} ms)"),
            "Cache pages on the server, compress images and use a content delivery network.",
        ),
        match robots {
            Some(rules) => check(
                !closed(rules),
                "robots.txt lets search engines in",
                "robots.txt keeps every search engine out",
                "Remove \"Disallow: /\" from the rules for all user agents.",
            ),
            None => check(false, "", "There is no robots.txt", "Add a robots.txt file. It tells search engines what to read and where the sitemap is."),
        },
        check(!hidden, "Search engines may list the page", "The page asks not to be listed (noindex)", "Remove noindex from the robots meta tag and from the X-Robots-Tag header."),
    ]
}

/// A picture address that is safe inside Markdown.
fn picture(page: &Url, raw: &str) -> Option<String> {
    let url = page.join(raw).ok().filter(|_| !raw.is_empty())?;
    web::safe_link(url.as_str()).map(|u| u.replace('(', "%28").replace(')', "%29"))
}

async fn fetch(url: &Url) -> Result<web::Reply, String> {
    let request = web::Request::get(url.as_str()).header("Accept", "text/html,*/*;q=0.8");
    request.allow_http().follow().limit(10 * 1024 * 1024).send().await
}

impl App for Audit<'_> {
    fn home(&self, payload: &Value) -> Value {
        json!({"kind": self.command, "url": text(&payload["argumentValues"], "url")})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "form" {
            return Ok(());
        }
        let form = json!({"kind": "form"});
        let url = address(text(screen, "url")).ok_or_else(|| {
            Fault::titled("Check the Address", "This is not the address of a web page.").fix("Enter an Address", form.clone())
        })?;
        let started = Instant::now();
        let reply = fetch(&url).await.map_err(|error| Fault::titled("The Page Did Not Load", error).fix("Try Another Address", form.clone()))?;
        let took = started.elapsed().as_millis();
        if !reply.ok() {
            let message = format!("The site answered with HTTP {}.", reply.status);
            return Err(Fault::titled("The Page Did Not Load", message).fix("Try Another Address", form));
        }
        let content_type = reply.header("content-type").unwrap_or_default().to_lowercase();
        if !content_type.is_empty() && !content_type.contains("html") {
            return Err(Fault::titled("Not a Web Page", "This address leads to a file and not to a web page.").fix("Try Another Address", form));
        }
        let tags = html::scan(&reply.text());
        screen["url"] = json!(url.as_str());
        screen["facts"] = facts(&tags, &content_type);
        if text(screen, "kind") == "info" {
            screen["image"] = json!(picture(&url, meta(&tags, &["og:image", "og:image:url", "twitter:image"])));
            screen["counts"] = json!([
                ["Headings", count(&tags, &["h1", "h2", "h3", "h4", "h5", "h6"])],
                ["Paragraphs", count(&tags, &["p"])],
                ["Links", count(&tags, &["a"])],
                ["Images", count(&tags, &["img"])],
                ["Scripts", count(&tags, &["script"])],
            ]);
            return Ok(());
        }
        let forbidden: Vec<&str> = reply.headers.get_all("x-robots-tag").iter().filter_map(|h| h.to_str().ok()).collect();
        let robots = match url.join("/robots.txt") {
            Ok(address) => fetch(&address).await.ok().filter(web::Reply::ok).map(|r| r.text()),
            Err(_) => None,
        };
        // Many sites answer every address with their start page.
        let robots = robots.filter(|text| !text.trim_start().starts_with('<'));
        screen["checks"] = json!(checks(&tags, &forbidden.join(","), robots.as_deref(), took));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "form" {
            let placeholder = json!({"placeholder": "example.com"});
            let submit = view.submit("Load Page", "go", Value::Null);
            return Page::new("Another Page", kit::form(vec![kit::field("TextField", "url", "Address", screen, json!(""), placeholder)], vec![submit]));
        }
        let (facts, url) = (&screen["facts"], text(screen, "url"));
        let mut actions = vec![view.action("Open Site", "open", url), view.action("Try Another Address", "push", json!({"kind": "form"}))];
        let info = text(screen, "kind") == "info";
        let markdown = if info {
            let counts = array(&screen["counts"]).iter().map(|c| format!("- **{}:** {}\n", c[0].as_str().unwrap_or_default(), c[1]));
            let counts: String = counts.collect();
            let preview = screen["image"].as_str().map_or("The page has no preview image.".into(), |image| format!("![Preview]({image})"));
            format!("# Preview Image\n\n{preview}\n\n## On This Page\n\n{counts}")
        } else {
            let (checks, tips) = (array(&screen["checks"]), screen["tips"] == true);
            let good = checks.iter().filter(|c| c["good"] == true).count();
            if good < checks.len() {
                actions.push(view.action(if tips { "Hide Tips" } else { "Show Tips" }, "tips", Value::Null));
                kit::key(view, "t");
            }
            let lines: String = checks.iter().map(|c| {
                let passed = c["good"] == true;
                let tip = if tips && !passed { format!("  _{}_\n", ui::escape_markdown(text(c, "tip"))) } else { String::new() };
                format!("- {} {}\n{tip}", if passed { "✅" } else { "❌" }, ui::escape_markdown(text(c, "text")))
            }).collect();
            format!("# SEO Score: {}%\n\n## Results\n\n{lines}", (good * 100 + checks.len() / 2) / checks.len().max(1))
        };
        for (title, field) in [("Copy Page Title", "title"), ("Copy Page Description", "description")] {
            if !text(facts, field).is_empty() {
                actions.push(kit::copy(view, title, text(facts, field), "Copied"));
            }
        }
        actions.push(kit::refresh(view));
        let rows = [("Page Title", "title"), ("Description", "description"), ("Character Set", "charset"), ("Language", "language"), ("Author", "author")];
        let mut rows: Vec<(&str, String)> = rows.iter().map(|(title, field)| (*title, text(facts, field).to_owned())).collect();
        rows.push(("Address", url.to_owned()));
        Page::new(if info { "Website Info" } else { "Website Analysis" }, kit::detail(&markdown, &rows, actions))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "tips" => {
                screen["tips"] = json!(screen["tips"] != true);
                Ok(After::Redraw)
            }
            "go" => {
                let raw = text(&payload["formValues"], "url");
                if address(raw).is_none() {
                    return Err(kit::invalid(screen, payload, &[("url", "Enter the address of a web page, for example example.com".into())]));
                }
                kit::typed(screen, payload);
                Ok(After::Push(json!({"kind": self.command, "url": raw})))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Audit { command }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good(page: &str, header: &str, robots: Option<&str>, took: u128) -> Vec<bool> {
        checks(&html::scan(page), header, robots, took).iter().map(|c| c["good"] == true).collect()
    }

    #[test]
    fn a_good_page_passes_and_an_empty_one_does_not() {
        let page = "<title>Т</title><meta content='x' name=Description><meta name=viewport content=w><h1>a</h1><h2>b</h2><h3>c</h3><h2>d</h2><img alt=''>";
        assert_eq!(good(page, "", Some("User-agent: *\nDisallow: /admin"), 700), [true; 6]);
        assert_eq!(good("", "noindex", None, 701), [false, true, false, false, false, false]);
        assert_eq!(good("<h1>a</h1><h3>b</h3><img src=x><meta name=robots content='follow, NOINDEX'>", "", Some(""), 1), [false, false, false, true, true, false]);
    }

    #[test]
    fn only_rules_for_everyone_close_a_site() {
        assert!(closed("User-agent: *\nDisallow: / # all"));
        assert!(closed("user-agent: a\nuser-agent: *\ndisallow:/"));
        for open in ["", "User-agent: BadBot\nDisallow: /", "User-agent: *\nDisallow:", "User-agent: *\nDisallow: /private/", "User-agent: *\nDisallow: /\nAllow: /",
                     "User-agent: *\nDisallow: /x\nUser-agent: BadBot\nDisallow: /"] {
            assert!(!closed(open), "{open}");
        }
    }

    #[test]
    fn addresses_get_a_scheme() {
        assert_eq!(address(" example.com/a ").map(String::from).as_deref(), Some("https://example.com/a"));
        assert_eq!(address("http://пример.рф").map(String::from).as_deref(), Some("http://xn--e1afmkfd.xn--p1ai/"));
        for bad in ["", "example", "file:///c:/x", "ftp://a.com", "https://u:p@a.com", "javascript:alert(1)", "🚀"] {
            assert!(address(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn facts_come_from_any_attribute_order() {
        let tags = html::scan("<html lang='ru-RU'><head><meta charset=utf-8><title> Заголовок\n 1 </title><meta property='og:image' content='/a (1).png'><meta name='twitter:site' content='@me'>");
        assert_eq!(facts(&tags, ""), json!({"title": "Заголовок 1", "description": "", "charset": "utf-8", "language": "ru-RU", "author": "@me"}));
        assert_eq!(facts(&[], "text/html; charset=windows-1251")["charset"], "windows-1251");
        let page = Url::parse("https://a.com/b/").unwrap();
        assert_eq!(picture(&page, meta(&tags, &["og:image"])).as_deref(), Some("https://a.com/a%20%281%29.png"));
        assert_eq!((picture(&page, ""), picture(&page, "data:image/png;base64,AA")), (None, None));
    }
}
