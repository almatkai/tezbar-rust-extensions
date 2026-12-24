use crate::{ui, web, REFRESH, RUN, SEARCH};
use chrono::{DateTime, Utc};
use pulldown_cmark::{Event, Options, Parser, Tag};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tokio::sync::Mutex;
use url::Url;

const TITLE: &str = "Search Question";
const STORE: &str = "stack-exchange";
const API: &str = "https://api.stackexchange.com";
const BODY_FILTER: &str = "!20aKG._8Oscv*6dgw1i0Q";
const MAX_SITES: usize = 600;
const SITE_TTL: u64 = 30 * 24 * 3600;

#[derive(Clone, Deserialize, Serialize)]
struct Site {
    api_site_parameter: String,
    name: String,
    site_url: String,
}

#[derive(Deserialize)]
struct Question {
    question_id: u64,
    title: String,
    link: String,
    #[serde(default)]
    tags: Vec<String>,
    answer_count: u64,
    view_count: u64,
}

#[derive(Default)]
pub struct Service {
    catalog: Mutex<Option<Arc<Vec<Site>>>>,
    backoff: Mutex<Option<Instant>>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn default_site() -> Site {
    Site {
        api_site_parameter: "stackoverflow".into(),
        name: "Stack Overflow".into(),
        site_url: "https://stackoverflow.com".into(),
    }
}

fn valid_site(site: &Site) -> bool {
    let key = &site.api_site_parameter;
    if key.is_empty()
        || key.len() > 100
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.".contains(&b))
        || site.name.is_empty()
        || site.name.len() > 180
        || site.name.chars().any(char::is_control)
    {
        return false;
    }
    let Some(url) = ui::safe_url(&site.site_url) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default();
    url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && (host.ends_with(".stackexchange.com")
            || host.ends_with(".stackoverflow.com")
            || matches!(
                host,
                "stackoverflow.com"
                    | "stackexchange.com"
                    | "superuser.com"
                    | "serverfault.com"
                    | "askubuntu.com"
                    | "stackapps.com"
                    | "mathoverflow.net"
            ))
}

fn decode(text: &str) -> String {
    let mut result = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        result.push_str(before);
        let entity = ui::truncate(after, 12).split_once(';');
        let decoded = entity.and_then(|(code, _)| match code {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => {
                let number = code.strip_prefix('#')?;
                let scalar = if let Some(hex) = number.strip_prefix(['x', 'X']) {
                    u32::from_str_radix(hex, 16).ok()?
                } else {
                    number.parse().ok()?
                };
                char::from_u32(scalar).filter(|ch| !ch.is_control())
            }
        });
        if let (Some(decoded), Some((code, _))) = (decoded, entity) {
            result.push(decoded);
            rest = &after[code.len() + 1..];
        } else {
            result.push('&');
            rest = after;
        }
    }
    result.push_str(rest);
    result
}

fn query_parts(query: &str) -> (String, String) {
    let mut terms = Vec::new();
    let mut tags = Vec::new();
    for token in query.split_whitespace() {
        if let Some(tag) = token.strip_prefix('.') {
            if !tag.is_empty() && tag.len() <= 35 && !tag.contains(';') && tags.len() < 10 {
                tags.push(tag);
            }
        } else {
            terms.push(token);
        }
    }
    (terms.join(" "), tags.join(";"))
}

fn safe_site_link(base: &str, target: &str) -> Option<Url> {
    let base = ui::safe_url(base)?;
    let target = ui::safe_url(target)?;
    (base.origin() == target.origin()).then_some(target)
}

