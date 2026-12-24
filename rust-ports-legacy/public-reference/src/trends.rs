use crate::{ui, web};
use chrono::DateTime;
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const ORIGIN: &str = "https://trends.google.com";
const HT_NS: &str = "https://trends.google.com/trending/rss";
const MAX_ITEMS: usize = 50;
const MAX_NEWS: usize = 10;

const DAILY_COUNTRIES: &[(&str, &str)] = &[
    ("AR", "Argentina"),
    ("AT", "Austria"),
    ("AU", "Australia"),
    ("BE", "Belgium"),
    ("BR", "Brazil"),
    ("CA", "Canada"),
    ("CL", "Chile"),
    ("CO", "Colombia"),
    ("CZ", "Czech"),
    ("DE", "Germany"),
    ("DK", "Denmark"),
    ("EG", "Egypt"),
    ("FI", "Finland"),
    ("FR", "France"),
    ("GB", "England"),
    ("GR", "Greece"),
    ("HK", "Hong Kong"),
    ("HU", "Hungary"),
    ("IE", "Ireland"),
    ("IN", "India"),
    ("IT", "Italy"),
    ("ID", "Indonesia"),
    ("IL", "Israel"),
    ("JP", "Japan"),
    ("KE", "Kenya"),
    ("KR", "Korea"),
    ("MX", "Mexico"),
    ("MY", "Malaysia"),
    ("NG", "Nigeria"),
    ("NL", "Netherlands"),
    ("NO", "Norway"),
    ("NZ", "New Zealand"),
    ("PH", "Philippines"),
    ("PL", "Poland"),
    ("PT", "Portugal"),
    ("RO", "Romania"),
    ("RU", "Russia"),
    ("SA", "Saudi Arabia"),
    ("SG", "Singapore"),
    ("SE", "Sweden"),
    ("TH", "Thailand"),
    ("TW", "Taiwan"),
    ("CH", "Swiss"),
    ("TR", "Turkey"),
    ("UA", "Ukraine"),
    ("US", "United States"),
    ("VN", "Vietnam"),
    ("ZA", "South Africa"),
];

const REALTIME_COUNTRIES: &[(&str, &str)] = &[
    ("AR", "Argentina"),
    ("AT", "Austria"),
    ("AU", "Australia"),
    ("BE", "Belgium"),
    ("BR", "Brazil"),
    ("CA", "Canada"),
    ("CL", "Chile"),
    ("CO", "Colombia"),
    ("DE", "Germany"),
    ("FR", "France"),
    ("GB", "England"),
    ("IE", "Ireland"),
    ("IN", "India"),
    ("IT", "Italy"),
    ("JP", "Japan"),
    ("MX", "Mexico"),
    ("MY", "Malaysia"),
    ("NL", "Netherlands"),
    ("NO", "Norway"),
    ("NZ", "New Zealand"),
    ("PH", "Philippines"),
    ("PL", "Poland"),
    ("PT", "Portugal"),
    ("RU", "Russia"),
    ("SE", "Sweden"),
    ("CH", "Swiss"),
    ("TR", "Turkey"),
    ("US", "United States"),
    ("VN", "Vietnam"),
];

fn countries_for(command: &str) -> &'static [(&'static str, &'static str)] {
    if command == "realtime" {
        REALTIME_COUNTRIES
    } else {
        DAILY_COUNTRIES
    }
}

fn valid_country(command: &str, code: &str) -> bool {
    countries_for(command).iter().any(|(c, _)| *c == code)
}

fn valid_lang(raw: &str) -> String {
    let trimmed = raw.trim();
    if (2..=8).contains(&trimmed.len())
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        trimmed.to_owned()
    } else {
        "en".to_owned()
    }
}

