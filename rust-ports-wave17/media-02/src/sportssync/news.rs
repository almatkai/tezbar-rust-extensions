//! Articles, injuries and transactions.
use super::{
    espn::{day, first_href, first_picture, League},
    rows::{grouped, link_or, open, show as screen, Act, Row, Section},
};
use crate::shared::{clip, detail, line, list, picture, show};
use scraper::{ElementRef, Html};
use serde_json::{json, Value};
use tezbar_port_kit::{
    ui::{self, bounded, clean_line, escape_markdown, text},
    web,
};

fn kind(raw: &Value) -> String {
    match raw.as_str().unwrap_or_default() {
        "HeadlineNews" => "Headline".into(),
        "" => "Unknown".into(),
        other => line(other),
    }
}

fn or(value: String, otherwise: &str) -> String {
    if value.is_empty() { otherwise.into() } else { value }
}

// ---- Articles ----

pub fn read_articles(answer: &Value) -> Value {
    let read = |article: &Value| {
        json!({
            "id": show(&article["id"]),
            "type": kind(&article["type"]),
            "headline": or(line(text(article, "headline")), "No Headline Found"),
            "date": text(article, "published"),
            "picture": list(&article["images"]).first().map(|image| picture(text(image, "url"))),
            "link": text(&article["links"]["web"], "href"),
        })
    };
    list(&answer["articles"]).iter().take(500).map(read).collect()
}

/// `reads` offers the article itself; the favourite team's list only links to it.
pub fn article_row(article: &Value, league: League, reads: bool) -> Row {
    let (page, image) = (league.page(), text(article, "picture"));
    let link = link_or(text(article, "link"), &page);
    let mut actions: Vec<Act> = vec![];
    if reads && !text(article, "id").is_empty() {
        let (title, verb, mut data) = screen("View Article".into(), "article", league, text(article, "id"));
        data["link"] = json!(link);
        actions.push((title, verb, data));
    }
    actions.push(open("Read Article on ESPN", link));
    actions.push(("Copy Article Link".into(), "copy", json!(link)));
    Row {
        title: text(article, "headline").to_owned(),
        icon: if image.is_empty() { league.logo() } else { image.to_owned() },
        marks: vec![text(article, "type").to_owned()],
        actions,
        ..Row::default()
    }
}

pub fn articles(articles: &Value, league: League) -> Vec<Section> {
    let row = |article: &Value| (day(text(article, "date")), article_row(article, league, true));
    grouped(list(articles).iter().map(row), "Article")
}

pub fn read_article(answer: &Value) -> Value {
    let none = Value::Null;
    let article = list(&answer["headlines"]).first().unwrap_or(&none);
    json!({
        "found": article.is_object(),
        "headline": or(line(text(article, "headline")), "No Headline Found"),
        "author": or(line(text(article, "byline")), "Unknown"),
        "date": text(article, "published"),
        "picture": list(&article["images"]).first().map(|image| picture(text(image, "url"))),
        "story": markdown(&bounded(text(article, "story"), 300_000)),
        "description": clean_line(text(article, "description"), 2000),
        "link": text(&article["links"]["web"], "href"),
    })
}

fn walk(element: ElementRef, out: &mut String, linked: bool, depth: usize) {
    if depth > 60 {
        return;
    }
    for child in element.children() {
        if let Some(words) = child.value().as_text() {
            out.push_str(&escape_markdown(words));
            continue;
        }
        let Some(child) = ElementRef::wrap(child) else { continue };
        let target = child.attr("href").filter(|_| !linked).and_then(web::safe_link);
        match child.value().name() {
            "script" | "style" | "iframe" => {}
            "br" => out.push('\n'),
            "li" => {
                out.push_str("\n- ");
                walk(child, out, linked, depth + 1);
            }
            "p" | "h1" | "h2" | "h3" | "h4" | "ul" | "ol" | "blockquote" | "div" | "tr" => {
                out.push_str("\n\n");
                walk(child, out, linked, depth + 1);
            }
            "a" if target.is_some() => {
                let url = target.unwrap_or_default().replace('(', "%28").replace(')', "%29");
                out.push('[');
                walk(child, out, true, depth + 1);
                out.push_str(&format!("]({url})"));
            }
            _ => walk(child, out, linked, depth + 1),
        }
    }
}