impl Service {
    async fn api(
        &self,
        path: &str,
        parameters: &[(&str, &str)],
        budget: usize,
    ) -> Result<Value, String> {
        let mut backoff = self.backoff.lock().await;
        if backoff.is_some_and(|until| until > Instant::now()) {
            return Err("Stack Exchange requested a pause. Try again later.".into());
        }
        let mut url = web::endpoint(API, path)?;
        url.query_pairs_mut()
            .extend_pairs(parameters.iter().copied());
        let response = web::get(url, budget).await?;
        if response["quota_remaining"].as_u64() == Some(0) {
            *backoff = Some(Instant::now() + Duration::from_secs(86_400 - now() % 86_400));
        } else if let Some(seconds) = response["backoff"].as_u64().filter(|delay| *delay > 0) {
            *backoff = Some(Instant::now() + Duration::from_secs(seconds.min(86_400)));
        }
        if !response["items"].is_array() {
            return Err("Stack Exchange returned an invalid result".into());
        }
        Ok(response)
    }

    async fn fetch_sites(&self) -> Result<Vec<Site>, String> {
        let mut sites = Vec::new();
        let mut seen = HashSet::new();
        for page in 1..=6 {
            let response = self
                .api(
                    "/2.3/sites",
                    &[("pagesize", "100"), ("page", &page.to_string())],
                    768 * 1024,
                )
                .await?;
            let items = response["items"].as_array().unwrap();
            sites.extend(items.iter().take(100).filter_map(|item| {
                if item["site_type"] == "meta_site" {
                    return None;
                }
                let mut site: Site = serde_json::from_value(item.clone()).ok()?;
                site.name = decode(&site.name);
                (valid_site(&site) && seen.insert(site.api_site_parameter.clone())).then_some(site)
            }));
            if response["has_more"] != true {
                break;
            }
        }
        if sites.is_empty() {
            return Err("Stack Exchange did not return any public sites".into());
        }
        if !seen.contains("stackoverflow") {
            sites.insert(0, default_site());
            sites.truncate(MAX_SITES);
        }
        Ok(sites)
    }

    async fn sites(
        &self,
        ctx: &ExtensionContext,
        refresh: bool,
    ) -> (Arc<Vec<Site>>, Option<String>) {
        let mut catalog = self.catalog.lock().await;
        if let Some(cached) = &*catalog {
            if !refresh {
                return (cached.clone(), None);
            }
        }
        let store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        let cached: Vec<Site> = store["sites"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_SITES)
            .filter_map(|item| serde_json::from_value(item.clone()).ok())
            .filter(valid_site)
            .collect();
        let fresh = !cached.is_empty()
            && store["siteStamp"]
                .as_u64()
                .is_some_and(|stamp| stamp <= now() && now() - stamp < SITE_TTL);
        let (sites, status) = if fresh && !refresh {
            (cached, None)
        } else {
            match self.fetch_sites().await {
                Ok(sites) => {
                    let saved = json!(sites);
                    let result = sdk::update_store(ctx, STORE, move |data| {
                        data["sites"] = saved;
                        data["siteStamp"] = json!(now());
                        Ok(())
                    })
                    .await;
                    (
                        sites,
                        result
                            .err()
                            .map(|_| "Could not save the site catalog".into()),
                    )
                }
                Err(error) => {
                    let fallback = if cached.is_empty() {
                        vec![default_site()]
                    } else {
                        cached
                    };
                    (fallback, Some(error))
                }
            }
        };
        let sites = Arc::new(sites);
        *catalog = Some(sites.clone());
        (sites, status)
    }

