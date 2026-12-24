//! Kagi News: the daily edition by category, and older editions by date.
use crate::{markup, shared::{self, Row, ACTION, REFRESH, RUN}};
use chrono::{DateTime, Days, Local, NaiveDate};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const SITE: &str = "https://news.kagi.com";
/// Keys of what is remembered between sessions.
const CATEGORY: &str = "kagi-category";
const FAVORITES: &str = "kagi-favorites";
const SOURCES: &str = "kagi-sources";
/// Sections that are not made of stories. They have an address of their own.
const HISTORY: &str = "onthisday";
const COMING: &str = "comingup";
const CHAOS: &str = "chaos";

/// Setting, heading and field of the optional parts of a story, in reading order.
const PARTS: &[(&str, &str, &str)] = &[
    ("showPrimaryImage", "", "primary_image"),
    ("", "Summary", "short_summary"),
    ("showTalkingPoints", "Highlights", "talking_points"),
    ("showQuote", "Quote", "quote"),
    ("showSecondaryImage", "", "secondary_image"),
    ("showPerspectives", "Perspectives", "perspectives"),
    ("showHistoricalBackground", "Historical Background", "historical_background"),
    ("showHumanitarianImpact", "Humanitarian Impact", "humanitarian_impact"),
    ("showTechnicalDetails", "Technical Details", "technical_details"),
    ("showBusinessAngleText", "Business Angle", "business_angle_text"),
    ("showBusinessAnglePoints", "Business Points", "business_angle_points"),
    ("showScientificSignificance", "Scientific Significance", "scientific_significance"),
    ("showTravelAdvisory", "Travel Advisory", "travel_advisory"),
    ("showPerformanceStatistics", "Performance Statistics", "performance_statistics"),
    ("showLeagueStandings", "League Standings", "league_standings"),
    ("showDesignPrinciples", "Design Principles", "design_principles"),
    ("showUserExperienceImpact", "User Experience Impact", "user_experience_impact"),
    ("showGameplayMechanics", "Gameplay Mechanics", "gameplay_mechanics"),
    ("showIndustryImpact", "Industry Impact", "industry_impact"),
    ("showTechnicalSpecifications", "Technical Specifications", "technical_specifications"),
    ("showTimeline", "Timeline", "timeline"),
    ("showInternationalReactions", "International Reactions", "international_reactions"),
    ("showSuggestedQna", "Questions and Answers", "suggested_qna"),
    ("showUserActionItems", "What You Can Do", "user_action_items"),
    ("showDidYouKnow", "Did You Know?", "did_you_know"),
    ("showOtherAngles", "Other Angles", "other_angles"),
    ("showPreviousStory", "Previous Story", "previous_story"),
    ("showCulinarySignificance", "Culinary Significance", "culinary_significance"),
    ("showDestinationHighlights", "Destination Highlights", "destination_highlights"),
    ("showDiyTips", "DIY Tips", "diy_tips"),
    ("showEconomicImplications", "Economic Implications", "economic_implications"),
    ("showFutureOutlook", "Future Outlook", "future_outlook"),
    ("showGeopoliticalContext", "Geopolitical Context", "geopolitical_context"),
    ("showKeyPlayers", "Key Players", "key_players"),
    ("showLocation", "Location", "location"),
];

