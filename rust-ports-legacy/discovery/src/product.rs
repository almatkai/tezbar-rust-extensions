use crate::{array, bounded, entry, filtered, identifier, net, text, web_url, Catalog, MAX_ROWS};
use chrono::{DateTime, TimeZone, Utc};
use chrono_tz::America::Los_Angeles;
use reqwest::{Client, Url};
use roxmltree::{Document, Node};
use serde_json::{json, Value};
use std::collections::HashSet;

const SITE: &str = "https://www.producthunt.com";
const API: &str = "https://api.producthunt.com";
const FEATURED: &str = "query FeaturedPosts($first: Int!, $postedAfter: DateTime) {
  posts(first: $first, featured: true, postedAfter: $postedAfter, order: VOTES) {
    edges { node { id name tagline description slug url votesCount commentsCount featuredAt
      user { name } makers { name } topics(first: 8) { edges { node { name } } }
    } }
  }
}";
const DETAIL: &str = "query PostDetail($slug: String!) {
  post(slug: $slug) {
    id name tagline description slug url website votesCount commentsCount featuredAt
    user { name } makers { name } topics(first: 20) { edges { node { name } } }
  }
}";

fn hunt_link(raw: &str) -> Option<String> {
    let safe = web_url(raw)?;
    let url = Url::parse(&safe).ok()?;
    matches!(url.host_str()?, "www.producthunt.com" | "producthunt.com").then_some(safe)
}

fn slug(raw: &str) -> bool {
    identifier(raw, 150, |c| c.is_ascii_alphanumeric() || c == b'-')
}

fn child<'a, 'input>(node: Node<'a, 'input>, tag: &str) -> &'a str {
    node.children()
        .find(|n| n.has_tag_name(tag))
        .and_then(|n| n.text())
        .unwrap_or_default()
}

fn parse_feed(xml: &str) -> Result<Vec<Value>, String> {
    let doc = Document::parse(xml).map_err(|_| "Product Hunt returned invalid Atom XML")?;
    let feed = doc.root_element();
    if !feed.has_tag_name(("http://www.w3.org/2005/Atom", "feed")) {
        return Err("Product Hunt returned an unexpected feed".into());
    }
    let mut seen = HashSet::new();
    Ok(feed
        .children()
        .filter(|n| n.has_tag_name("entry"))
        .filter_map(|node| {
            let id = child(node, "id").split_once("Post/")?.1;
            if !identifier(id, 30, |b| b.is_ascii_digit()) || !seen.insert(id) {
                return None;
            }
            let href = node
                .children()
                .find(|n| n.has_tag_name("link") && n.attribute("rel") == Some("alternate"))
                .or_else(|| node.children().find(|n| n.has_tag_name("link")))?
                .attribute("href")?;
            let url = hunt_link(href)?;
            let name = child(node, "title").trim();
            if name.is_empty() {
                return None;
            }
            let content = child(node, "content");
            let tagline = content
                .split_once("<p>")
                .and_then(|(_, p)| p.split_once("</p>"))
                .map(|(s, _)| s)
                .unwrap_or(content)
                .trim();
            // The Atom content is an HTML fragment. Only use its first paragraph as text.
            let mut inside_tag = false;
            let tagline: String = tagline
                .chars()
                .filter(|c| match c {
                    '<' => {
                        inside_tag = true;
                        false
                    }
                    '>' => {
                        inside_tag = false;
                        false
                    }
                    _ => !inside_tag,
                })
                .collect();
            let updated = child(node, "updated");
            let date = if updated.is_empty() {
                child(node, "published")
            } else {
                updated
            };
            let author = node
                .children()
                .find(|n| n.has_tag_name("author"))
                .map(|n| child(n, "name"))
                .unwrap_or_default();
            let body = format!(
                "{}\n\nFeatured feed activity: {}\nSubmitted by: {}",
                bounded(&tagline, 800),
                bounded(date, 64),
                bounded(author, 160)
            );
            Some(entry(id, name, &tagline, &body, &url))
        })
        .take(MAX_ROWS)
        .collect())
}

