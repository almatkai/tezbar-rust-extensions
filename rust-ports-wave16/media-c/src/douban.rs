//! Douban: seven searches that read the site's own result page. Douban has no public API.
use crate::shared::{self, between, plain, Step, ASIDE};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

struct Kind {
    command: &'static str,
    title: &'static str,
    /// Douban's number for this part of the site.
    number: u16,
    glyph: &'static str,
}

const KINDS: [Kind; 7] = [
    Kind { command: "search-movies", title: "Movies", number: 1002, glyph: "🎬" },
    Kind { command: "search-books", title: "Books", number: 1001, glyph: "📖" },
    Kind { command: "search-music", title: "Music", number: 1003, glyph: "🎵" },
    Kind { command: "search-groups", title: "Groups", number: 1019, glyph: "👥" },
    Kind { command: "search-users", title: "Users", number: 1005, glyph: "👤" },
    Kind { command: "search-sites", title: "Sites", number: 2012, glyph: "🌐" },
    Kind { command: "search-games", title: "Games", number: 3114, glyph: "🎮" },
];

/// The real address behind Douban's counting link.
fn target(href: &str) -> Option<String> {
    let link = web::safe_link(&shared::unescape(href))?;
    let url = Url::parse(&link).ok()?;
    let inner = url.query_pairs().find(|(key, _)| key == "url").map(|(_, value)| value.into_owned());
    let real = web::safe_link(inner.as_deref().unwrap_or(&link))?;
    let host = Url::parse(&real).ok()?.host_str()?.to_owned();
    (host == "douban.com" || host.ends_with(".douban.com")).then(|| real.replacen("http://", "https://", 1))
}

/// What the line under the title says. Its parts are separated by " / " and mean something
/// different in each part of the site.
fn facts(number: u16, cast: &str, info: &str) -> Vec<(&'static str, String)> {
    let parts: Vec<&str> = cast.split(" / ").map(str::trim).filter(|part| !part.is_empty()).collect();
    let middle = |from: usize, cut: usize| parts.get(from..parts.len().saturating_sub(cut)).unwrap_or_default().join(", ");
    let last = |back: usize| parts.len().checked_sub(back + 1).and_then(|at| parts.get(at)).map(|part| (*part).to_owned()).unwrap_or_default();
    match number {
        1002 => {
            let original = parts.first().map(|part| part.trim_start_matches("原名:").to_owned()).unwrap_or_default();
            vec![("Original Title", original), ("People", middle(1, 1)), ("Year", last(0))]
        }
        1001 => vec![("Authors", middle(0, 2)), ("Publisher", last(1)), ("Year", last(0))],
        1003 => vec![("Artists", middle(0, 2)), ("Type", last(1)), ("Year", last(0))],
        3114 => vec![("About", cast.to_owned())],
        1019 => vec![("Members", info.to_owned())],
        _ => vec![("Followers", info.to_owned())],
    }
}

fn results(html: &str, number: u16) -> Result<Value, String> {
    if !html.contains("class=\"search-result\"") {
        return Err("Douban did not show its result page. It may want you to confirm in the browser that you are a person.".into());
    }
    let rows = html.split("<div class=\"result\">").skip(1).take(100).filter_map(|piece| {
        let (heading, rest) = between(piece, "<h3>", "</h3>")?;
        let (href, after) = between(heading, "href=\"", "\"")?;
        let title = plain(&after[after.find('>')? + 1..]);
        let cell = |start: &str, end: &str| between(rest, start, end).map(|(text, _)| plain(text)).unwrap_or_default();
        let kind = heading.split("<a ").next().map(plain).unwrap_or_default();
        let votes = between(rest, "rating_nums\">", "</span>").and_then(|(_, after)| between(after, "<span>(", "人")).map(|(n, _)| plain(n));
        let facts: Vec<Value> = facts(number, &cell("subject-cast\">", "</span>"), &cell("class=\"info\">", "</div>"))
            .into_iter()
            .filter(|(_, text)| !text.is_empty())
            .map(|(name, text)| json!([name, text]))
            .collect();
        (!title.is_empty()).then_some(json!({
            "title": title, "link": target(href)?, "kind": kind.trim_matches(['[', ']', ' ']), "facts": facts,
            "rating": cell("rating_nums\">", "</span>"), "votes": votes, "about": shared::clip(&cell("<p>", "</p>"), 1000),
        }))
    });
    Ok(json!({"rows": rows.collect::<Vec<Value>>()}))
}

async fn load(url: &str, number: u16) -> Result<Value, String> {
    let reply = web::Request::get(url).header("Accept", "text/html").send().await?;
    if (300..400).contains(&reply.status) || reply.status == 418 {
        return Err("Douban wants you to confirm in the browser that you are a person. Open Douban, then refresh.".into());
    }
    results(&shared::open_access("Douban", reply)?.text(), number)
}

fn link_text(title: &str, link: &str) -> String {
    format!("[{}]({})", title.replace('[', "\\[").replace(']', "\\]"), link.replace('(', "%28").replace(')', "%29"))
}

