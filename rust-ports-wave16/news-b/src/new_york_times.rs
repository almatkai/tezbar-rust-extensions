//! The most read articles, the front pages of the sections and the search of The New York Times.
use crate::{feed, shared::{self, Board, ACTION, MORE, REFRESH, RUN, SEARCH}};
use chrono::{Local, NaiveDate, TimeZone};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::{self, Request}};

const KEYS: &str = "https://developer.nytimes.com/get-started";
const PERIODS: &[(&str, &str)] = &[("1", "Last Day"), ("7", "Last 7 Days"), ("30", "Last 30 Days")];
const SECTIONS: &[(&str, &str)] = &[
    ("arts", "Arts"),
    ("automobiles", "Automobiles"),
    ("books", "Books"),
    ("business", "Business"),
    ("fashion", "Fashion"),
    ("food", "Food"),
    ("health", "Health"),
    ("home", "Home Page"),
    ("insider", "Insider"),
    ("magazine", "Magazine"),
    ("movies", "Movies"),
    ("nyregion", "New York"),
    ("obituaries", "Obituaries"),
    ("opinion", "Opinion"),
    ("politics", "Politics"),
    ("realestate", "Real Estate"),
    ("science", "Science"),
    ("sports", "Sports"),
    ("sundayreview", "Sunday Review"),
    ("technology", "Technology"),
    ("theater", "Theater"),
    ("travel", "Travel"),
    ("upshot", "The Upshot"),
    ("us", "U.S."),
    ("world", "World"),
];

/// The menu beside the search field.
struct Menu {
    name: &'static str,
    /// Where the choice is remembered.
    saved: &'static str,
    options: &'static [(&'static str, &'static str)],
    first: &'static str,
}

impl Menu {
    fn has(&self, choice: &str) -> bool {
        self.options.iter().any(|(value, _)| choice == *value)
    }
}