fn names<'a>(items: impl Iterator<Item = &'a Value>) -> String {
    items
        .take(20)
        .map(|n| bounded(text(n, "name"), 100))
        .filter(|n| !n.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

fn post(node: &Value) -> Option<Value> {
    let id = text(node, "id");
    let name = text(node, "name");
    if !identifier(id, 30, |b| b.is_ascii_digit()) || name.is_empty() {
        return None;
    }
    let link = hunt_link(text(node, "url"))?;
    let topics = names(array(&node["topics"]["edges"]).map(|n| &n["node"]));
    let makers = names(array(&node["makers"]));
    let tagline = bounded(text(node, "tagline"), 400);
    let votes = node["votesCount"].as_u64().unwrap_or(0);
    let comments = node["commentsCount"].as_u64().unwrap_or(0);
    let body = format!("{tagline}\n\n{}\n\n{votes} votes · {comments} comments\nFeatured: {}\nTopics: {topics}\nMakers: {makers}\nSubmitted by: {}",
        bounded(text(node,"description"), 18_000), bounded(text(node,"featuredAt"), 64), bounded(text(&node["user"],"name"), 100));
    let mut row = entry(
        id,
        name,
        &format!("{tagline} · {votes} votes"),
        &body,
        &link,
    );
    row["keywords"] = json!(topics);
    let raw_slug = text(node, "slug");
    if slug(raw_slug) {
        row["slug"] = json!(raw_slug);
    }
    if let Some(website) = web_url(text(node, "website")) {
        row["website"] = json!(website);
    }
    Some(row)
}

async fn graphql(
    client: &Client,
    token: &str,
    query: &str,
    variables: Value,
) -> Result<Value, String> {
    let request = client
        .post(net::endpoint(API, "/v2/api/graphql")?)
        .bearer_auth(token)
        .json(&json!({"query":query,"variables":variables}));
    let mut response = net::json(request, 2 * 1024 * 1024).await?;
    if !response["data"].is_object() || array(&response["errors"]).next().is_some() {
        return Err("Product Hunt API did not return the requested data".into());
    }
    let mut data = response["data"].take();
    redact_token(&mut data, token);
    Ok(data)
}

fn redact_token(value: &mut Value, token: &str) {
    if token.is_empty() {
        return;
    }
    match value {
        Value::String(text) if text.contains(token) => *text = text.replace(token, "[redacted]"),
        Value::Array(elements) => elements
            .iter_mut()
            .for_each(|element| redact_token(element, token)),
        Value::Object(fields) => fields
            .values_mut()
            .for_each(|field| redact_token(field, token)),
        _ => {}
    }
}

fn pacific_midnight(now: DateTime<Utc>) -> String {
    let midnight = now
        .with_timezone(&Los_Angeles)
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .expect("midnight");
    Los_Angeles
        .from_local_datetime(&midnight)
        .single()
        .expect("Pacific transitions occur after midnight")
        .with_timezone(&Utc)
        .to_rfc3339()
}

pub async fn load(client: &Client, state: &mut Value) -> Catalog {
    if !state["catalog"].is_array() {
        let token = net::token(text(&state["preferences"], "developerToken"));
        let mut rows = None;
        if !token.is_empty() {
            let requested = graphql(
                client,
                token,
                FEATURED,
                json!({"first":30,"postedAfter":pacific_midnight(Utc::now())}),
            )
            .await;
            if let Ok(data) = requested {
                if data["posts"]["edges"].is_array() {
                    rows = Some(
                        array(&data["posts"]["edges"])
                            .take(MAX_ROWS)
                            .filter_map(|n| post(&n["node"]))
                            .collect(),
                    );
                }
            }
        }
        state["featured"] = json!(rows.is_some());
        if state["preferences"]["verboseLogging"] == true {
            let path = if rows.is_some() {
                "featured API"
            } else {
                "public feed"
            };
            eprintln!("Product Hunt loading {path}");
        }
        let rows: Vec<Value> = match rows {
            Some(rows) => rows,
            None => {
                let url = net::endpoint(SITE, "/feed")?;
                let body = net::bytes(
                    client.get(url).header("Accept", "application/atom+xml"),
                    1024 * 1024,
                )
                .await?;
                parse_feed(
                    std::str::from_utf8(&body).map_err(|_| "Product Hunt feed was not UTF-8")?,
                )?
            }
        };
        state["catalog"] = json!(rows);
    }
    let title = if state["featured"] == true {
        "Today's Featured Products"
    } else {
        "Recent Product Hunt Launches"
    };
    Ok((title, filtered(&state["catalog"], text(state, "query"))))
}

pub async fn enrich(client: &Client, state: &Value, row: &mut Value) {
    let token = net::token(text(&state["preferences"], "developerToken"));
    let slug = text(row, "slug");
    if token.is_empty() || slug.is_empty() {
        return;
    }
    if let Ok(data) = graphql(client, token, DETAIL, json!({"slug":slug})).await {
        if let Some(new) = post(&data["post"]).filter(|new| new["id"] == row["id"]) {
            *row = new;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacific_day_accounts_for_daylight_and_previous_date() {
        for (at, expected) in [
            ("2026-07-04T02:00:00Z", "2026-07-03T07:00:00+00:00"),
            ("2026-12-05T03:00:00Z", "2026-12-04T08:00:00+00:00"),
        ] {
            assert_eq!(pacific_midnight(at.parse().unwrap()), expected);
        }
    }

    #[test]
    fn rejects_dtd_and_offsite_feed_entries() {
        assert!(parse_feed("<!DOCTYPE feed [<!ENTITY x 'hello'>]><feed>&x;</feed>").is_err());
        let xml = r#"<feed xmlns="http://www.w3.org/2005/Atom"><entry><title>Unsafe</title>
            <id>tag:Post/1</id><link rel="alternate" href="https://evil.test/a"/></entry></feed>"#;
        assert!(parse_feed(xml).unwrap().is_empty());
    }

    #[test]
    fn redacts_reflected_bearer_in_nested_result_fields() {
        let mut value = json!({"posts":[{"website":"https://example.com/?value=fixture-secret"}]});
        redact_token(&mut value, "fixture-secret");
        assert!(!value.to_string().contains("fixture-secret"));
    }
}