async fn search(ctx: &ExtensionContext, kind: &Kind, state: &mut Value, fresh: bool) -> CoreResult {
    let query = shared::query(state);
    let name = format!("Douban {}", kind.title);
    let mut view = ui::View::default();
    if query.is_empty() {
        return Ok(shared::notice(state, view, &format!("Search {name}"), "Type a name, in Chinese or in Latin letters", &[], None));
    }
    let url = format!("https://www.douban.com/search?cat={}&q={}", kind.number, sdk::encode_component(&query));
    let found = match shared::cached(&url, fresh, load(&url, kind.number)).await {
        Ok(found) => found,
        Err(reason) => return Ok(shared::failed(state, "Could not search Douban", &reason, &url)),
    };
    let details = shared::choices(ctx).await["details"] != false;
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for (index, entry) in shared::list(&found["rows"]).iter().enumerate() {
        let (title, link) = (ui::text(entry, "title"), ui::text(entry, "link"));
        let toggle = if details { "Hide Details" } else { "Show Details" };
        let actions = [
            view.action("Open in Browser", "open", link),
            view.action(toggle, "keep", json!({"key": "details", "value": !details})),
            view.action("Copy Link", "copy", link),
            view.action("Copy as Markdown", "copy", link_text(title, link)),
        ];
        let facts: Vec<(&str, String)> =
            shared::list(&entry["facts"]).iter().map(|pair| (pair[0].as_str().unwrap_or_default(), shared::show(&pair[1]))).collect();
        let rating = ui::text(entry, "rating");
        let stars = if rating.is_empty() { String::new() } else { format!("★ {rating}") };
        let notes = if details { vec![stars.clone()] } else { vec![facts.last().map(|(_, text)| shared::clip(text, 40)).unwrap_or_default(), stars.clone()] };
        let mut row = shared::row(&format!("entry-{index}"), title, "", kind.glyph, &notes, &actions);
        if details {
            let votes = shared::int(&entry["votes"]).map(|n| format!(" ({})", shared::count(n, "vote"))).unwrap_or_default();
            let mut labels = shared::labels(ASIDE, &[("Kind", shared::show(&entry["kind"]))]);
            labels.extend(shared::labels(ASIDE, &facts));
            labels.extend(shared::labels(ASIDE, &[("Rating", if stars.is_empty() { stars } else { format!("{stars}{votes}") })]));
            labels.extend(shared::link_row(ASIDE, "Page", "", link));
            let text = format!("## {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(ui::text(entry, "about")));
            shared::aside(&mut row, &text, labels);
        }
        rows.push(row);
    }
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "Nothing found", "Try another name or fewer words", &[refresh], None));
    }
    let props = json!({"searchBarPlaceholder": format!("Search {}", kind.title.to_lowercase()), "isShowingDetail": details});
    Ok(shared::finish(state, view, &name, ui::node("List", props, rows)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let kind = KINDS.iter().find(|kind| kind.command == command).ok_or("Unknown command")?;
    match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Show { fresh } => search(ctx, kind, state, fresh).await,
        Step::Verb(..) => search(ctx, kind, state, false).await,
        Step::Done(reply) => Ok(reply),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(inner: &str) -> String {
        format!("<div class=\"search-result\"><div class=\"result-list\"><div class=\"result\">{inner}</div></div></div>")
    }

    #[test]
    fn a_film_is_read_from_the_page() {
        let html = page(
            "<div class=\"title\"><h3><span>[电影]</span>&nbsp;<a href=\"https://www.douban.com/link2/?query=x&amp;url=http%3A%2F%2Fmovie.douban.com%2Fsubject%2F1%2F\" onclick=\"a\" >沙丘 &amp; Dune </a></h3>\
             <span class=\"rating_nums\">7.7</span><span>(1204人评价)</span><span class=\"subject-cast\">原名:Dune / Villeneuve / Timothée / 2021</span></div><p>Sand 🏜️</p>",
        );
        let film = &results(&html, 1002).unwrap()["rows"][0];
        assert_eq!((film["title"].as_str(), film["link"].as_str()), (Some("沙丘 & Dune"), Some("https://movie.douban.com/subject/1/")));
        assert_eq!((film["kind"].as_str(), film["rating"].as_str(), film["votes"].as_str()), (Some("电影"), Some("7.7"), Some("1204")));
        assert_eq!(film["facts"], json!([["Original Title", "Dune"], ["People", "Villeneuve, Timothée"], ["Year", "2021"]]));
    }

    #[test]
    fn the_line_below_the_title_depends_on_the_kind() {
        let texts = |number, cast, info| facts(number, cast, info).into_iter().map(|(_, text)| text).collect::<Vec<_>>();
        assert_eq!(texts(1001, "A / B / Press / 2000", ""), ["A, B", "Press", "2000"]);
        assert_eq!(texts(1003, "Madonna / 流行 / 2000", ""), ["Madonna", "流行", "2000"]);
        assert_eq!(texts(1019, "", "9368 成员"), ["9368 成员"]);
        for short in ["", "x", " / ", "x / y"] {
            for kind in &KINDS {
                facts(kind.number, short, "");
            }
        }
    }

    #[test]
    fn odd_pages_and_links_are_refused() {
        assert!(results("<html>login</html>", 1002).is_err());
        assert_eq!(results("<div class=\"search-result\"><p class=\"no-result\">x</p></div>", 1002).unwrap()["rows"], json!([]));
        for bad in ["", "<h3>", "<h3><a href=\"javascript:x\">x</a></h3>", "<h3><a href=\"https://evil.example/\">x</a></h3>", "<h3><a href=\"https://www.douban.com/\"</h3>"] {
            assert_eq!(results(&page(bad), 1002).unwrap()["rows"], json!([]), "{bad}");
        }
        assert_eq!(link_text("a [b]", "https://x.example/(1)"), "[a \\[b\\]](https://x.example/%281%29)");
    }
}