fn child_text<'a>(node: Node<'a, 'a>, name: &str, ns: Option<&str>) -> String {
    node.children()
        .find(|c| {
            c.is_element()
                && c.tag_name().name() == name
                && match ns {
                    Some(expected) => c.tag_name().namespace() == Some(expected),
                    None => c.tag_name().namespace().is_none(),
                }
        })
        .and_then(|c| c.text())
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

pub fn parse_rss(xml: &str, sort_by_pub_date: bool) -> Result<Vec<Value>, String> {
    let doc = Document::parse_with_options(
        xml,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 4096,
        },
    )
    .map_err(|_| "Google Trends feed returned invalid XML")?;

    let mut items = Vec::new();
    for (idx, item) in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "item")
        .take(MAX_ITEMS)
        .enumerate()
    {
        let title = ui::clean_line(&child_text(item, "title", None), 180);
        if title.is_empty() {
            continue;
        }
        let traffic = ui::clean_line(&child_text(item, "approx_traffic", Some(HT_NS)), 40);
        let pub_date = ui::clean_line(&child_text(item, "pubDate", None), 80);
        let pub_ts = DateTime::parse_from_rfc2822(&pub_date)
            .map(|dt| dt.timestamp())
            .unwrap_or(0);
        let picture_source = ui::clean_line(&child_text(item, "picture_source", Some(HT_NS)), 100);

        let mut news = Vec::new();
        for news_node in item
            .children()
            .filter(|c| {
                c.is_element()
                    && c.tag_name().name() == "news_item"
                    && c.tag_name().namespace() == Some(HT_NS)
            })
            .take(MAX_NEWS)
        {
            let news_title =
                ui::clean_line(&child_text(news_node, "news_item_title", Some(HT_NS)), 240);
            let news_source =
                ui::clean_line(&child_text(news_node, "news_item_source", Some(HT_NS)), 100);
            let news_snippet = ui::clean_line(
                &child_text(news_node, "news_item_snippet", Some(HT_NS)),
                400,
            );
            let news_url = child_text(news_node, "news_item_url", Some(HT_NS));
            let safe_url = web::safe_https_url(&news_url).unwrap_or_default();
            if !news_title.is_empty() {
                news.push(json!({
                    "title": news_title,
                    "source": news_source,
                    "snippet": news_snippet,
                    "url": safe_url,
                }));
            }
        }

        items.push(json!({
            "idx": idx,
            "title": title,
            "traffic": traffic,
            "pubDate": pub_date,
            "pubTs": pub_ts,
            "pictureSource": picture_source,
            "news": news,
        }));
    }

    if sort_by_pub_date {
        items.sort_by(|a, b| {
            let ta = a["pubTs"].as_i64().unwrap_or(0);
            let tb = b["pubTs"].as_i64().unwrap_or(0);
            tb.cmp(&ta)
                .then_with(|| a["idx"].as_u64().cmp(&b["idx"].as_u64()))
        });
    }

    Ok(items)
}

fn explore_url(query: &str, country: &str, lang: &str) -> String {
    format!(
        "https://trends.google.com/trends/explore?q={}&geo={}&hl={}",
        sdk::encode_form_query(query),
        sdk::encode_component(country),
        sdk::encode_component(lang)
    )
}

fn search_url(query: &str, lang: &str) -> String {
    format!(
        "https://www.google.com/search?q={}&hl={}",
        sdk::encode_form_query(query),
        sdk::encode_component(lang)
    )
}

async fn load_feed(command: &str, country: &str, state: &mut Value) -> Result<(), String> {
    if !valid_country(command, country) {
        return Err("Unsupported Google Trends country code".into());
    }
    let cache_key = format!("{command}:{country}");
    if state["cacheKey"].as_str() == Some(cache_key.as_str()) && state["items"].is_array() {
        return Ok(());
    }
    let path = format!("/trending/rss?geo={}", sdk::encode_component(country));
    let url = web::endpoint(ORIGIN, &path)?;
    let xml = web::get_text(
        url,
        "application/rss+xml, application/xml, text/xml",
        web::API_BODY_LIMIT,
    )
    .await?;
    let items = parse_rss(&xml, command == "realtime")?;
    state["cacheKey"] = json!(cache_key);
    state["items"] = json!(items);
    Ok(())
}

