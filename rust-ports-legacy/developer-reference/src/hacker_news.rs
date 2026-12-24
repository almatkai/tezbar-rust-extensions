use crate::*;
use roxmltree::Document;
use std::time::{SystemTime, UNIX_EPOCH};

const STORE: &str = "hacker-news";
const TOPICS: &[(&str, &str)] = &[
    ("active", "Active"),
    ("ask", "Ask HN"),
    ("best", "Best"),
    ("bestcomments", "Best Comments"),
    ("classic", "Classic"),
    ("frontpage", "Front Page"),
    ("invited", "Invited"),
    ("jobs", "Jobs"),
    ("launches", "Launches"),
    ("newcomments", "New Comments"),
    ("newest", "Newest"),
    ("polls", "Polls"),
    ("pool", "Pool"),
    ("show", "Show HN"),
    ("whoishiring", "Who Is Hiring"),
];

fn valid(topic: &str) -> bool {
    TOPICS.iter().any(|&(value, _)| value == topic)
}

fn number_after<'a>(text: &'a str, marker: &str) -> &'a str {
    text.rsplit_once(marker).map_or("", |(_, tail)| {
        let digits = tail.trim_start();
        &digits[..digits.bytes().take_while(u8::is_ascii_digit).count()]
    })
}

fn parse_stories(xml: &str) -> CoreResult {
    let doc = Document::parse(xml).map_err(|_| "Invalid Hacker News RSS")?;
    let channel = doc
        .root_element()
        .children()
        .find(|tag| tag.has_tag_name("channel"))
        .ok_or("Hacker News RSS has no channel")?;
    let mut stories = Vec::new();
    for item in channel
        .children()
        .filter(|tag| tag.has_tag_name("item"))
        .take(30)
    {
        let field = |name: &str| {
            item.children()
                .find(|tag| tag.is_element() && tag.tag_name().name() == name)
                .and_then(|tag| tag.text())
                .unwrap_or("")
                .trim()
        };
        let title = field("title");
        let article = web_link(field("link"));
        let comments = web_link(field("comments")).or_else(|| web_link(field("guid")));
        if title.is_empty() || (article.is_none() && comments.is_none()) {
            continue;
        }
        let content = field("description");
        stories.push(json!({
            "title": title,
            "link": article.as_ref().or(comments.as_ref()).map(Url::as_str),
            "comments": comments.as_ref().map(Url::as_str),
            "author":field("creator"),
            "points": number_after(content, "Points:"),
            "commentCount": number_after(content, "# Comments:"),
        }));
    }
    Ok(json!(stories))
}

pub async fn handle(
    ctx: &ExtensionContext,
    state: &mut Value,
    action: &str,
    selected: &str,
) -> CoreResult {
    let topic = match action {
        RUN => {
            let store = sdk::read_store(ctx, STORE).await?;
            store["topic"]
                .as_str()
                .filter(|v| valid(v))
                .unwrap_or("frontpage")
                .to_owned()
        }
        SEARCH | "reload" => text(state, "topic").to_owned(),
        "dropdown" if valid(selected) => selected.to_owned(),
        _ => return Err("Invalid Hacker News action or feed".into()),
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    if state["feeds"][&topic]["fetched"]
        .as_u64()
        .is_none_or(|then| now.saturating_sub(then) >= 300)
        || action == "reload"
    {
        let mut url = web::endpoint("TEZBAR_HN_FIXTURE_ORIGIN", "https://hnrss.org/", &topic)?;
        url.query_pairs_mut().append_pair("count", "30");
        let xml = match web::get(url.clone(), Some("application/rss+xml")).await {
            Ok(xml) => xml,
            Err(error) => {
                url.set_query(None);
                web::get(url, Some("application/rss+xml"))
                    .await
                    .map_err(|_| error)?
            }
        };
        state["feeds"][&topic] = json!({"fetched":now,"stories":parse_stories(&xml)?});
    }
    if action == "dropdown" {
        let topic = topic.clone();
        sdk::update_store(ctx, STORE, move |store| {
            store["topic"] = json!(topic);
            Ok(())
        })
        .await?;
    }
    state["topic"] = json!(topic);
    let mut view = View::default();
    let dropdown = view.dropdown("Select Page", &topic, TOPICS);
    let refresh = view.action("Refresh Feed", "reload", Value::Null);
    let mut rows = Vec::new();
    let prefix = match topic.as_str() {
        "ask" => "Ask HN: ",
        "show" => "Show HN: ",
        "polls" => "Poll: ",
        _ => "",
    };
    for (index, item) in values(&state["feeds"][&topic]["stories"]).enumerate() {
        let title = text(item, "title");
        let title = title.strip_prefix(prefix).unwrap_or(title);
        let author = text(item, "author");
        let link = text(item, "link");
        let domain = web_link(link)
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_default();
        if !matches_query(&format!("{title} {author} {domain}"), text(state, "query")) {
            continue;
        }
        let mut actions = vec![view.action("Open in Browser", "open", link)];
        let comments = text(item, "comments");
        if !comments.is_empty() {
            actions.push(view.action("Open Comments in Browser", "open", comments));
        }
        actions.push(view.action("Copy Link", "copy", link));
        actions.push(refresh.clone());
        let mut story = row(&format!("{topic}:{index}"), title, author, actions);
        let mut accessories = vec![json!({"text":format!("#{}", index + 1)})];
        for (key, label) in [("points", "points"), ("commentCount", "comments")] {
            let count = text(item, key);
            if !count.is_empty() {
                accessories.push(json!({"text":format!("{count} {label}")}));
            }
        }
        story["props"]["accessories"] = json!(accessories);
        rows.push(story);
    }
    if rows.is_empty() {
        rows.push(empty("No stories match this view"));
    }
    Ok(view.list(
        state,
        "Hacker News",
        "Search this feed",
        json!({"searchBarAccessory":dropdown,"actionIds":[refresh]}),
        rows,
    ))
}