    async fn search(&self, site: &Site, query: &str) -> CoreResult {
        let (terms, tags) = query_parts(query);
        if terms.is_empty() && tags.is_empty() {
            return Ok(json!([]));
        }
        let response = self
            .api(
                "/2.3/search/advanced",
                &[
                    ("site", &site.api_site_parameter),
                    ("page", "1"),
                    ("pagesize", "20"),
                    ("order", "desc"),
                    ("sort", "relevance"),
                    ("q", &terms),
                    ("tagged", &tags),
                ],
                384 * 1024,
            )
            .await?;
        let mut seen = HashSet::new();
        let mut questions: Vec<_> = response["items"]
            .as_array()
            .unwrap()
            .iter()
            .take(20)
            .filter_map(|record| {
                let mut question: Question = serde_json::from_value(record.clone()).ok()?;
                if question.question_id == 0 || !seen.insert(question.question_id) {
                    return None;
                }
                let url = safe_site_link(&site.site_url, &question.link)?;
                question.link = url.into();
                Some(question)
            })
            .collect();
        questions.sort_by_key(|question| {
            (
                std::cmp::Reverse(question.answer_count),
                std::cmp::Reverse(question.view_count),
            )
        });
        Ok(Value::Array(questions.iter().map(|question| json!({
            "id":question.question_id,
            "title":plain_label(&decode(&question.title), 240),
            "url":question.link,
            "tags":question.tags.iter().take(8).map(|tag| plain_label(&decode(tag), 40)).collect::<Vec<_>>(),
            "answers":question.answer_count,
        })).collect()))
    }

    pub async fn handle(
        &self,
        ctx: &ExtensionContext,
        operation: &str,
        payload: &Value,
        state: &mut Value,
        action: &str,
        data: &Value,
    ) -> CoreResult {
        match action {
            "copy" => return ui::link_effect(ctx, action, data).await,
            "open" => {
                ui::link_effect(ctx, action, data).await?;
                remember_visit(ctx, data).await?;
                if state["detail"].is_object() {
                    return Ok(sdk::unchanged());
                }
            }
            "back" => state["detail"] = Value::Null,
            "back-question" => {
                state["detail"]["showAnswers"] = json!(false);
                return Ok(render_detail(state));
            }
            "answers" => return Ok(self.read_answers(state).await),
            "" | "select" | "read" => {}
            _ => return Err("Unknown Stack Exchange action".into()),
        }
        if operation == SEARCH && state["detail"].is_object() {
            state["query"] = state["parentQuery"].clone();
            return Ok(sdk::unchanged());
        }
        if operation == REFRESH && state["detail"].is_object() {
            return Ok(render_detail(state));
        }
        let (sites, catalog_warning) = self.sites(ctx, operation == REFRESH).await;
        if operation == RUN {
            let store = sdk::read_store(ctx, STORE).await?;
            state["site"] = store["selectedSite"].clone();
            state["results"] = json!([]);
        }
        if action == "select" {
            let key = ui::text(&payload["formValues"], "value");
            if !sites.iter().any(|site| site.api_site_parameter == key) {
                return Err("Unknown Stack Exchange site".into());
            }
            let selected = key.to_owned();
            sdk::update_store(ctx, STORE, move |store| {
                store["selectedSite"] = json!(selected);
                Ok(())
            })
            .await?;
            state["site"] = json!(key);
        }
        let fallback = default_site();
        let site_key = ui::text(state, "site");
        let site = sites
            .iter()
            .find(|site| site.api_site_parameter == site_key)
            .unwrap_or(&fallback);
        if action == "read" {
            return self.read_question(ctx, state, site, data).await;
        }
        let query = ui::text(state, "query").trim().to_owned();
        let mut search_error = None;
        if action == "select" || operation == SEARCH || operation == REFRESH {
            if query.is_empty() {
                state["results"] = json!([]);
                state["searchKey"] = Value::Null;
            } else {
                let key = json!([site.api_site_parameter, query]);
                if operation == REFRESH || state["searchKey"] != key {
                    match self.search(site, &query).await {
                        Ok(results) => {
                            state["results"] = results;
                            state["searchKey"] = key;
                        }
                        Err(error) => {
                            state["results"] = json!([]);
                            state["searchKey"] = Value::Null;
                            search_error = Some(error);
                        }
                    }
                }
            }
        }
        let store = sdk::read_store(ctx, STORE).await?;
        let mut reply = render_list(
            state,
            site,
            &sites,
            &store["visited"],
            search_error.as_deref(),
        );
        if let Some(error) = catalog_warning {
            ui::toast(&mut reply, "failure", "Could Not Refresh Sites", &error);
        }
        Ok(reply)
    }