/// Upper end, sign and name of each step of the Chaos Index.
const CHAOS_STEPS: [(u64, &str, &str); 5] = [
    (20, "🟢", "Calm"),
    (40, "🟡", "Slightly tense"),
    (60, "🟠", "Unsettled"),
    (80, "🔴", "Very unstable"),
    (100, "🔥", "Severe"),
];

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let travel = command == "time-travel";
    match op {
        RUN => {
            *state = json!({
                "favorites": shared::recall(ctx, FAVORITES).await,
                "hideSources": shared::recall(ctx, SOURCES).await == json!(false),
                "screen": if travel { "date" } else { "feed" },
                "category": if travel { Value::Null } else { shared::recall(ctx, CATEGORY).await },
                "edition": if travel { Value::Null } else { json!("latest") },
            });
            if travel {
                return Ok(draw(travel, payload, state));
            }
        }
        REFRESH if !state["item"].is_null() || ui::text(state, "screen") == "date" => return Ok(sdk::unchanged()),
        REFRESH => {}
        ACTION => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(draw(travel, payload, state)) };
            match verb.as_str() {
                "refresh" => {}
                "category" => {
                    let category = shared::chosen(payload);
                    if category == ui::text(state, "category") {
                        return Ok(draw(travel, payload, state));
                    }
                    state["category"] = json!(category);
                    if !travel {
                        shared::remember(ctx, CATEGORY, category).await;
                    }
                    state["data"] = Value::Null;
                    state["shown"] = Value::Null;
                    let loaded = content(state, payload).await;
                    shared::keep(state, loaded)?;
                    return Ok(draw(travel, payload, state));
                }
                "date" => {
                    let typed = ui::text(&payload["formValues"], "date").to_owned();
                    match check_date(&typed, Local::now().date_naive()) {
                        Ok(date) => {
                            state["date"] = json!(date.to_string());
                            state["screen"] = json!("editions");
                            state["editions"] = Value::Null;
                        }
                        Err(problem) => return Ok(draw_form(state, &typed, Some(&problem))),
                    }
                }
                "edition" => {
                    state["edition"] = data;
                    state["screen"] = json!("feed");
                    for old in ["categories", "category", "data", "error", "shown"] {
                        state[old] = Value::Null;
                    }
                }
                "favorite" => {
                    let slug = data.as_str().unwrap_or_default();
                    toggle_favorite(state, slug);
                    shared::remember(ctx, FAVORITES, state["favorites"].clone()).await;
                    return Ok(draw(travel, payload, state));
                }
                "sources" => {
                    let hide = state["hideSources"] != true;
                    state["hideSources"] = json!(hide);
                    shared::remember(ctx, SOURCES, !hide).await;
                    return Ok(draw(travel, payload, state));
                }
                "item" => {
                    state["item"] = data;
                    return Ok(draw(travel, payload, state));
                }
                "back" => {
                    go_back(state);
                    return Ok(draw(travel, payload, state));
                }
                "pick-date" => {
                    state["screen"] = json!("date");
                    return Ok(draw(travel, payload, state));
                }
                _ => return shared::common(ctx, &verb, &data).await.unwrap_or_else(|| Ok(sdk::unchanged())),
            }
        }
        _ if shared::browse(op, payload, state) => return Ok(draw(travel, payload, state)),
        _ => return Ok(sdk::unchanged()),
    }
    if ui::text(state, "screen") == "editions" {
        load_editions(state, payload).await?;
    } else {
        load_edition(state, payload).await?;
    }
    Ok(draw(travel, payload, state))
}

fn go_back(state: &mut Value) {
    if !state["item"].is_null() {
        state["item"] = Value::Null;
        return;
    }
    state["shown"] = Value::Null;
    state["error"] = Value::Null;
    state["screen"] = json!(if ui::text(state, "screen") == "feed" { "editions" } else { "date" });
}

fn toggle_favorite(state: &mut Value, slug: &str) {
    let mut favorites: Vec<Value> = shared::list(&state["favorites"]).to_vec();
    let before = favorites.len();
    favorites.retain(|known| known != slug);
    if favorites.len() == before {
        favorites.push(json!(slug));
    }
    state["favorites"] = json!(favorites);
    sort_categories(state);
}

fn language(payload: &Value) -> String {
    match shared::pref(payload, "language") {
        language if language.is_empty() => "default".into(),
        language => sdk::encode_component(&language),
    }
}

/// Loads the list of categories and the chosen category of the open edition.
async fn load_edition(state: &mut Value, payload: &Value) -> Result<(), String> {
    let edition = sdk::encode_component(ui::text(state, "edition"));
    let url = format!("{SITE}/api/batches/{edition}/categories?lang={}", language(payload));
    let reply = shared::json(&url).await.and_then(|reply| categories(&reply));
    match reply {
        Ok(found) => state["categories"] = found,
        Err(reason) => return shared::keep(state, Err(reason)),
    }
    sort_categories(state);
    let known = |slug: &str| shared::list(&state["categories"]["all"]).iter().any(|category| category["slug"] == slug);
    if !known(ui::text(state, "category")) {
        let first = state["categories"]["all"][0]["slug"].clone();
        state["category"] = if known("world") { json!("world") } else { first };
    }
    let loaded = content(state, payload).await;
    shared::keep(state, loaded)
}

fn categories(reply: &Value) -> Result<Value, String> {
    let listed = reply["categories"].as_array().ok_or("Kagi News did not return its categories")?;
    let batch = ui::text(reply, "batchId");
    if batch.is_empty() {
        return Err("Kagi News did not name the current edition".into());
    }
    let mut all: Vec<Value> = listed
        .iter()
        .filter(|category| !ui::text(category, "id").is_empty() && !ui::text(category, "categoryId").is_empty())
        .map(|category| {
            json!({
                "id": category["id"],
                "slug": category["categoryId"],
                "name": ui::clean_line(ui::text(category, "categoryName"), 120),
            })
        })
        .collect();
    let mut special = |slug: &str, name: &str| all.push(json!({"id": slug, "slug": slug, "name": name}));
    if reply["hasOnThisDay"] == true {
        special(HISTORY, "Today in History");
    }
    if reply["hasComingUp"] == true {
        special(COMING, "Coming Up");
    }
    special(CHAOS, "Chaos Index");
    Ok(json!({"batch": batch, "created": reply["createdAt"], "all": all}))
}