fn render_detail(command: &str, state: &mut Value, item: &Value) -> Value {
    let mut view = ui::View::default();
    let country = state["country"].as_str().unwrap_or("US").to_owned();
    let lang = valid_lang(state["preferences"]["lang"].as_str().unwrap_or("en"));
    let title = ui::text(item, "title");
    let traffic = ui::text(item, "traffic");
    let pub_date = ui::text(item, "pubDate");
    let trends_link = explore_url(title, &country, &lang);
    let google_link = search_url(title, &lang);

    let mut md = format!("# {}\n\n", ui::escape_markdown(title));
    if !traffic.is_empty() {
        md.push_str(&format!(
            "**Approx. Search Volume:** {}\n\n",
            ui::escape_markdown(traffic)
        ));
    }
    if !pub_date.is_empty() {
        md.push_str(&format!(
            "**Published:** {}\n\n",
            ui::escape_markdown(pub_date)
        ));
    }
    md.push_str(&format!(
        "**Region:** `{}` · **Mode:** `{}` (public RSS feed)\n\n",
        ui::escape_markdown(&country),
        ui::escape_markdown(command)
    ));

    let news_arr = item["news"].as_array().cloned().unwrap_or_default();
    if !news_arr.is_empty() {
        md.push_str("## Related News\n\n");
        for article in &news_arr {
            let a_title = ui::text(article, "title");
            let a_source = ui::text(article, "source");
            let a_snippet = ui::text(article, "snippet");
            let a_url = ui::text(article, "url");
            md.push_str(&format!("- **{}**", ui::escape_markdown(a_title)));
            if !a_source.is_empty() {
                md.push_str(&format!(" — {}", ui::escape_markdown(a_source)));
            }
            if !a_url.is_empty() {
                md.push_str(&format!("\n  <{a_url}>"));
            }
            if !a_snippet.is_empty() {
                md.push_str(&format!("\n  {}", ui::escape_markdown(a_snippet)));
            }
            md.push('\n');
        }
    }

    let back = view.action("Back to Trends", "back", Value::Null);
    let mut action_ids = Vec::new();
    action_ids.push(view.action("Open in Google Trends", "open", trends_link.as_str()));
    action_ids.push(view.action("Search on Google", "open", google_link.as_str()));
    if let Some(first_news) = news_arr.first() {
        let first_url = ui::text(first_news, "url");
        if !first_url.is_empty() {
            action_ids.push(view.action("Open Top News Article", "open", first_url));
        }
    }
    action_ids.push(view.action("Copy Query", "copy", title));
    action_ids.push(view.action("Copy Google Trends URL", "copy", trends_link.as_str()));
    action_ids.push(back.clone());

    view.finish(
        state,
        title,
        ui::node(
            "Detail",
            json!({
                "markdown": md,
                "backActionId": back,
                "actionIds": action_ids,
            }),
            vec![],
        ),
    )
}

