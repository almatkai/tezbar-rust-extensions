//! Pitchfork: the newest album reviews, read from the page that lists them.
//!
//! The page builds itself from a JSON object in one of its scripts, which is easier to read than
//! the names of its style classes.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use crate::{html, net::Service};
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web;

const SITE: &str = "https://pitchfork.com";
const MARK: &str = "window.__PRELOADED_STATE__ =";

struct Reviews;

/// The object that follows `MARK`. Whatever comes after it is not looked at.
fn state(page: &str) -> Option<Value> {
    let rest = page.split_once(MARK)?.1;
    serde_json::Deserializer::from_str(rest).into_iter::<Value>().next()?.ok()
}

/// All cards of album reviews inside, in their order. `serde_json` has limited the nesting.
fn collect(value: &Value, into: &mut Vec<Value>) {
    match value {
        Value::Object(fields) => {
            if let Some(card) = card(value) {
                if !into.iter().any(|other| other["url"] == card["url"]) {
                    into.push(card);
                }
            }
            fields.values().for_each(|value| collect(value, into));
        }
        Value::Array(all) => all.iter().for_each(|value| collect(value, into)),
        _ => {}
    }
}

fn card(value: &Value) -> Option<Value> {
    let path = value["url"].as_str().filter(|path| path.starts_with("/reviews/albums/") && path.len() > "/reviews/albums/".len())?;
    let title = html::line(html::page(value["dangerousHed"].as_str()?).tree.root());
    let mut genres: Vec<&str> = vec![];
    for genre in kit::array(&value["rubric"]) {
        let name = text(genre, "name");
        if !name.is_empty() && !genres.contains(&name) {
            genres.push(name);
        }
    }
    Some(json!({
        "url": web::safe_link(&format!("{SITE}{path}"))?, "title": kit::line(&title), "artist": kit::line(text(&value["subHed"], "name")),
        "genre": genres.join(", "), "date": text(value, "pubDate"), "best": value["ratingValue"]["isBestNewMusic"] == true,
    }))
}

fn reviews(page: &str) -> Option<Vec<Value>> {
    let mut found = vec![];
    collect(&state(page)?, &mut found);
    found.truncate(300);
    Some(found)
}

/// `3 days ago`
fn ago(then: DateTime<Local>, now: DateTime<Local>) -> String {
    let minutes = now.signed_duration_since(then).num_minutes();
    let (hours, days) = (minutes / 60, minutes / 60 / 24);
    let (number, unit) = match () {
        _ if minutes < 60 => return "just now".into(),
        _ if hours < 24 => (hours, "hour"),
        _ if days < 30 => (days, "day"),
        _ if days < 365 => (days / 30, "month"),
        _ => (days / 365, "year"),
    };
    format!("{number} {unit}{} ago", if number == 1 { "" } else { "s" })
}

/// Best New Music stands out, and the other reviews have the color of their genre.
fn color(genre: &str, best: bool) -> &'static str {
    match genre {
        _ if best => "#EF4444",
        "Pop/R&B" => "#EF4444",
        "Electronic" | "Experimental" => "#3B82F6",
        "Folk/Country" => "#EAB308",
        "Global" | "Jazz" => "#22C55E",
        "Metal" | "Rock" => "#EC4899",
        "Rap" => "#F97316",
        _ => "#A855F7",
    }
}

impl App for Reviews {
    fn home(&self, _payload: &Value) -> Value {
        json!({"local": true})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let service = Service { name: "Pitchfork", reason: |_| None, secret: String::new() };
        let page = service.page(|| web::Request::get(format!("{SITE}/reviews/albums/")).limit(12_000_000).timeout(25).follow()).await?;
        let found = kit::aside_work(move || reviews(&page)).await?;
        let rows = found.filter(|rows| !rows.is_empty());
        screen["rows"] = rows.ok_or_else(|| Fault::titled("Unexpected Page", "The page with the reviews looks different now, so none could be read from it.").with("Open Pitchfork", "open", format!("{SITE}/reviews/albums/")))?.into();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let (rows, more) = kit::matching(screen, |row| format!("{} {} {}", text(row, "artist"), text(row, "title"), text(row, "genre")));
        let again = kit::refresh(view);
        let mut items = vec![];
        for row in rows {
            let (url, genre, best) = (text(row, "url"), text(row, "genre"), row["best"] == true);
            let names: Vec<&str> = [text(row, "artist"), text(row, "title")].into_iter().filter(|name| !name.is_empty()).collect();
            let actions = vec![view.action("Open Review", "open", url), kit::copy(view, "Copy Link", url, "Link copied"), again.clone()];
            let when = kit::moment(text(row, "date")).map(|then| ago(then, Local::now())).unwrap_or_default();
            items.push(
                Row {
                    id: url,
                    title: &names.join(" --- "),
                    subtitle: genre,
                    icon: kit::tinted(if best { "★" } else { "♫" }, color(genre, best)),
                    accessories: vec![kit::note(when)],
                    actions,
                }
                .build(),
            );
        }
        let items = kit::rows_or(items, "No Reviews Found", "Only the newest reviews are searched.", &[again]);
        Page::new("Pitchfork Reviews", kit::list(items, kit::searched("Filter reviews…", screen, more)))
    }

    async fn act(&self, _ctx: &ExtensionContext, _verb: &str, _data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        Err(Fault::unknown())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Reviews, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;

    #[test]
    fn cards_are_found_wherever_they_are() {
        let page = r#"<script>window.__PRELOADED_STATE__ = {"a": [{"b": {"items": [
            {"url": "/reviews/albums/x-y/", "dangerousHed": "<em>Tea &amp; Rain</em>", "subHed": {"name": "Анна 🎹"}, "rubric": [{"name": "Rap"}, {"name": "Rap"}, {}], "pubDate": "2026-12-23T05:00:00.000Z", "ratingValue": {"isBestNewMusic": true}},
            {"url": "/reviews/albums/x-y/", "dangerousHed": "Twice"},
            {"url": "/reviews/albums/z/", "dangerousHed": "No Artist", "subHed": 5, "rubric": null},
            {"url": "/reviews/albums/", "dangerousHed": "All"}, {"url": "https://evil.example/", "dangerousHed": "Other"}, 7]}}]};</script><p>{"#;
        let found = reviews(page).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0], json!({"url": "https://pitchfork.com/reviews/albums/x-y/", "title": "Tea & Rain", "artist": "Анна 🎹", "genre": "Rap", "date": "2026-12-23T05:00:00.000Z", "best": true}));
        assert_eq!((text(&found[1], "artist"), text(&found[1], "genre")), ("", ""));
        assert_eq!(reviews("<html>"), None);
        assert_eq!(reviews("window.__PRELOADED_STATE__ = {\"a\": "), None);
        assert_eq!(reviews(&format!("{MARK}{}", "[".repeat(9000))), None);
    }

    #[test]
    fn times_are_told_in_words() {
        let now = Local::now();
        let told = |minutes: i64| ago(now - TimeDelta::minutes(minutes), now);
        assert_eq!([told(-600), told(59), told(60), told(26 * 60), told(4 * 1440), told(65 * 1440), told(800 * 1440)], ["just now", "just now", "1 hour ago", "1 day ago", "4 days ago", "2 months ago", "2 years ago"]);
    }
}