    async fn read_question(
        &self,
        ctx: &ExtensionContext,
        state: &mut Value,
        site: &Site,
        data: &Value,
    ) -> CoreResult {
        let id = data["id"].as_u64().ok_or("Invalid question ID")?;
        let path = format!("/2.3/questions/{id}");
        let response = self
            .api(
                &path,
                &[("site", &site.api_site_parameter), ("filter", BODY_FILTER)],
                384 * 1024,
            )
            .await?;
        let question = &response["items"][0];
        if question["question_id"].as_u64() != Some(id) || !question["body_markdown"].is_string() {
            return Err("Question details are unavailable".into());
        }
        let url = ui::text(data, "url");
        let source = attribution(&site.site_url, question, url);
        let body = clean_markdown(ui::text(question, "body_markdown"), 20_000);
        let date = question["last_activity_date"]
            .as_i64()
            .and_then(DateTime::<Utc>::from_timestamp_secs)
            .map(|value| value.format("%A, %B %e, %Y").to_string())
            .unwrap_or_default();
        remember_visit(ctx, &data["url"]).await?;
        state["parentQuery"] = state["query"].clone();
        state["detail"] = json!({
            "id":id,"url":url,"title":data["title"],"body":format!("{body}\n\n{source}"),
            "site":site.api_site_parameter,"siteUrl":site.site_url,"tags":data["tags"],
            "owner":plain_label(&decode(ui::text(&question["owner"], "display_name")), 100),
            "ownerUrl":safe_site_link(&site.site_url, ui::text(&question["owner"], "link")).map(|url| url.to_string()),
            "views":question["view_count"],"answers":question["answer_count"],
            "score":question["score"],"activity":date
        });
        Ok(render_detail(state))
    }

    async fn read_answers(&self, state: &mut Value) -> Value {
        let detail = &state["detail"];
        let Some(id) = detail["id"].as_u64() else {
            return sdk::unchanged();
        };
        if detail["cachedAnswers"].is_string() {
            state["detail"]["showAnswers"] = json!(true);
            return render_detail(state);
        }
        let path = format!("/2.3/questions/{id}/answers");
        let result = self
            .api(
                &path,
                &[
                    ("site", ui::text(detail, "site")),
                    ("filter", BODY_FILTER),
                    ("pagesize", "5"),
                    ("order", "desc"),
                    ("sort", "votes"),
                ],
                640 * 1024,
            )
            .await;
        match result {
            Ok(response) => {
                let mut answers = String::new();
                for answer in response["items"].as_array().unwrap().iter().take(5) {
                    let (Some(answer_id), Some(body)) = (
                        answer["answer_id"].as_u64(),
                        answer["body_markdown"].as_str(),
                    ) else {
                        continue;
                    };
                    if answer["question_id"].as_u64() != Some(id) {
                        continue;
                    }
                    let score = answer["score"].as_i64().unwrap_or_default();
                    let label = if answer["is_accepted"] == true {
                        "Accepted answer"
                    } else {
                        "Answer"
                    };
                    let site_url = ui::text(detail, "siteUrl");
                    let link = format!("{}/a/{answer_id}", site_url.trim_end_matches('/'));
                    let credit = attribution(site_url, answer, &link);
                    let body = clean_markdown(body, 9_000);
                    answers.push_str(&format!(
                        "## {label} · {score} votes\n\n{body}\n\n{credit}\n\n---\n\n"
                    ));
                }
                if answers.is_empty() {
                    answers = "No answers were returned.".into();
                } else if response["has_more"] == true {
                    answers.push_str("Open this question in your browser to see more answers.");
                }
                state["detail"]["cachedAnswers"] = json!(answers);
                state["detail"]["showAnswers"] = json!(true);
                render_detail(state)
            }
            Err(error) => {
                let mut reply = sdk::unchanged();
                ui::toast(&mut reply, "failure", "Could Not Load Answers", &error);
                reply
            }
        }
    }
}