/// Favorites first, both groups by name.
fn sort_categories(state: &mut Value) {
    let favorites = shared::list(&state["favorites"]).to_vec();
    if let Some(all) = state["categories"]["all"].as_array_mut() {
        all.sort_by_cached_key(|category| (!favorites.contains(&category["slug"]), ui::text(category, "name").to_lowercase()));
    }
}

/// The contents of the chosen category.
async fn content(state: &Value, payload: &Value) -> Result<Value, String> {
    let slug = ui::text(state, "category");
    let batch = sdk::encode_component(ui::text(&state["categories"], "batch"));
    let category = shared::list(&state["categories"]["all"]).iter().find(|category| category["slug"] == slug);
    let id = category.map(|category| ui::text(category, "id")).ok_or("This edition has no such category")?;
    let special = matches!(slug, HISTORY | COMING | CHAOS);
    let (path, limit) = if special {
        (slug.to_owned(), "")
    } else {
        (format!("categories/{}/stories", sdk::encode_component(id)), "&limit=50")
    };
    let reply = shared::json(&format!("{SITE}/api/batches/{batch}/{path}?lang={}{limit}", language(payload))).await?;
    let broken = || "Kagi News returned an unexpected answer".to_owned();
    Ok(match slug {
        CHAOS => {
            if reply["chaosIndex"].as_f64().is_none() && ui::text(&reply, "chaosDescription").is_empty() {
                json!([])
            } else {
                json!([reply])
            }
        }
        HISTORY => {
            let mut events = reply["events"].as_array().cloned().ok_or_else(broken)?;
            events.sort_by_key(|event| (ui::text(event, "type") == "people", event["sort_year"].as_i64().unwrap_or_default()));
            json!(events)
        }
        COMING => json!(reply["events"].as_array().ok_or_else(broken)?),
        _ => json!(reply["stories"].as_array().ok_or_else(broken)?),
    })
}

fn check_date(typed: &str, today: NaiveDate) -> Result<NaiveDate, String> {
    let typed = typed.trim();
    let date = DateTime::parse_from_rfc3339(typed)
        .map(|at| at.with_timezone(&Local).date_naive())
        .ok()
        .or_else(|| NaiveDate::parse_from_str(typed.get(..10)?, "%Y-%m-%d").ok())
        .ok_or("Enter a date as year-month-day, for example 2026-03-31")?;
    if NaiveDate::from_ymd_opt(2025, 7, 9).is_some_and(|first| date < first) {
        return Err("The archive starts on July 9, 2025".into());
    }
    if date > today {
        return Err("This day has not come yet".into());
    }
    Ok(date)
}

async fn load_editions(state: &mut Value, payload: &Value) -> Result<(), String> {
    let date = ui::text(state, "date");
    let url = format!("{SITE}/api/batches?from={date}T00:00:00Z&to={date}T23:59:59Z&lang={}", language(payload));
    let loaded = shared::json(&url).await.and_then(|reply| {
        reply["batches"].as_array().map(|editions| json!(editions)).ok_or("Kagi News did not return a list of editions".into())
    });
    match loaded {
        Ok(editions) => (state["editions"], state["error"]) = (editions, Value::Null),
        Err(reason) if state["editions"].is_null() => state["error"] = json!(reason),
        Err(reason) => return Err(reason),
    }
    Ok(())
}

fn draw(travel: bool, payload: &Value, state: &mut Value) -> Value {
    match ui::text(state, "screen") {
        "date" => draw_form(state, "", None),
        "editions" => draw_editions(state),
        _ => {
            let data = state["data"].take();
            let opened = state["item"].as_u64().and_then(|index| shared::list(&data).get(index as usize));
            let reply = match opened {
                Some(item) => draw_item(payload, state, item),
                None => {
                    state["item"] = Value::Null;
                    draw_feed(travel, state, shared::list(&data))
                }
            };
            state["data"] = data;
            reply
        }
    }
}