/// The text of a story with its paragraphs, lists and links.
fn markdown(html: &str) -> String {
    let mut raw = String::new();
    walk(Html::parse_fragment(html).root_element(), &mut raw, false, 0);
    let (mut out, mut blank) = (String::new(), 0);
    for line in raw.replace('\u{a0}', " ").lines().map(str::trim) {
        blank = if line.is_empty() { blank + 1 } else { 0 };
        if blank < 2 {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.trim().to_owned()
}

/// The page of one article.
pub fn page(article: &Value, view: &mut ui::View, link: &str) -> Value {
    let link = link_or(text(article, "link"), link).to_owned();
    let mut actions = view.link_actions("Read Article on ESPN", "Copy Article Link", &link);
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let image = text(article, "picture");
    let story = match (text(article, "story"), text(article, "description")) {
        ("", "") => "ESPN gives no text for this article. Read it on ESPN instead.".to_owned(),
        ("", description) => escape_markdown(description),
        (story, _) => story.to_owned(),
    };
    let parts = [
        format!("# {}", escape_markdown(text(article, "headline"))),
        format!("Author: {}  \nPublished: {}", escape_markdown(text(article, "author")), escape_markdown(&day(text(article, "date")))),
        "---".into(),
        if image.is_empty() { String::new() } else { format!("![]({image})") },
        story,
    ];
    let shown: Vec<String> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    detail(&shown.join("\n\n"), vec![], &actions)
}

// ---- Injuries ----

pub fn read_injuries(answer: &Value) -> Value {
    let read = |injury: &Value| {
        let athlete = &injury["athlete"];
        json!({
            "name": or(show(&athlete["displayName"]), "Unknown"),
            "position": or(show(&athlete["position"]["displayName"]), "Unknown"),
            "status": show(&injury["status"]),
            "back": show(&injury["details"]["returnDate"]),
            "link": first_href(&athlete["links"]),
            "team": team(&athlete["team"]),
        })
    };
    list(&answer["injuries"]).iter().flat_map(|group| list(&group["injuries"])).take(3000).map(read).collect()
}

fn team(team: &Value) -> Value {
    json!({
        "id": show(&team["id"]),
        "name": or(show(&team["displayName"]), "Team"),
        "logo": first_picture(&team["logos"]),
        "link": first_href(&team["links"]),
    })
}

fn injury_sign(status: &str) -> &'static str {
    match status {
        "Day-To-Day" => "🟡",
        "Out" | "Suspension" => "🟠",
        "Injured Reserve" | "Questionable" => "🔴",
        _ if status.contains("Day-IL") => "🔴",
        _ => "⚪",
    }
}

fn team_logo(entry: &Value, league: League) -> String {
    let logo = text(&entry["team"], "logo");
    if logo.is_empty() { league.logo() } else { logo.to_owned() }
}

/// The team as a screen, or on ESPN for the favourite team's own list.
fn team_action(entry: &Value, league: League, inside: bool) -> Option<Act> {
    let team = &entry["team"];
    if !inside {
        return Some(open(&format!("View {} Details on ESPN", text(team, "name")), link_or(text(team, "link"), &league.page())));
    }
    (!text(team, "id").is_empty()).then(|| screen(format!("View {} Details", text(team, "name")), "team", league, text(team, "id")))
}

pub fn injury_row(injury: &Value, league: League, inside: bool) -> Row {
    let (status, back) = (text(injury, "status"), text(injury, "back"));
    let shown = if status.is_empty() { "Unknown".into() } else { status.replace('-', " ") };
    let profile = format!("View {} Profile on ESPN", text(injury, "name"));
    let page = league.page();
    let mut actions = vec![open(&profile, link_or(text(injury, "link"), &page))];
    actions.extend(team_action(injury, league, inside));
    Row {
        title: text(injury, "name").to_owned(),
        subtitle: text(injury, "position").to_owned(),
        icon: team_logo(injury, league),
        marks: vec![format!("{} {shown}", injury_sign(status)), format!("Est. return {}", if back.is_empty() { "unknown" } else { back })],
        actions,
    }
}

pub fn injuries(injuries: &Value, league: League) -> Vec<Section> {
    let rows = list(injuries).iter().map(|injury| injury_row(injury, league, true)).collect();
    vec![Section { title: "Injury Status".into(), one: "", rows }]
}

// ---- Transactions ----

pub fn read_transactions(answer: &Value) -> Value {
    let read = |transaction: &Value| {
        json!({
            "date": text(transaction, "date"),
            "text": or(clean_line(text(transaction, "description"), 800), "Unknown"),
            "team": team(&transaction["team"]),
        })
    };
    list(&answer["transactions"]).iter().take(500).map(read).collect()
}

pub fn transaction_row(transaction: &Value, league: League, inside: bool) -> Row {
    Row {
        title: text(transaction, "text").to_owned(),
        icon: team_logo(transaction, league),
        marks: vec![clip(text(&transaction["team"], "name"), 40)],
        actions: team_action(transaction, league, inside).into_iter().collect(),
        ..Row::default()
    }
}

pub fn transactions(transactions: &Value, league: League) -> Vec<Section> {
    let row = |transaction: &Value| (day(text(transaction, "date")), transaction_row(transaction, league, true));
    grouped(list(transactions).iter().map(row), "Transaction")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sportssync::espn::league;

    #[test]
    fn a_story_keeps_its_text_and_safe_links() {
        let story = "<p>LOS ANGELES -- The <a data-x=\"1\" href=\"https://www.espn.com/a_(b)\">Lakers <b>won</b></a> 5&nbsp;*games*.</p>\n<p><alsosee></p><p></p><ul><li>Один</li><li><a href=\"javascript:x\">Два</a></li></ul><script>bad()</script><p>End &amp; more";
        let shown = markdown(story);
        assert_eq!(shown, "LOS ANGELES \\-\\- The [Lakers won](https://www.espn.com/a_%28b%29) 5 \\*games\\*\\.\n\n- Один\n- Два\n\nEnd \\& more");
        assert_eq!((markdown(""), markdown("🏀")), (String::new(), "🏀".into()));
        assert!(!markdown(&"<b>".repeat(5000)).contains('b'));
    }

    #[test]
    fn an_article_without_text_shows_its_description() {
        let article = read_article(&json!({"headlines": [{"headline": "Счёт *5*", "published": "2026-12-25T12:00:00Z", "description": "Short."}]}));
        let page = page(&article, &mut ui::View::default(), "https://www.espn.com/nba");
        let shown = text(&page["props"], "markdown").to_owned();
        assert!(shown.starts_with("# Счёт \\*5\\*\n\nAuthor: Unknown  \nPublished: Dec 25, 2026\n\n---\n\nShort\\."), "{shown}");
        assert_eq!(read_article(&json!({"headlines": []}))["found"], false);
    }

    #[test]
    fn injuries_show_status_and_return() {
        let athlete = json!({"displayName": "Лука", "position": {"displayName": "Guard"}, "team": {"id": 13, "displayName": "Lakers"}});
        let all = read_injuries(&json!({"injuries": [{"injuries": [{"status": "Day-To-Day", "athlete": athlete, "details": {"returnDate": "2027-01-10"}}, {"status": "15-Day-IL"}, null]}, {}]}));
        let section = &injuries(&all, league("nba").unwrap())[0];
        assert_eq!(section.rows.len(), 3);
        assert_eq!(section.rows[0].marks, ["🟡 Day To Day", "Est. return 2027-01-10"]);
        assert_eq!(section.rows[1].marks, ["🔴 15 Day IL", "Est. return unknown"]);
        assert_eq!((section.rows[0].actions.len(), section.rows[2].actions.len()), (2, 1));
    }

    #[test]
    fn articles_and_transactions_are_grouped_by_day() {
        let all = read_articles(&json!({"articles": [
            {"id": 5, "type": "HeadlineNews", "headline": "A", "published": "2026-12-25T12:00:00Z", "links": {"web": {"href": "https://www.espn.com/5"}}},
            {"id": "6", "headline": "", "published": "2026-12-25T12:30:00Z"},
            {"id": "7", "type": "Media", "headline": "B", "published": "2026-12-22T12:00:00Z"},
        ]}));
        let found = articles(&all, league("nba").unwrap());
        assert_eq!(found.iter().map(|section| (section.title.as_str(), section.rows.len())).collect::<Vec<_>>(), [("Dec 25, 2026", 2), ("Dec 22, 2026", 1)]);
        assert_eq!((found[0].rows[0].marks[0].as_str(), found[0].rows[1].title.as_str()), ("Headline", "No Headline Found"));
        assert_eq!(found[0].rows[0].actions[0].2["link"], "https://www.espn.com/5");
        assert_eq!(found[1].rows[0].actions[1].2, "https://www.espn.com/nba");
        let moves = read_transactions(&json!({"transactions": [{"date": "2026-12-25T12:00Z", "description": "Signed G", "team": {"id": "1", "displayName": "Hawks"}}, {}]}));
        let found = transactions(&moves, league("nba").unwrap());
        assert_eq!((found.len(), found[0].rows[0].title.as_str(), found[1].rows[0].actions.len()), (2, "Signed G", 0));
    }
}