async fn remember_visit(ctx: &ExtensionContext, data: &Value) -> CoreResult {
    let url = data.as_str().ok_or("Missing question URL")?.to_owned();
    sdk::update_store(ctx, STORE, move |store| {
        let mut urls = store["visited"]
            .as_array()
            .into_iter()
            .flatten()
            .take(250)
            .filter_map(Value::as_str)
            .filter(|item| *item != url)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        urls.insert(0, url);
        urls.truncate(250);
        store["visited"] = json!(urls);
        Ok(())
    })
    .await
}

fn plain_label(text: &str, max: usize) -> String {
    ui::truncate(&text.split_whitespace().collect::<Vec<_>>().join(" "), max).to_owned()
}

fn markdown_label(text: &str) -> String {
    let mut result = String::new();
    for ch in text.chars() {
        if ch.is_ascii_punctuation() {
            result.push('\\');
        }
        result.push(ch);
    }
    result
}

fn clean_markdown(raw: &str, limit: usize) -> String {
    // Stack's safe filter HTML-encodes Markdown. Restore its code and syntax first.
    let decoded = decode(ui::truncate(raw, limit));
    let mut result = String::new();
    let mut copied = 0;
    // Keep code, ordinary links and formatting. Drop raw HTML and inline images before
    // the UI receives the Markdown, so displaying a post never loads its image URLs.
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_FOOTNOTES;
    for (event, range) in Parser::new_ext(&decoded, options).into_offset_iter() {
        let replacement = match event {
            Event::Start(Tag::Image { .. }) => "[image omitted]",
            Event::Html(_) | Event::InlineHtml(_) => "",
            _ => continue,
        };
        if range.start < copied {
            continue;
        }
        result.push_str(&decoded[copied..range.start]);
        result.push_str(replacement);
        copied = range.end;
    }
    result.push_str(&decoded[copied..]);
    if raw.len() > limit {
        result.push_str("\n\n[Preview shortened. Open the original to read more.]");
    }
    result
}

fn attribution(site: &str, post: &Value, source: &str) -> String {
    let owner = markdown_label(&plain_label(
        &decode(ui::text(&post["owner"], "display_name")),
        100,
    ));
    let owner = if owner.is_empty() {
        "Stack Exchange contributor".into()
    } else {
        owner
    };
    let owner = safe_site_link(site, ui::text(&post["owner"], "link"))
        .map(|url| format!("[{owner}](<{url}>)"))
        .unwrap_or(owner);
    let license = markdown_label(&plain_label(ui::text(post, "content_license"), 40));
    format!(
        "By {owner} · [Original post](<{source}>){}",
        if license.is_empty() {
            String::new()
        } else {
            format!(" · {license}")
        }
    )
}