fn draw_form(state: &mut Value, typed: &str, problem: Option<&str>) -> Value {
    let mut view = View::default();
    let submit = view.submit("Show Editions", "date", Value::Null);
    let yesterday = Local::now().date_naive().checked_sub_days(Days::new(1)).map(|day| day.to_string()).unwrap_or_default();
    let value = match (typed, ui::text(state, "date")) {
        ("", "") => &yesterday,
        ("", last) => last,
        (typed, _) => typed,
    };
    let mut field = json!({"id": "date", "title": "Date", "type": "date", "defaultValue": value, "placeholder": "YYYY-MM-DD", "required": true});
    if let Some(problem) = problem {
        field["error"] = json!(problem);
    }
    let hint = "Choose a day to read its news. The archive starts on July 9, 2025.";
    let children = vec![
        ui::node("Form.DatePicker", field, vec![]),
        ui::node("Form.Description", json!({"text": hint}), vec![]),
    ];
    view.finish(state, "Time Travel", ui::node("Form", json!({"actionIds": [submit]}), children))
}

fn draw_editions(state: &mut Value) -> Value {
    let mut view = View::default();
    let editions = state["editions"].take();
    let date = ui::text(state, "date").to_owned();
    let query = shared::query(state);
    let pick = view.action("Pick Another Date", "pick-date", Value::Null);
    let every = [pick, shared::refresh(&mut view)];
    let mut rows: Vec<Value> = vec![];
    for (index, edition) in shared::list(&editions).iter().take(shared::PAGE).enumerate() {
        let created = crate::feed::moment(ui::text(edition, "createdAt"));
        let title = match shared::stamp(created) {
            text if text.is_empty() => format!("Edition {}", index + 1),
            text => text,
        };
        if ui::text(edition, "id").is_empty() || !shared::matches(&query, &[&title]) {
            continue;
        }
        let count = |key: &str| edition[key].as_u64().unwrap_or_default();
        let mut ids = vec![view.action("Read Edition", "edition", ui::text(edition, "id"))];
        ids.extend_from_slice(&every);
        let row = Row::new(format!("e{index}"), "🗓️", &title);
        rows.push(row.tag(&format!("{} stories", count("totalClusters"))).tag(&format!("{} articles", count("totalArticles"))).actions(ids));
    }
    if let Some(reason) = state["error"].as_str() {
        let mut node = shared::failed(&mut view, "Could not load the editions", reason);
        if let Some(ids) = node["props"]["actionIds"].as_array_mut() {
            ids.push(json!(every[0]));
        }
        rows = vec![node];
    } else if rows.is_empty() {
        let text = if query.is_empty() { "Kagi News has no edition of this day." } else { "No edition matches your search." };
        rows.push(ui::empty("List.EmptyView", &format!("No editions on {date}"), text, &every));
    }
    let props = json!({
        "searchBarPlaceholder": "Search the editions of this day",
        "filtering": false,
        "__hasServerSearch": true,
        "backActionId": shared::back(&mut view),
    });
    state["editions"] = editions;
    view.finish(state, &format!("Editions of {date}"), ui::node("List", props, rows))
}

fn draw_feed(travel: bool, state: &mut Value, items: &[Value]) -> Value {
    let mut view = View::default();
    let slug = ui::text(state, "category").to_owned();
    let favorites = shared::list(&state["favorites"]);
    let all = shared::list(&state["categories"]["all"]);
    let is_favorite = |slug: &Value| favorites.contains(slug);
    let menu = all.iter().map(|category| {
        let star = if is_favorite(&category["slug"]) { "★ " } else { "" };
        shared::menu_item(ui::text(category, "slug"), &format!("{star}{}", ui::text(category, "name")))
    });
    let menu = shared::menu(&mut view, "Category", &slug, "category", menu.collect());
    let current = all.iter().find(|category| category["slug"] == slug).map(|category| ui::text(category, "name"));
    let mut every = vec![];
    if let Some(name) = current {
        let title = if is_favorite(&json!(slug)) { "Remove from Favorites" } else { "Add to Favorites" };
        let id = view.action(&format!("{title}: {name}"), "favorite", slug.as_str());
        shared::key(&mut view, &id, "f", &["cmd", "shift"]);
        every.push(id);
    }
    if travel {
        every.push(view.action("Back to Editions", "back", Value::Null));
        every.push(view.action("Pick Another Date", "pick-date", Value::Null));
    }
    every.push(shared::refresh(&mut view));
    let query = shared::query(state);
    let limit = shared::shown(state);
    let mut found = 0;
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for (index, item) in items.iter().enumerate() {
        let look = look(&slug, item);
        let texts = [look.title.as_str(), &look.tag, &look.group, &look.more];
        if !shared::matches(&query, &texts) {
            continue;
        }
        found += 1;
        if found > limit {
            continue;
        }
        if sections.last().is_none_or(|(group, _)| *group != look.group) {
            sections.push((look.group.clone(), vec![]));
        }
        let mut ids = vec![view.action(look.open, "item", json!(index))];
        if let Some((_, link)) = sources(item).first() {
            ids.push(view.action("Open First Source", "open", link.as_str()));
        }
        ids.extend_from_slice(&every);
        let row = Row::new(format!("i{index}"), &look.icon, &look.title).tag(&look.tag).actions(ids);
        if let Some((_, rows)) = sections.last_mut() {
            rows.push(row);
        }
    }
    let children = if let Some(reason) = state["error"].as_str() {
        let mut node = shared::failed(&mut view, "Could not load Kagi News", reason);
        node["props"]["actionIds"] = json!(every.iter().rev().collect::<Vec<_>>());
        vec![node]
    } else if found == 0 {
        let text = if query.is_empty() { "Choose another category in the menu." } else { "Try other words or another category." };
        vec![ui::empty("List.EmptyView", "Nothing here", text, &every)]
    } else {
        sections
            .into_iter()
            .flat_map(|(group, rows)| if group.is_empty() { rows } else { vec![ui::section(&group, rows)] })
            .collect()
    };
    let mut props = json!({
        "searchBarPlaceholder": "Search this category",
        "searchBarAccessory": menu,
        "filtering": false,
        "__hasServerSearch": true,
        "__hasMore": found > limit,
    });
    if travel {
        props["backActionId"] = json!(shared::back(&mut view));
    }
    let day = crate::feed::moment(ui::text(&state["categories"], "created"));
    let title = match shared::local(day) {
        Some(day) => format!("Kagi News, {}", day.format("%B %-d, %Y")),
        None => "Kagi News".into(),
    };
    view.finish(state, &title, ui::node("List", props, children))
}