fn render_list(command: &str, state: &mut Value, error: Option<&str>) -> Value {
    let mut view = ui::View::default();
    let country = state["country"].as_str().unwrap_or("US").to_owned();
    let lang = valid_lang(state["preferences"]["lang"].as_str().unwrap_or("en"));
    let query = ui::text(state, "query").trim().to_lowercase();

    let dropdown = view.dropdown(
        "Select Country",
        &country,
        "country",
        countries_for(command).iter().copied(),
    );
    let refresh = view.action("Refresh", "refresh", Value::Null);

    let mut rows = Vec::new();
    for (idx, item) in state["items"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        let title = ui::text(item, "title");
        let traffic = ui::text(item, "traffic");
        let pub_date = ui::text(item, "pubDate");
        let news = item["news"].as_array();
        let top_news_title = news
            .and_then(|arr| arr.first())
            .map(|n| ui::text(n, "title"))
            .unwrap_or_default();
        let top_news_source = news
            .and_then(|arr| arr.first())
            .map(|n| ui::text(n, "source"))
            .unwrap_or_default();
        let top_news_url = news
            .and_then(|arr| arr.first())
            .map(|n| ui::text(n, "url"))
            .unwrap_or_default();

        if !query.is_empty()
            && !title.to_lowercase().contains(&query)
            && !top_news_title.to_lowercase().contains(&query)
            && !top_news_source.to_lowercase().contains(&query)
        {
            continue;
        }

        let subtitle = if !top_news_title.is_empty() && !top_news_source.is_empty() {
            format!("{top_news_source}: {top_news_title}")
        } else {
            top_news_title.to_owned()
        };
        let short_date = pub_date
            .split(',')
            .nth(1)
            .map(str::trim)
            .unwrap_or(pub_date);
        let accessory = match (traffic.is_empty(), short_date.is_empty()) {
            (false, false) => format!("{traffic} · {short_date}"),
            (false, true) => traffic.to_owned(),
            (true, false) => short_date.to_owned(),
            (true, true) => String::new(),
        };

        let trends_link = explore_url(title, &country, &lang);
        let google_link = search_url(title, &lang);
        let mut ids = Vec::new();
        ids.push(view.action("View Trend & News", "detail", item.clone()));
        ids.push(view.action("Open in Google Trends", "open", trends_link.as_str()));
        ids.push(view.action("Search on Google", "open", google_link.as_str()));
        if !top_news_url.is_empty() {
            ids.push(view.action("Open Top News Article", "open", top_news_url));
        }
        ids.push(view.action("Copy Query", "copy", title));
        ids.push(view.action("Copy Google Trends URL", "copy", trends_link.as_str()));
        ids.push(refresh.clone());

        rows.push(ui::list_item(
            &format!("gt-{idx}"),
            title,
            &subtitle,
            (!accessory.is_empty()).then_some(accessory.as_str()),
            ids,
        ));
    }

    if rows.is_empty() {
        let title = error.unwrap_or("No trending searches found");
        let desc = if error.is_some() {
            "Use Refresh to retry loading Google Trends RSS."
        } else {
            "Try another search filter or country."
        };
        rows.push(ui::empty("List.EmptyView", title, desc, &[refresh.clone()]));
    }

    let list_title = if command == "realtime" {
        "Google Trends — Realtime"
    } else {
        "Google Trends — Daily"
    };
    let mut props = json!({
        "__hasServerSearch": true,
        "filtering": false,
        "searchText": state["query"],
        "searchBarPlaceholder": "Filter trending searches...",
        "searchBarAccessory": dropdown,
        "actionIds": [refresh],
    });
    if let Some(err) = error {
        props["error"] = json!(err);
    }
    view.finish(state, list_title, ui::node("List", props, rows))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:dispose-session" => {
            *state = Value::Null;
            return Ok(sdk::unchanged());
        }
        "extension:run-command" => {
            let pref_country = payload["preferences"]["country"]
                .as_str()
                .filter(|c| valid_country(command, c))
                .unwrap_or("US");
            *state = json!({
                "country": pref_country,
                "query": payload["searchText"].as_str().unwrap_or(""),
                "preferences": payload["preferences"].clone(),
            });
        }
        "extension:search-text-changed" => {
            let query = payload["searchText"].as_str().ok_or("Missing searchText")?;
            if query.len() > 512 {
                return Err("Search text exceeds 512 bytes".into());
            }
            state["query"] = json!(query);
        }
        "extension:refresh-session" => {
            state["cacheKey"] = Value::Null;
        }
        "extension:load-more" => return Ok(sdk::unchanged()),
        "extension:invoke-action" => {
            let action_id = payload["actionId"].as_str().ok_or("Missing actionId")?;
            let route = state["actions"]
                .get(action_id)
                .cloned()
                .ok_or("Action is no longer available")?;
            match ui::text(&route, "verb") {
                "open" => return ui::open_url(ctx, ui::text(&route, "data")).await,
                "copy" => {
                    return ui::copy_text(ctx, ui::text(&route, "data"), "Copied to clipboard")
                        .await;
                }
                "detail" => {
                    let item = route["data"].clone();
                    return Ok(render_detail(command, state, &item));
                }
                "back" => {
                    return Ok(render_list(command, state, None));
                }
                "country" => {
                    let selected = payload["formValues"]["value"]
                        .as_str()
                        .ok_or("Missing country selection")?;
                    if !valid_country(command, selected) {
                        return Err("Unsupported country selection".into());
                    }
                    state["country"] = json!(selected);
                    state["cacheKey"] = Value::Null;
                }
                "refresh" => {
                    state["cacheKey"] = Value::Null;
                }
                _ => return Err("Unknown Google Trends action".into()),
            }
        }
        _ => return Err("Unsupported Google Trends operation".into()),
    }

    if payload["preferences"].is_object() {
        state["preferences"] = payload["preferences"].clone();
    }

    let country = state["country"].as_str().unwrap_or("US").to_owned();
    let error = load_feed(command, &country, state).await.err();
    Ok(render_list(command, state, error.as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_countries_and_languages() {
        assert!(valid_country("daily", "US"));
        assert!(valid_country("daily", "KE"));
        assert!(!valid_country("realtime", "KE"));
        assert!(valid_country("realtime", "JP"));
        assert!(!valid_country("daily", "XX"));
        assert_eq!(valid_lang("zh-CN"), "zh-CN");
        assert_eq!(valid_lang("bad/lang"), "en");
    }

    #[test]
    fn parses_rss_and_sorts_realtime_by_pubdate() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss xmlns:ht="https://trends.google.com/trending/rss" version="2.0">
  <channel>
    <title>Daily Search Trends</title>
    <item>
      <title>Older Topic</title>
      <ht:approx_traffic>500+</ht:approx_traffic>
      <pubDate>Sun, 6 Dec 2026 06:00:00 -0800</pubDate>
      <ht:news_item>
        <ht:news_item_title>First Headline</ht:news_item_title>
        <ht:news_item_url>https://example.com/1</ht:news_item_url>
        <ht:news_item_source>Example News</ht:news_item_source>
      </ht:news_item>
    </item>
    <item>
      <title>Newer Topic</title>
      <ht:approx_traffic>2000+</ht:approx_traffic>
      <pubDate>Sun, 6 Dec 2026 09:00:00 -0800</pubDate>
      <ht:news_item>
        <ht:news_item_title>Unsafe URL Item</ht:news_item_title>
        <ht:news_item_url>http://insecure.example.com/2</ht:news_item_url>
        <ht:news_item_source>Insecure</ht:news_item_source>
      </ht:news_item>
    </item>
  </channel>
</rss>"#;
        let daily = parse_rss(xml, false).unwrap();
        assert_eq!(daily.len(), 2);
        assert_eq!(daily[0]["title"], "Older Topic");
        assert_eq!(daily[0]["news"][0]["url"], "https://example.com/1");
        assert_eq!(daily[1]["news"][0]["url"], "");

        let realtime = parse_rss(xml, true).unwrap();
        assert_eq!(realtime[0]["title"], "Newer Topic");
        assert_eq!(realtime[1]["title"], "Older Topic");
    }

    #[test]
    fn rejects_dtd_xml() {
        let evil = r#"<?xml version="1.0"?><!DOCTYPE foo [<!ENTITY xxe "bad">]><rss><channel></channel></rss>"#;
        assert!(parse_rss(evil, false).is_err());
    }
}