fn menu(command: &str) -> Option<Menu> {
    match command {
        "nyt-popular-posts" => Some(Menu { name: "Period", saved: "nyt-period", options: PERIODS, first: "1" }),
        "nyt-top-posts" => Some(Menu { name: "Section", saved: "nyt-section", options: SECTIONS, first: "politics" }),
        _ => None,
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let key = shared::pref(payload, "api_key");
    if key.is_empty() {
        return match (op, ui::route(state, payload)) {
            (ACTION, Some((verb, data))) => shared::common(ctx, &verb, &data).await,
            _ => Ok(shared::setup(
                state,
                "The New York Times",
                "Get a free key on the developer site of The New York Times and paste it as “NYT API Key” in the settings.",
                Some(("Get a Key", KEYS)),
            )),
        };
    }
    let menu = menu(command);
    match op {
        RUN => {
            *state = json!({"query": ui::clean_line(ui::text(payload, "searchText"), 300)});
            if let Some(menu) = menu {
                let choice = shared::recall(ctx, menu.saved).await;
                let choice = choice.as_str().filter(|choice| menu.has(choice)).unwrap_or(menu.first);
                state["choice"] = json!(choice);
            }
        }
        REFRESH => {}
        SEARCH if menu.is_none() => {
            let query = ui::clean_line(ui::text(payload, "searchText"), 300);
            if query == ui::text(state, "query") {
                return Ok(sdk::unchanged());
            }
            tokio::time::sleep(shared::TYPING_PAUSE).await;
            *state = json!({"query": query});
        }
        MORE if state["more"] == true => return more(&key, command, state).await,
        ACTION => match (ui::route(state, payload), menu) {
            (Some((verb, _)), Some(menu)) if verb == "choose" => {
                let choice = shared::chosen(payload);
                if !menu.has(&choice) || state["choice"] == choice.as_str() {
                    return Ok(draw(command, state));
                }
                *state = json!({"choice": choice});
                shared::remember(ctx, menu.saved, choice).await;
            }
            (Some((verb, data)), _) if verb != "refresh" => return shared::common(ctx, &verb, &data).await,
            (Some(_), _) => {}
            (None, _) => return Ok(draw(command, state)),
        },
        _ => return Ok(sdk::unchanged()),
    }
    let loaded = page(&key, command, state, 0).await.map(|(stories, more)| {
        state["page"] = json!(0);
        state["more"] = json!(more);
        json!(stories)
    });
    shared::keep(state, loaded)?;
    Ok(draw(command, state))
}

async fn more(key: &str, command: &str, state: &mut Value) -> CoreResult {
    let next = state["page"].as_u64().unwrap_or_default() + 1;
    let (stories, more) = page(key, command, state, next).await?;
    let mut all = shared::list(&state["data"]).to_vec();
    let before = all.len();
    for story in stories {
        if !all.iter().any(|known| known["link"] == story["link"]) {
            all.push(story);
        }
    }
    state["page"] = json!(next);
    state["more"] = json!(more && all.len() > before && all.len() < 2 * shared::PAGE);
    state["data"] = json!(all);
    Ok(draw(command, state))
}

/// One page of articles, and whether the search has another one.
async fn page(key: &str, command: &str, state: &Value, page: u64) -> Result<(Vec<Value>, bool), String> {
    let (key, choice) = (sdk::encode_component(key), ui::text(state, "choice"));
    let path = match command {
        "nyt-popular-posts" => format!("mostpopular/v2/viewed/{choice}.json?api-key={key}"),
        "nyt-top-posts" => format!("topstories/v2/{choice}.json?api-key={key}"),
        _ => {
            let query = sdk::encode_component(ui::text(state, "query"));
            format!("search/v2/articlesearch.json?q={query}&page={page}&api-key={key}")
        }
    };
    // The key is part of the address, so no redirect may carry it to another site.
    let data = Request::get(format!("https://api.nytimes.com/svc/{path}")).limit(8 * 1024 * 1024).timeout(15).json().await?;
    if command != "nyt-search-posts" {
        let results = data["results"].as_array().ok_or("The New York Times did not return a list of articles")?;
        return Ok((results.iter().filter_map(article).take(shared::PAGE).collect(), false));
    }
    let answer = &data["response"];
    if !answer.is_object() {
        return Err("The New York Times did not return a list of articles".into());
    }
    let hits = answer["metadata"]["hits"].as_u64().or(answer["meta"]["hits"].as_u64()).unwrap_or_default();
    // The service has ten articles on a page and no more than a hundred pages.
    Ok((shared::list(&answer["docs"]).iter().filter_map(article).collect(), hits > (page + 1) * 10 && page < 99))
}

/// The three services name the same things differently.
fn article(item: &Value) -> Option<Value> {
    let first = |names: &[&str]| {
        let mut found = names.iter().map(|path| item.pointer(path).and_then(Value::as_str).unwrap_or_default().trim());
        found.find(|text| !text.is_empty()).unwrap_or_default().to_owned()
    };
    let title = ui::clean_line(&first(&["/title", "/headline/main"]), 1000);
    let link = web::safe_link(&first(&["/url", "/web_url"]))?;
    if title.is_empty() {
        return None;
    }
    let (text, lead) = (first(&["/abstract", "/snippet"]), first(&["/lead_paragraph"]));
    let mut summary = ui::escape_markdown(&ui::bounded(&text, 8000));
    if !lead.is_empty() && lead != text {
        let lead = ui::escape_markdown(&ui::bounded(&lead, 8000));
        summary = if summary.is_empty() { lead } else { format!("**{summary}**\n\n{lead}") };
    }
    let (published, date) = published(&first(&["/published_date", "/pub_date"]));
    let picture = first(&["/multimedia/thumbnail/url", "/multimedia/default/url", "/multimedia/0/url", "/media/0/media-metadata/0/url"]);
    Some(json!({
        "title": title,
        "link": link,
        "author": ui::clean_line(&first(&["/byline/original", "/byline"]), 400),
        "published": published,
        "date": date,
        "section": capital(&ui::clean_line(&first(&["/section", "/section_name"]), 100)),
        "summary": summary,
        "tags": keywords(item),
        "icon": web::safe_link(&picture).filter(|link| link.starts_with("https://")).unwrap_or_default(),
    }))
}

fn keywords(item: &Value) -> Vec<String> {
    let all: Vec<_> = if let Some(line) = item["adx_keywords"].as_str() {
        line.split(';').collect()
    } else if let Some(list) = item["keywords"].as_array() {
        list.iter().map(|keyword| ui::text(keyword, "value")).collect()
    } else {
        shared::list(&item["des_facet"]).iter().filter_map(Value::as_str).collect()
    };
    all.into_iter().map(|word| ui::clean_line(word, 100)).filter(|word| !word.is_empty()).take(3).collect()
}

/// Some articles have a day but no time. Those get a date without a clock.
fn published(raw: &str) -> (i64, String) {
    let Ok(day) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") else { return (feed::moment(raw), String::new()) };
    let start = day.and_hms_opt(0, 0, 0).and_then(|at| Local.from_local_datetime(&at).earliest());
    (start.map_or(0, |at| at.timestamp_millis()), day.format("%a, %b %-d, %Y").to_string())
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn draw(command: &str, state: &mut Value) -> Value {
    let mut view = View::default();
    let menu = menu(command).map(|menu| view.dropdown(menu.name, ui::text(state, "choice"), "choose", menu.options.iter().copied()));
    let (title, placeholder) = match command {
        "nyt-popular-posts" => ("Most Read in The New York Times", "Filter articles"),
        "nyt-top-posts" => ("Top Stories of The New York Times", "Filter articles"),
        _ => ("Search The New York Times", "Search all articles"),
    };
    let look = Board {
        title,
        placeholder,
        icon: "📰",
        failed: "Could not load The New York Times",
        empty: ("No articles", "Nothing was found. Try something else."),
        search: menu.is_none(),
        more: state["more"] == true,
        menu,
        ..Board::default()
    };
    shared::feed_board(state, view, look)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_with_and_without_a_time() {
        let (start, day) = published("2026-12-23");
        assert!(start > 0 && day == "Wed, Dec 23, 2026", "{day}");
        assert_eq!(published("2026-12-23T07:00:00-05:00"), (1_798_027_200_000, String::new()));
        assert_eq!(published("2026-12-23T12:00:00+0000").0, 1_798_027_200_000);
        assert_eq!(published("вчера 🎉"), (0, String::new()));
    }

    #[test]
    fn articles_of_all_three_services() {
        let popular = article(&json!({
            "title": "A", "url": "https://n.org/a", "byline": "By X", "adx_keywords": "Мир;Two; ;Three;Four",
            "media": [{"media-metadata": [{"url": "https://n.org/i.jpg"}]}],
        }));
        let popular = popular.unwrap();
        assert_eq!((&popular["icon"], &popular["tags"]), (&json!("https://n.org/i.jpg"), &json!(["Мир", "Two", "Three"])));
        let top = article(&json!({
            "title": "B", "url": "https://n.org/b", "section": "us", "abstract": "*x*", "des_facet": ["d"], "multimedia": null,
        }));
        let top = top.unwrap();
        assert_eq!((&top["section"], &top["summary"], &top["tags"]), (&json!("Us"), &json!("\\*x\\*"), &json!(["d"])));
        let found = article(&json!({
            "headline": {"main": "C"}, "web_url": "https://n.org/c", "byline": {"original": null}, "abstract": "a",
            "lead_paragraph": "b", "keywords": [{"value": "k"}], "multimedia": {"thumbnail": {"url": "http://n.org/i.jpg"}},
        }));
        let found = found.unwrap();
        assert_eq!((&found["summary"], &found["icon"], &found["author"]), (&json!("**a**\n\nb"), &json!(""), &json!("")));
        for bad in [json!(null), json!({"title": "x"}), json!({"url": "https://n.org"}), json!({"title": "x", "url": "javascript:y"})] {
            assert_eq!(article(&bad), None);
        }
    }

    #[test]
    fn names_start_large() {
        assert_eq!((capital("политика"), capital("")), ("Политика".into(), String::new()));
    }
}