/// How an item of any category appears in the list.
struct Look {
    group: String,
    icon: String,
    title: String,
    tag: String,
    /// Text that is searched but not shown.
    more: String,
    open: &'static str,
}

fn look(slug: &str, item: &Value) -> Look {
    let line = |key: &str| ui::clean_line(ui::text(item, key), 600);
    match slug {
        CHAOS => Look {
            group: String::new(),
            icon: "🌍".into(),
            title: "Chaos Index".into(),
            tag: format!("{}/100", chaos_score(item)),
            more: String::new(),
            open: "View Chaos Index",
        },
        HISTORY => {
            let person = ui::text(item, "type") == "people";
            Look {
                group: if person { "People" } else { "Events" }.into(),
                icon: if person { "👤" } else { "🕰️" }.into(),
                title: shared::shorten(&markup::plain(ui::text(item, "content")), 400),
                tag: line("year"),
                more: String::new(),
                open: "View Event",
            }
        }
        COMING => {
            let stories = shared::list(&item["stories"]);
            let noun = if stories.len() == 1 { "story" } else { "stories" };
            Look {
                group: future_day(ui::text(item, "date")),
                icon: "🗓️".into(),
                title: line("title"),
                tag: format!("{} {noun}", stories.len()),
                more: stories.iter().map(|story| ui::text(story, "title")).collect::<Vec<_>>().join(" "),
                open: "View Event",
            }
        }
        _ => {
            let emoji = line("emoji");
            Look {
                group: String::new(),
                icon: if emoji.is_empty() || emoji.chars().count() > 12 { "📰".into() } else { emoji },
                title: line("title"),
                tag: line("category"),
                more: plain_marks(ui::text(item, "short_summary")),
                open: "View Article",
            }
        }
    }
}

/// The day of an event, which may be known only by month or year.
fn future_day(raw: &str) -> String {
    if let Ok(day) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return day.format("%A, %B %-d, %Y").to_string();
    }
    if let Ok(month) = NaiveDate::parse_from_str(&format!("{raw}-01"), "%Y-%m-%d") {
        return month.format("%B %Y").to_string();
    }
    match ui::clean_line(raw, 40) {
        text if text.is_empty() => "Date unknown".into(),
        text => text,
    }
}

fn chaos_score(item: &Value) -> u64 {
    item["chaosIndex"].as_f64().unwrap_or_default().round().clamp(0.0, 100.0) as u64
}

/// Name and address of the articles behind a story, each address once.
fn sources(story: &Value) -> Vec<(String, String)> {
    let mut sources: Vec<(String, String)> = vec![];
    for article in shared::list(&story["articles"]) {
        let Some(link) = web::safe_link(ui::text(article, "link")) else { continue };
        if !sources.iter().any(|(_, known)| *known == link) {
            sources.push((shared::shorten(&ui::clean_line(ui::text(article, "title"), 1000), 100), link));
        }
    }
    sources
}

fn host(link: &str) -> String {
    let host = url::Url::parse(link).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
    host.strip_prefix("www.").unwrap_or(&host).to_owned()
}