fn render_list(
    state: &mut Value,
    site: &Site,
    sites: &[Site],
    visited: &Value,
    error: Option<&str>,
) -> Value {
    let mut view = ui::View::default();
    let mut props = ui::search_props("Search questions with keywords or .tags…", &state["query"]);
    props["searchBarAccessory"] = view.dropdown(
        "Select Collection",
        &site.api_site_parameter,
        sites
            .iter()
            .map(|site| (site.api_site_parameter.as_str(), site.name.as_str())),
    );
    let visited: HashSet<_> = visited
        .as_array()
        .into_iter()
        .flatten()
        .take(250)
        .filter_map(Value::as_str)
        .collect();
    let rows: Vec<_> = state["results"]
        .as_array()
        .into_iter()
        .flatten()
        .take(20)
        .map(|question| {
            let url = ui::text(question, "url");
            let mut actions = vec![view.action("Read Question", "read", question.clone())];
            actions.extend(view.link_actions(url));
            let mut title = ui::text(question, "title").to_owned();
            if visited.contains(url) {
                title.push_str(" (visited)");
            }
            let tags = question["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            let mut row = ui::row(&question["id"].to_string(), &title, &tags, actions);
            let answers = question["answers"].as_u64().unwrap_or_default();
            row["props"]["accessories"] = json!([{"text":format!("{answers} Answers")}]);
            row
        })
        .collect();
    let children = if let Some(error) = error {
        vec![ui::empty("Search Failed", error)]
    } else if rows.is_empty() && ui::text(state, "query").trim().is_empty() {
        vec![ui::empty(
            "Search Stack Exchange",
            "Type a question or add a tag such as .python.",
        )]
    } else if rows.is_empty() {
        vec![ui::empty(
            "No Questions Found",
            "Try other keywords or select a different site.",
        )]
    } else {
        vec![ui::section("Search Results", rows)]
    };
    view.finish(state, TITLE, ui::node("List", props, children))
}

fn render_detail(state: &mut Value) -> Value {
    let detail = &state["detail"];
    let title = ui::text(detail, "title").to_owned();
    let url = ui::text(detail, "url");
    let mut view = ui::View::default();
    let show_answers = detail["showAnswers"] == true;
    let back_to_question =
        show_answers.then(|| view.action("Back to Question", "back-question", Value::Null));
    if !show_answers && detail["answers"].as_u64().unwrap_or_default() > 0 {
        view.action("Read Answers", "answers", Value::Null);
    }
    view.link_actions(url);
    let back_to_results = view.action("Back to Results", "back", Value::Null);
    let owner = ui::text(detail, "owner");
    let owner_link = ui::text(detail, "ownerUrl");
    let owner = if owner_link.is_empty() {
        metadata_label("Owner", owner)
    } else {
        ui::node(
            "Detail.Metadata.Link",
            json!({"title":"Owner","text":owner,"target":owner_link}),
            vec![],
        )
    };
    let tags = detail["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|tag| ui::node("Detail.Metadata.TagList.Item", json!({"text":tag}), vec![]))
        .collect();
    let metadata = ui::node(
        "Detail.Metadata",
        json!({}),
        vec![
            owner,
            metadata_label(
                "View Count / Answer Count",
                &format!("{} / {}", detail["views"], detail["answers"]),
            ),
            metadata_label("Last Activity On (UTC)", ui::text(detail, "activity")),
            ui::node("Detail.Metadata.TagList", json!({"title":"Tags"}), tags),
            metadata_label("Question Score", &detail["score"].to_string()),
        ],
    );
    let body = ui::text(
        detail,
        if show_answers {
            "cachedAnswers"
        } else {
            "body"
        },
    );
    let markdown = format!("# {}\n\n{body}", markdown_label(&title));
    let root = ui::node(
        "Detail",
        json!({"navigationTitle":title,"markdown":markdown,"backActionId":back_to_question.unwrap_or(back_to_results)}),
        vec![metadata],
    );
    view.finish(state, &title, root)
}

fn metadata_label(title: &str, text: &str) -> Value {
    ui::node(
        "Detail.Metadata.Label",
        json!({"title":title,"text":text}),
        vec![],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_code_without_loading_images_or_html() {
        let raw = "Use &#39; &amp;\n\n```cpp\nif (a &lt; b) { f(); }\n```\n\n![alt][img]\n\n[img]: https://example.com/img.png\n\n&lt;img src=x&gt;";
        let clean = clean_markdown(raw, 1024);
        assert!(clean.contains("Use ' &"));
        assert!(clean.contains("if (a < b)"));
        assert!(clean.contains("[image omitted]"));
        assert!(!clean.contains("![alt]"));
        assert!(!clean.contains("<img"));
    }

    #[test]
    fn splits_terms_and_dot_tags() {
        assert_eq!(
            query_parts("  parser & lexer .rust .c++ . "),
            ("parser & lexer".into(), "rust;c++".into())
        );
        assert_eq!(query_parts(".a;b"), ("".into(), "".into()));
    }
}