/// Splits a text at its marks such as `[bbc.com#2]`, the second article from that site.
fn marks(text: &str) -> Vec<(&str, Option<(&str, usize)>)> {
    let mut parts = vec![];
    let mut rest = text;
    let mut from = 0;
    while let Some(open) = rest[from..].find('[').map(|at| at + from) {
        let mark = rest[open + 1..].find(']').and_then(|length| {
            let (site, number) = rest[open + 1..open + 1 + length].rsplit_once('#')?;
            let number = number.parse().ok()?;
            (!site.is_empty() && !site.contains(char::is_whitespace)).then_some((site, number, open + length + 2))
        });
        match mark {
            Some((site, number, end)) => {
                parts.push((&rest[..open], Some((site, number))));
                rest = &rest[end..];
                from = 0;
            }
            None => from = open + 1,
        }
    }
    parts.push((rest, None));
    parts
}

fn plain_marks(text: &str) -> String {
    marks(text).into_iter().map(|(words, _)| words).collect()
}

/// Escaped text whose marks are small numbers that link to the article.
fn cite(text: &str, sources: &[(String, String)]) -> String {
    let mut out = String::new();
    for (words, mark) in marks(text) {
        out.push_str(&ui::escape_markdown(words.trim_end_matches(' ')));
        let Some((site, number)) = mark else { continue };
        let same = |(_, link): &&(String, String)| host(link) == site;
        let exact = sources.iter().filter(same).nth(number.saturating_sub(1));
        let near = || sources.iter().find(|(_, link)| host(link).ends_with(site) || site.ends_with(&host(link)));
        if let Some(found) = exact.or_else(near) {
            let index = sources.iter().position(|source| source == found).unwrap_or_default() + 1;
            out.push_str(&format!(" {}", markup::link(&raised(index), &found.1)));
        }
    }
    out
}

fn raised(number: usize) -> String {
    const DIGITS: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
    number.to_string().bytes().map(|digit| DIGITS[usize::from(digit.saturating_sub(b'0')).min(9)]).collect()
}

/// A link to another page of the site, which the service gives without the host.
fn story_link(story: &Value) -> String {
    let title = ui::text(story, "title");
    let path = ui::text(story, "url");
    let target = if path.starts_with('/') { format!("{SITE}{path}") } else { String::new() };
    let link = markup::link(title, &target);
    match ui::clean_line(ui::text(story, "category_name"), 80) {
        name if name.is_empty() => link,
        name => format!("{link} \\({}\\)", ui::escape_markdown(&name)),
    }
}

fn bullets(lines: impl Iterator<Item = String>) -> String {
    lines.filter(|line| !line.trim().is_empty()).map(|line| format!("- {}", line.trim())).collect::<Vec<_>>().join("\n")
}

/// One part of a story as Markdown; empty when the story does not have it.
fn part(story: &Value, field: &str, sources: &[(String, String)]) -> String {
    let value = &story[field];
    let line = |text: &str| cite(&ui::clean_line(text, 6000), sources);
    match field {
        "primary_image" | "secondary_image" => {
            let caption = ui::text(value, "caption");
            let Some(image) = markup::image(caption, ui::text(value, "url")) else { return String::new() };
            let words = [caption, ui::text(value, "credit")].map(|text| ui::escape_markdown(&ui::clean_line(text, 600)));
            match words.into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" / ") {
                words if words.is_empty() => image,
                words => format!("{image}\n\n*{words}*"),
            }
        }
        "quote" => {
            let quote = ui::clean_line(ui::text(story, "quote"), 3000);
            if quote.is_empty() {
                return quote;
            }
            let by = ["quote_author", "quote_attribution"].map(|key| ui::clean_line(ui::text(story, key), 200));
            let by = by.into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(", ");
            let by = markup::link(&by, ui::text(story, "quote_source_url"));
            let by = if by.is_empty() { by } else { format!("\n>\n> {by}") };
            format!("> “{}”{by}", ui::escape_markdown(&quote))
        }
        "timeline" => bullets(shared::list(value).iter().map(|event| {
            format!("**{}** {}", ui::escape_markdown(&ui::clean_line(ui::text(event, "date"), 100)), line(ui::text(event, "content")))
        })),
        "suggested_qna" => {
            let pair = |item: &Value| format!("**{}**\n\n{}", line(ui::text(item, "question")), line(ui::text(item, "answer")));
            shared::list(value).iter().map(pair).collect::<Vec<_>>().join("\n\n")
        }
        "perspectives" => bullets(shared::list(value).iter().map(|view| line(ui::text(view, "text")))),
        "other_angles" => bullets(shared::list(value).iter().map(story_link)),
        "previous_story" if value.is_object() => bullets([story_link(value)].into_iter()),
        _ => match value {
            Value::Array(lines) => bullets(lines.iter().filter_map(Value::as_str).map(line)),
            Value::String(text) => {
                let paragraphs = text.lines().map(line).filter(|text| !text.is_empty());
                paragraphs.collect::<Vec<_>>().join("\n\n")
            }
            _ => String::new(),
        },
    }
}

fn article(story: &Value, payload: &Value, sources: &[(String, String)]) -> String {
    let mut out = format!("# {}", ui::escape_markdown(&ui::clean_line(ui::text(story, "title"), 600)));
    for (setting, heading, field) in PARTS {
        if !setting.is_empty() && payload["preferences"][*setting] != true {
            continue;
        }
        let text = part(story, field, sources);
        if text.is_empty() {
            continue;
        }
        if heading.is_empty() {
            out.push_str(&format!("\n\n{text}"));
        } else {
            out.push_str(&format!("\n\n## {heading}\n\n{text}"));
        }
    }
    out
}

fn draw_item(payload: &Value, state: &mut Value, item: &Value) -> Value {
    let slug = ui::text(state, "category").to_owned();
    let mut view = View::default();
    let back = shared::back(&mut view);
    let look = look(&slug, item);
    let mut ids = vec![];
    let (markdown, facts) = match slug.as_str() {
        CHAOS => chaos(item),
        HISTORY => {
            let year = ui::escape_markdown(&look.tag);
            let kind = if look.group == "People" { "Person" } else { "Event" };
            let facts = vec![shared::label("Year", &look.tag), shared::label("Type", kind)];
            (format!("# {year}\n\n{}", markup::markdown(ui::text(item, "content"))), facts)
        }
        COMING => {
            let stories = bullets(shared::list(&item["stories"]).iter().map(story_link));
            let markdown = format!("# {}\n\n## Stories\n\n{stories}", ui::escape_markdown(&look.title));
            (markdown, vec![shared::label("Date", &look.group)])
        }
        _ => {
            let sources = sources(item);
            for (_, link) in sources.iter().take(30) {
                ids.push(view.action(&format!("Open {}", host(link)), "open", link.as_str()));
            }
            let hidden = state["hideSources"] == true;
            let toggle = view.action(if hidden { "Show Sources" } else { "Hide Sources" }, "sources", Value::Null);
            shared::key(&mut view, &toggle, "s", &["cmd", "shift"]);
            ids.insert(ids.len().min(1), toggle);
            let facts = if hidden { vec![] } else { source_facts(item, &sources) };
            (article(item, payload, &sources), facts)
        }
    };
    let links = shared::list(&item["stories"]).iter().chain(shared::list(&item["drivers"]));
    for story in links.filter(|story| ui::text(story, "url").starts_with('/')).take(30) {
        let title = shared::shorten(&ui::clean_line(ui::text(story, "title"), 600), 80);
        ids.push(view.action(&format!("Open {title}"), "open", format!("{SITE}{}", ui::text(story, "url"))));
    }
    view.finish(state, &look.title, shared::detail(&markdown, facts, Some(back), ids))
}

fn source_facts(story: &Value, sources: &[(String, String)]) -> Vec<Value> {
    if sources.is_empty() {
        return vec![];
    }
    let count = |key: &str| story[key].as_u64().unwrap_or_default();
    let total = format!("{} publishers, {} articles", count("unique_domains"), count("number_of_titles"));
    let mut facts = vec![shared::label("Sources", &total), shared::separator()];
    for (index, (name, link)) in sources.iter().enumerate().take(80) {
        facts.extend(shared::web_link(&format!("{}. {}", index + 1, host(link)), name, link));
    }
    facts
}

fn chaos(item: &Value) -> (String, Vec<Value>) {
    let score = chaos_score(item);
    let step = CHAOS_STEPS.iter().position(|(top, ..)| score <= *top).unwrap_or(CHAOS_STEPS.len() - 1);
    let (_, sign, name) = CHAOS_STEPS[step];
    let filled = (score as usize).div_ceil(5).min(20);
    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(20 - filled));
    let mut out = format!("# Chaos Index: {score} of 100\n\n`{bar}` {sign} {name}\n\n");
    let text = ui::clean_line(ui::text(item, "chaosDescription"), 6000);
    if !text.is_empty() {
        out.push_str(&format!("{}\n\n", ui::escape_markdown(&text)));
    }
    let drivers = bullets(shared::list(&item["drivers"]).iter().map(story_link));
    if !drivers.is_empty() {
        out.push_str(&format!("## What drives it\n\n{drivers}\n\n"));
    }
    out.push_str("## Scale\n\n");
    let mut from = 0;
    for (top, sign, name) in CHAOS_STEPS {
        out.push_str(&format!("- {sign} {from} to {top}: {name}\n"));
        from = top + 1;
    }
    let mut facts = vec![shared::label("Score", &format!("{score}/100")), shared::label("Level", name)];
    let updated = shared::stamp(crate::feed::moment(ui::text(item, "chaosLastUpdated")));
    if !updated.is_empty() {
        facts.push(shared::label("Updated", &updated));
    }
    (out, facts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn articles() -> Value {
        json!([
            {"title": "One", "link": "https://www.bbc.com/1"}, {"title": "Two", "link": "https://edition.cnn.com/2"},
            {"title": "Three", "link": "https://bbc.com/3"}, {"title": "Again", "link": "https://www.bbc.com/1"},
            {"title": "Bad", "link": "javascript:x"}
        ])
    }

    #[test]
    fn marks_become_numbered_links() {
        let sources = sources(&json!({"articles": articles()}));
        assert_eq!(sources.len(), 3);
        assert_eq!(cite("Да* [bbc.com#2][cnn.com#1]. End", &sources), "Да\\* [³](https://bbc.com/3) [²](https://edition.cnn.com/2)\\. End");
        assert_eq!(cite("a [other.org#1] b [note] [x#y] [", &sources), "a b \\[note\\] \\[x\\#y\\] \\[");
        assert_eq!(plain_marks("a [bbc.com#1]b"), "a b");
        assert_eq!(raised(120), "¹²⁰");
    }

    #[test]
    fn settings_choose_the_parts() {
        let story = json!({
            "title": "T", "short_summary": "S [bbc.com#1]", "talking_points": ["A: b", ""], "location": "Paris",
            "quote": "Q", "quote_author": "Ann", "timeline": [{"date": "1 May", "content": "x"}], "articles": articles(),
            "previous_story": {"title": "Old", "url": "/world/1/old"}, "user_experience_impact": ["u"],
            "primary_image": {"url": "http://insecure.org/a.png", "caption": "c"},
        });
        let sources = sources(&story);
        let shown = |settings: Value| article(&story, &json!({"preferences": settings}), &sources);
        assert_eq!(shown(json!({"showPrimaryImage": true})), "# T\n\n## Summary\n\nS [¹](https://www.bbc.com/1)");
        let all = shown(json!({"showTalkingPoints": true, "showLocation": true, "showQuote": true, "showTimeline": true,
            "showPreviousStory": true, "showUserExperienceImpact": true, "showKeyPlayers": true}));
        for text in ["## Highlights\n\n- A: b\n\n", "> “Q”\n>\n> Ann", "- **1 May** x", "- [Old](https://news.kagi.com/world/1/old)", "- u", "## Location\n\nParis"] {
            assert!(all.contains(text), "{text}: {all}");
        }
        assert!(!all.contains("Key Players"));
    }

    #[test]
    fn dates_are_checked() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        assert_eq!(check_date(" 2025-07-09 ", today).unwrap().to_string(), "2025-07-09");
        assert_eq!(check_date("2026-12-24T00:00", today), Ok(today));
        for bad in ["", "2025-07-08", "2026-12-25", "yesterday", "2026-13-01", "🎉🎉🎉🎉"] {
            assert!(check_date(bad, today).is_err(), "{bad}");
        }
        assert_eq!(future_day("2027-01"), "January 2027");
        assert_eq!(future_day("2026-12-24"), "Thursday, December 24, 2026");
        assert_eq!((future_day("2030"), future_day("")), ("2030".into(), "Date unknown".into()));
    }

    #[test]
    fn favorites_come_first() {
        let reply = json!({"batchId": "b", "hasComingUp": true, "categories": [
            {"id": "1", "categoryId": "world", "categoryName": "World"}, {"id": "2", "categoryId": "ai", "categoryName": "AI"}, {"id": "3"}]});
        let mut state = json!({"categories": categories(&reply).unwrap()});
        toggle_favorite(&mut state, "world");
        let slugs = |state: &Value| shared::list(&state["categories"]["all"]).iter().map(|c| ui::text(c, "slug").to_owned()).collect::<Vec<_>>();
        assert_eq!(slugs(&state), ["world", "ai", "chaos", "comingup"]);
        toggle_favorite(&mut state, "world");
        assert_eq!(slugs(&state), ["ai", "chaos", "comingup", "world"]);
        assert!(categories(&json!({"message": "x"})).is_err());
    }

    #[test]
    fn chaos_has_five_steps() {
        for (index, name) in [(0, "Calm"), (21, "Slightly tense"), (60, "Unsettled"), (80, "Very unstable"), (900, "Severe")] {
            let (text, _) = chaos(&json!({"chaosIndex": index}));
            assert!(text.lines().nth(2).unwrap().ends_with(name), "{text}");
        }
    }
}
