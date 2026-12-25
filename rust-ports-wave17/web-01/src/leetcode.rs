//! LeetCode: the daily challenge, problem search, a random problem, user statistics and a menu bar
//! countdown. Everything comes from the public GraphQL service, without signing in.
use crate::{
    kit::{self, array, number, tag, After, App, Fact, Fault, Page, Row},
    markup::{self, Doc},
    random,
    tray::{self, Menu, Source},
};
use chrono::{DateTime, Datelike, Local, Utc};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, text, View},
    web::Request,
};
use tokio::sync::Mutex;

const SERVICE: &str = "LeetCode";
/// The last category and the last filters of the random problem.
const STORE: &str = "choices";
const SEARCH_PAGE: usize = 30;
/// The service rounds `skip` down to a multiple of `limit`, so whole pages are fetched.
const RANDOM_PAGE: usize = 50;

const CATEGORIES: [(&str, &str); 7] = [
    ("", "All"),
    ("algorithms", "Algorithms"),
    ("database", "Database"),
    ("shell", "Shell"),
    ("concurrency", "Concurrency"),
    ("javascript", "JavaScript"),
    ("pandas", "pandas"),
];
const DIFFICULTIES: [(&str, &str); 4] = [("", "Any"), ("EASY", "Easy"), ("MEDIUM", "Medium"), ("HARD", "Hard")];
/// Topics are sent as slugs, which follow from the names.
const TOPICS: [&str; 24] = [
    "Array", "String", "Hash Table", "Dynamic Programming", "Math", "Sorting", "Greedy", "Depth-First Search",
    "Breadth-First Search", "Binary Search", "Tree", "Binary Tree", "Two Pointers", "Bit Manipulation", "Stack",
    "Heap (Priority Queue)", "Graph", "Backtracking", "Sliding Window", "Linked List", "Matrix", "Prefix Sum", "Trie",
    "Union Find",
];

const PROBLEM: &str = "difficulty questionFrontendId title titleSlug likes dislikes content isPaidOnly stats \
    topicTags { name } codeSnippets { lang langSlug code }";
const LIST: &str = "query($categorySlug: String, $limit: Int, $skip: Int, $filters: QuestionListFilterInput) { \
    list: questionList(categorySlug: $categorySlug, limit: $limit, skip: $skip, filters: $filters) { \
    total: totalNum data { difficulty questionFrontendId isPaidOnly title titleSlug stats } } }";
/// With a keyword: `questionList` changes the order of matches between requests, this one does not.
const PANEL: &str = "query($categorySlug: String, $limit: Int, $skip: Int, $searchKeyword: String, $filters: QuestionFilterInput) { \
    list: problemsetPanelQuestionList(categorySlug: $categorySlug, limit: $limit, skip: $skip, searchKeyword: $searchKeyword, \
    filters: $filters) { questions { difficulty questionFrontendId paidOnly title titleSlug acRate } hasMore } }";
const PROFILE: &str = "query($username: String!, $year: Int) { matchedUser(username: $username) { username githubUrl twitterUrl \
    linkedinUrl profile { realName userAvatar aboutMe countryName company school ranking reputation } submitStats { \
    acSubmissionNum { difficulty count submissions } totalSubmissionNum { difficulty count submissions } } badges { displayName } \
    userCalendar(year: $year) { streak totalActiveDays } } userContestRanking(username: $username) { attendedContestsCount rating \
    globalRanking topPercentage badge { name } } recentAcSubmissionList(username: $username, limit: 15) { id title titleSlug timestamp } }";
const TODAY: &str = "daily: activeDailyCodingChallengeQuestion { problem: question { questionFrontendId title titleSlug difficulty } }";

async fn ask(query: &str, variables: Value) -> Result<Value, Fault> {
    let body = json!({"query": query, "variables": variables});
    // Some fields are refused without these two headers.
    let request = || {
        Request::post("https://leetcode.com/graphql", body.clone())
            .header("Referer", "https://leetcode.com/")
            .header("User-Agent", "Mozilla/5.0 (compatible)")
    };
    kit::judge(kit::read(request).await?, SERVICE)
}

/// One field of the answer. Refused requests come back as HTTP 200 with an empty field.
fn field(answer: &mut Value, name: &str) -> Result<Value, Fault> {
    let found = answer.pointer_mut(&format!("/data/{name}")).map(Value::take).unwrap_or_default();
    if !found.is_null() {
        return Ok(found);
    }
    let said = ui::clean_line(text(&answer["errors"][0], "message"), 300);
    let message = if said.is_empty() { "LeetCode sent an answer without what was asked for.".into() } else { format!("LeetCode says: {said}") };
    Err(Fault::titled("Could Not Load", message))
}

type Ratings = Arc<HashMap<String, i64>>;

/// Community ratings by problem slug. Without them no rating is shown at all, because a missing
/// one would read as "Unrated".
async fn ratings(preferences: &Value) -> Option<Ratings> {
    static KEPT: Mutex<Option<(std::time::Instant, Ratings)>> = Mutex::const_new(None);
    if preferences["showProblemRatings"] == false {
        return None;
    }
    let mut kept = KEPT.lock().await;
    if let Some((at, ratings)) = kept.as_ref() {
        if at.elapsed() < Duration::from_secs(3600) {
            return Some(ratings.clone());
        }
    }
    let url = "https://raw.githubusercontent.com/zerotrac/leetcode_problem_rating/main/ratings.txt";
    let fresh = Request::get(url).send().await.ok().filter(|reply| reply.ok()).map(|reply| parse_ratings(&reply.text()));
    if let Some(fresh) = fresh.filter(|ratings| !ratings.is_empty()) {
        *kept = Some((std::time::Instant::now(), Arc::new(fresh)));
    }
    // The last known ones are better than none.
    kept.as_ref().map(|(_, ratings)| ratings.clone())
}

/// Tab-separated: rating, number, title, Chinese title, slug, contest, position.
fn parse_ratings(file: &str) -> HashMap<String, i64> {
    let line = |line: &str| {
        let columns: Vec<&str> = line.split('\t').collect();
        let rating = columns.first()?.trim().parse::<f64>().ok().filter(|rating| rating.is_finite())?;
        let slug = columns.get(4).filter(|slug| !slug.is_empty())?;
        Some(((*slug).to_owned(), rating.round() as i64))
    };
    file.lines().skip(1).filter_map(line).collect()
}

/// Null when ratings are off or could not be loaded.
fn rating(ratings: &Option<Ratings>, slug: &str) -> Value {
    match ratings {
        Some(ratings) => ratings.get(slug).map_or(json!("Unrated"), |rating| json!(rating)),
        None => Value::Null,
    }
}

fn rating_tag(rating: &Value) -> Option<(String, &'static str)> {
    match rating.as_i64() {
        Some(value) => {
            let color = match value {
                ..1200 => "green",
                1200..1600 => "yellow",
                1600..2000 => "orange",
                _ => "red",
            };
            Some((value.to_string(), color))
        }
        None => rating.as_str().map(|unrated| (unrated.to_owned(), "secondary")),
    }
}

fn color(difficulty: &str) -> &'static str {
    match difficulty {
        "Easy" => "green",
        "Medium" => "orange",
        "Hard" => "red",
        _ => "secondary",
    }
}

fn tags(difficulty: &str, rating: &Value) -> Vec<Value> {
    let rated = rating_tag(rating).map(|(value, color)| tag(value, color));
    rated.into_iter().chain([tag(difficulty, color(difficulty))]).collect()
}

fn problem_url(slug: &str) -> String {
    format!("https://leetcode.com/problems/{}/", sdk::encode_component(slug))
}

/// The statistics are JSON inside a string.
fn stats(problem: &Value) -> Value {
    serde_json::from_str(text(problem, "stats")).unwrap_or_default()
}

/// What a list needs of a problem.
fn brief(problem: &Value) -> Option<Value> {
    let slug = Some(text(problem, "titleSlug")).filter(|slug| !slug.is_empty())?;
    let difficulty = match text(problem, "difficulty") {
        "EASY" => "Easy",
        "MEDIUM" => "Medium",
        "HARD" => "Hard",
        other => other,
    };
    let rate = match number(&problem["acRate"]) {
        Some(rate) => format!("{:.1}%", rate * 100.0),
        None => text(&stats(problem), "acRate").to_owned(),
    };
    let paid = problem["isPaidOnly"] == true || problem["paidOnly"] == true;
    let title = format!("{}. {}", text(problem, "questionFrontendId"), text(problem, "title"));
    Some(json!({"id": problem["questionFrontendId"], "slug": slug, "title": title, "difficulty": difficulty, "rate": rate, "paid": paid}))
}

fn description(problem: &Value) -> String {
    if problem["isPaidOnly"] == true {
        return "*This problem is for LeetCode Premium members, so its text cannot be shown here.*".into();
    }
    Doc::html(text(problem, "content")).markdown(&markup::public)
}

/// The problem as markdown, with what the settings ask for.
fn full(problem: &Value, date: &str, rating: &Value, preferences: &Value) -> String {
    let shown = |value: &Value| number(value).map_or("–".into(), kit::grouped);
    let with_stats = preferences["showProblemStats"] != false;
    let mut header = vec![];
    if !date.is_empty() {
        header.push(format!("**🗓️ Date**: {}", ui::escape_markdown(date)));
    }
    if with_stats {
        header.push(format!("**🧠 Difficulty**: {}", ui::escape_markdown(text(problem, "difficulty"))));
        header.push(format!("**👍 Likes**: {}", shown(&problem["likes"])));
        header.push(format!("**👎 Dislikes**: {}", shown(&problem["dislikes"])));
    }
    if let Some((value, _)) = rating_tag(rating) {
        header.push(format!("**📈 Rating**: {value}"));
    }
    let title = format!("{}. {}", text(problem, "questionFrontendId"), text(problem, "title"));
    let mut parts = vec![format!("# {}", ui::escape_markdown(&title)), header.join(" | ")];
    let topics: Vec<&str> = array(&problem["topicTags"]).iter().map(|topic| text(topic, "name")).collect();
    if preferences["showTopicTags"] == true && !topics.is_empty() {
        parts.push(format!("**🏷️ Topics**: {}", ui::escape_markdown(&topics.join(", "))));
    }
    parts.push(description(problem));
    let stats = stats(problem);
    if with_stats && stats.is_object() {
        let of = |name| ui::escape_markdown(text(&stats, name));
        parts.push(format!("> **Accepted** {} | **Submissions** {} | **Accepted Rate** {}", of("totalAccepted"), of("totalSubmission"), of("acRate")));
    }
    parts.retain(|part| !part.is_empty());
    parts.join("\n\n")
}

/// The templates, the preferred language first.
fn templates(problem: &Value, preferences: &Value) -> Vec<Value> {
    let preferred = match text(preferences, "defaultLanguage") {
        "" => "python3",
        // How older versions stored it.
        "go" => "golang",
        language => language,
    };
    let mut found: Vec<Value> = array(&problem["codeSnippets"])
        .iter()
        .filter(|one| !text(one, "code").is_empty())
        .map(|one| {
            let star = if text(one, "langSlug") == preferred { "⭐ " } else { "" };
            json!({"name": format!("{star}{}", text(one, "lang")), "code": one["code"]})
        })
        .collect();
    found.sort_by_key(|one| (!text(one, "name").starts_with('⭐'), text(one, "name").to_lowercase()));
    found
}

fn topic_slug(name: &str) -> String {
    name.to_lowercase().replace(['(', ')'], "").replace(' ', "-")
}

/// Values of a form or of the store, reduced to what the form offers.
fn choices(values: &Value) -> Value {
    let one = |name: &str, known: &[(&str, &str)]| {
        let value = text(values, name);
        json!(if known.iter().any(|(slug, _)| *slug == value) { value } else { "" })
    };
    let tags = array(&values["tags"]);
    let tags: Vec<&str> = TOPICS.into_iter().filter(|topic| tags.iter().any(|tag| tag == topic)).collect();
    json!({
        "difficulty": one("difficulty", &DIFFICULTIES),
        "categorySlug": one("categorySlug", &CATEGORIES),
        "tags": tags,
        "excludePremium": values["excludePremium"] == true,
    })
}

fn filters(choices: &Value) -> Value {
    let mut filters = json!({});
    if !text(choices, "difficulty").is_empty() {
        filters["difficulty"] = choices["difficulty"].clone();
    }
    let tags: Vec<String> = array(&choices["tags"]).iter().filter_map(Value::as_str).map(topic_slug).collect();
    if !tags.is_empty() {
        filters["tags"] = json!(tags);
    }
    filters
}

async fn listed(category: &str, skip: usize, limit: usize, filters: Value) -> Result<Value, Fault> {
    let variables = json!({"categorySlug": category, "skip": skip, "limit": limit, "filters": filters});
    field(&mut ask(LIST, variables).await?, "list")
}

fn count(value: &Value) -> usize {
    value.as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0)
}

/// How many problems match, and how many of these are for premium members only. The service can
/// count premium problems but not leave them out.
async fn counted(choices: &Value) -> Result<(usize, usize), Fault> {
    let category = text(choices, "categorySlug");
    let all = listed(category, 0, 1, filters(choices));
    if choices["excludePremium"] != true {
        return Ok((count(&all.await?["total"]), 0));
    }
    let mut only = filters(choices);
    only["premiumOnly"] = json!(true);
    let (all, premium) = tokio::try_join!(all, listed(category, 0, 1, only))?;
    Ok((count(&all["total"]), count(&premium["total"])))
}

/// Every matching problem is equally likely: a draw that hits an unwanted one is repeated.
async fn pick(choices: &Value, total: usize) -> Result<Value, Fault> {
    let mut pages: HashMap<usize, Value> = HashMap::new();
    for _ in 0..1000 {
        let target = random::below(total)?;
        let skip = target - target % RANDOM_PAGE;
        if !pages.contains_key(&skip) {
            if pages.len() == 12 {
                break;
            }
            pages.insert(skip, listed(text(choices, "categorySlug"), skip, RANDOM_PAGE, filters(choices)).await?);
        }
        let hit = pages.get(&skip).and_then(|page| brief(&page["data"][target - skip]));
        if let Some(problem) = hit.filter(|one| choices["excludePremium"] != true || one["paid"] == false) {
            return Ok(problem);
        }
    }
    Err(Fault::titled("Nothing Picked", "Almost every matching problem is for premium members. Try again or loosen the filters."))
}

async fn problem(slug: &str) -> Result<Value, Fault> {
    let query = format!("query($titleSlug: String!) {{ problem: question(titleSlug: $titleSlug) {{ {PROBLEM} }} }}");
    field(&mut ask(&query, json!({"titleSlug": slug})).await?, "problem")
}

/// With the settings of this call.
struct LeetCode<'a> {
    command: &'a str,
    preferences: &'a Value,
}

impl LeetCode<'_> {
    async fn load_problem(&self, screen: &mut Value) -> Result<(), Fault> {
        let slug = text(screen, "slug").to_owned();
        let load = async {
            if !slug.is_empty() {
                return Ok((problem(&slug).await?, String::new()));
            }
            let query = format!("query {{ daily: activeDailyCodingChallengeQuestion {{ date problem: question {{ {PROBLEM} }} }} }}");
            let mut daily = field(&mut ask(&query, json!({})).await?, "daily")?;
            Ok::<_, Fault>((daily["problem"].take(), text(&daily, "date").to_owned()))
        };
        let (loaded, ratings) = tokio::join!(load, ratings(self.preferences));
        let (problem, date) = loaded?;
        let slug = text(&problem, "titleSlug");
        if slug.is_empty() {
            return Err("LeetCode sent an answer without a problem.".into());
        }
        screen["markdown"] = json!(full(&problem, &date, &rating(&ratings, slug), self.preferences));
        screen["templates"] = json!(templates(&problem, self.preferences));
        screen["paid"] = json!(problem["isPaidOnly"] == true);
        screen["url"] = json!(problem_url(slug));
        Ok(())
    }

    /// One page of the search.
    async fn page(&self, screen: &Value, skip: usize) -> Result<(Vec<Value>, bool), Fault> {
        let (query, category) = (text(screen, "query").trim(), text(screen, "category"));
        let found = async {
            if query.is_empty() {
                let list = listed(category, skip, SEARCH_PAGE, json!({})).await?;
                let more = skip + SEARCH_PAGE < count(&list["total"]);
                return Ok((array(&list["data"]).iter().filter_map(brief).collect::<Vec<_>>(), more));
            }
            let filters = json!({"filterCombineType": "ALL"});
            let variables = json!({"categorySlug": category, "skip": skip, "limit": SEARCH_PAGE, "searchKeyword": query, "filters": filters});
            let list = field(&mut ask(PANEL, variables).await?, "list")?;
            Ok::<_, Fault>((array(&list["questions"]).iter().filter_map(brief).collect(), list["hasMore"] == true))
        };
        let (found, ratings) = tokio::join!(found, ratings(self.preferences));
        let (mut problems, more) = found?;
        for problem in &mut problems {
            problem["rating"] = rating(&ratings, text(problem, "slug"));
        }
        // An empty page would be asked for again and again.
        let more = more && !problems.is_empty();
        Ok((problems, more))
    }

    async fn load_pick(&self, screen: &mut Value) -> Result<(), Fault> {
        let choices = screen["choices"].clone();
        let (total, premium) = counted(&choices).await?;
        screen["none"] = match (total, total.saturating_sub(premium)) {
            (0, _) => json!("empty"),
            (_, 0) => json!("premium"),
            _ => Value::Null,
        };
        if !screen["none"].is_null() {
            return Ok(());
        }
        let picked = pick(&choices, total).await?;
        let ratings = ratings(self.preferences);
        let ((), ratings) = tokio::join!(self.load_description(screen, text(&picked, "slug")), ratings);
        screen["rating"] = rating(&ratings, text(&picked, "slug"));
        screen["picked"] = picked;
        Ok(())
    }

    /// The pick is shown even when its text could not be loaded.
    async fn load_description(&self, screen: &mut Value, slug: &str) {
        match problem(slug).await {
            Ok(problem) => {
                let topics: Vec<&str> = array(&problem["topicTags"]).iter().map(|topic| text(topic, "name")).collect();
                screen["topics"] = if self.preferences["showTopicTags"] == true { json!(topics) } else { Value::Null };
                screen["description"] = json!(description(&problem));
                screen["problemFault"] = Value::Null;
            }
            Err(fault) => {
                screen["topics"] = Value::Null;
                screen["description"] = Value::Null;
                screen["problemFault"] = json!(fault.message);
            }
        }
    }

    async fn load_profile(&self, screen: &mut Value) -> Result<(), Fault> {
        let name = text(screen, "username").to_owned();
        if name.is_empty() {
            return Err(Fault::setup("No Username", "Type a username after the command, or set yours in the extension settings."));
        }
        let mut answer = ask(PROFILE, json!({"username": name, "year": Local::now().year()})).await?;
        if answer["data"]["matchedUser"].is_null() {
            let said = text(&answer["errors"][0], "message");
            if answer["data"].is_null() || !(said.is_empty() || said.contains("does not exist")) {
                field(&mut answer, "matchedUser")?;
            }
            return Err(Fault::titled("User Not Found", format!("LeetCode has no user named {name}.")));
        }
        screen["data"] = answer["data"].take();
        Ok(())
    }

    /// The list of submissions does not say how hard the problems are. The list is still useful
    /// without that.
    async fn load_recent(&self, screen: &mut Value) {
        let slugs: Vec<String> = array(&screen["submissions"]).iter().map(|one| text(one, "titleSlug").to_owned()).collect();
        let fields: Vec<String> =
            slugs.iter().enumerate().map(|(index, slug)| format!("q{index}: question(titleSlug: {}) {{ difficulty }}", json!(slug))).collect();
        let query = format!("query {{ {} }}", fields.join(" "));
        let asked = async { if slugs.is_empty() { Value::Null } else { ask(&query, json!({})).await.unwrap_or_default() } };
        let (answer, ratings) = tokio::join!(asked, ratings(self.preferences));
        for (index, one) in screen["submissions"].as_array_mut().into_iter().flatten().enumerate() {
            if one.is_object() {
                one["difficulty"] = answer["data"][format!("q{index}")]["difficulty"].clone();
                one["rating"] = rating(&ratings, &slugs[index]);
            }
        }
    }
}

impl App for LeetCode<'_> {
    fn home(&self, payload: &Value) -> Value {
        match self.command {
            "problem-search" => json!({"kind": "search", "server": true, "query": ""}),
            "random-problem" => json!({"kind": "form"}),
            "user-profile" => {
                let given = text(&payload["argumentValues"], "username").trim();
                let name = if given.is_empty() { text(self.preferences, "username").trim() } else { given };
                json!({"kind": "profile", "username": ui::clean_line(name.trim_start_matches('@'), 100)})
            }
            _ => json!({"kind": "problem"}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "problem" => self.load_problem(screen).await?,
            "pick" => self.load_pick(screen).await?,
            "profile" => self.load_profile(screen).await?,
            "recent" => self.load_recent(screen).await,
            "form" => screen["choices"] = choices(&sdk::read_store(ctx, STORE).await?["random"]),
            _ => {
                if screen["category"].is_null() {
                    let saved = sdk::read_store(ctx, STORE).await?["category"].take();
                    screen["category"] = json!(CATEGORIES.iter().find(|(slug, _)| saved == *slug).map_or("", |(slug, _)| slug));
                }
                let (problems, more) = self.page(screen, 0).await?;
                screen["problems"] = json!(problems);
                screen["more"] = json!(more);
                screen["skip"] = json!(SEARCH_PAGE);
            }
        }
        Ok(())
    }

    async fn more(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] != "search" || screen["more"] != true {
            return Ok(());
        }
        let skip = count(&screen["skip"]);
        let (found, more) = self.page(screen, skip).await?;
        let mut problems = array(&screen["problems"]).to_vec();
        // Pages overlap when a problem is added meanwhile.
        let fresh: Vec<Value> = found.into_iter().filter(|one| !problems.iter().any(|old| old["id"] == one["id"])).collect();
        problems.extend(fresh);
        screen["problems"] = json!(problems);
        screen["more"] = json!(more);
        screen["skip"] = json!(skip + SEARCH_PAGE);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "problem" => draw_problem(screen, view),
            "form" => draw_form(screen, view),
            "pick" => draw_pick(screen, view),
            "profile" => draw_profile(screen, view),
            "recent" => draw_recent(screen, view),
            _ => self.draw_search(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "category" => {
                let wanted = text(&payload["formValues"], "value");
                let slug = CATEGORIES.iter().find(|(slug, _)| *slug == wanted).map_or("", |(slug, _)| slug);
                screen["category"] = json!(slug);
                keep(ctx, "category", json!(slug)).await?;
                Ok(After::Reload)
            }
            "pick" => {
                let choices = choices(&payload["formValues"]);
                screen["choices"] = choices.clone();
                keep(ctx, "random", choices.clone()).await?;
                Ok(After::Push(json!({"kind": "pick", "choices": choices})))
            }
            "describe" => {
                let slug = text(&screen["picked"], "slug").to_owned();
                self.load_description(screen, &slug).await;
                Ok(After::Redraw)
            }
            _ => Ok(After::Redraw),
        }
    }
}

async fn keep(ctx: &ExtensionContext, name: &'static str, value: Value) -> Result<(), String> {
    kit::change(ctx, STORE, move |store| {
        if !store.is_object() {
            *store = json!({});
        }
        store[name] = value;
        Ok(())
    })
    .await
}

fn preview(view: &mut View, title: &str, slug: &str) -> String {
    view.action(title, "push", json!({"kind": "problem", "slug": slug}))
}

fn draw_problem(screen: &Value, view: &mut View) -> Page {
    let markdown = text(screen, "markdown");
    let mut ids = view.link_actions("Open in Browser", "Copy Link to Clipboard", text(screen, "url"));
    if screen["paid"] != true {
        ids.push(view.action("Copy Problem to Clipboard", "copy", markdown));
        kit::shortcut(view, "c");
    }
    for template in array(&screen["templates"]) {
        ids.push(view.action(&format!("Copy Code Template: {}", text(template, "name")), "copy", text(template, "code")));
    }
    ids.push(kit::refresh(view));
    let title = if text(screen, "slug").is_empty() { "LeetCode Daily Challenge" } else { "LeetCode Problem" };
    Page::new(title, kit::detail(markdown, vec![], ids))
}

fn draw_form(screen: &Value, view: &mut View) -> Page {
    let saved = &screen["choices"];
    let pairs = |known: &[(&str, &str)]| json!({"options": known});
    let topics: Vec<[&str; 2]> = TOPICS.iter().map(|topic| [*topic, *topic]).collect();
    let fields = vec![
        kit::field("Dropdown", "difficulty", "Difficulty", screen, saved["difficulty"].clone(), pairs(&DIFFICULTIES)),
        kit::field("Dropdown", "categorySlug", "Category", screen, saved["categorySlug"].clone(), pairs(&CATEGORIES)),
        kit::field("TagPicker", "tags", "Topic Tags", screen, saved["tags"].clone(), json!({"options": topics})),
        kit::field("Checkbox", "excludePremium", "Premium", screen, saved["excludePremium"].clone(), json!({"label": "Leave out premium problems"})),
    ];
    let ids = vec![view.submit("Pick Random Problem", "pick", Value::Null)];
    Page::new("Pick a Random Problem", kit::form(fields, ids))
}

fn draw_pick(screen: &Value, view: &mut View) -> Page {
    let title = "Random LeetCode Problem";
    let again = view.action("Pick Another", "refresh", Value::Null);
    let nothing = match text(screen, "none") {
        "empty" => "# No Matches\n\nNo problem matches these filters. Go back and loosen them.",
        "premium" => "# Only Premium Problems\n\nEvery problem that matches is for premium members. Go back, then include these or loosen the filters.",
        _ => "",
    };
    if !nothing.is_empty() {
        return Page::new(title, kit::detail(nothing, vec![], vec![again]));
    }
    let picked = &screen["picked"];
    let (slug, difficulty, fault) = (text(picked, "slug"), text(picked, "difficulty"), text(screen, "problemFault"));
    let url = problem_url(slug);
    let mut ids = vec![again];
    let mut markdown = format!("# {}\n\n{}", ui::escape_markdown(text(picked, "title")), text(screen, "description"));
    if !fault.is_empty() {
        markdown.push_str(&format!("> The description could not be loaded. {}\n>\n> Choose **Reload Description** to try again.", ui::escape_markdown(fault)));
        ids.push(view.action("Reload Description", "describe", Value::Null));
    }
    ids.push(view.action("Open in Browser", "open", url.clone()));
    ids.push(preview(view, "Preview Full Problem", slug));
    ids.push(view.action("Copy Link", "copy", url));
    let topics = array(&screen["topics"]).iter().filter_map(Value::as_str).map(|topic| (topic.to_owned(), "secondary"));
    let facts = vec![
        Fact::Tags("Difficulty", vec![(difficulty.to_owned(), color(difficulty))]),
        Fact::Tags("Rating", rating_tag(&screen["rating"]).into_iter().collect()),
        Fact::label("Acceptance", text(picked, "rate")),
        Fact::label("Premium", if picked["paid"] == true { "Yes" } else { "No" }),
        Fact::Tags("Topics", topics.collect()),
    ];
    Page::new(title, kit::detail(&markdown, facts, ids))
}

/// `https://github.com/foo` as `@foo`.
fn handle_of(url: &str) -> String {
    let last = url.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
    if last.is_empty() { "Open".into() } else { format!("@{last}") }
}

fn draw_profile(screen: &Value, view: &mut View) -> Page {
    let (user, contest, recent) = (&screen["data"]["matchedUser"], &screen["data"]["userContestRanking"], &screen["data"]["recentAcSubmissionList"]);
    let (profile, name) = (&user["profile"], text(user, "username"));
    let count = |list: &str, difficulty: &str, what: &str| {
        let row = array(&user["submitStats"][list]).iter().find(|row| row["difficulty"] == difficulty);
        row.and_then(|row| number(&row[what])).unwrap_or(0.0)
    };
    let solved = ["Easy", "Medium", "Hard", "All"].map(|difficulty| kit::grouped(count("acSubmissionNum", difficulty, "count")));
    let tries = count("totalSubmissionNum", "All", "submissions");
    let rate = if tries > 0.0 { format!("{:.1}%", count("acSubmissionNum", "All", "submissions") / tries * 100.0) } else { "N/A".into() };

    let escaped = |value: &str| ui::escape_markdown(&ui::clean_line(value, 2000));
    let real = text(profile, "realName");
    let avatar = markup::public(text(profile, "userAvatar")).map(|url| format!("![]({})", url.replace('(', "%28").replace(')', "%29")));
    let country = Some(escaped(text(profile, "countryName"))).filter(|country| !country.is_empty());
    let parts = [
        avatar.unwrap_or_default(),
        format!("# {}", escaped(if real.is_empty() { name } else { real })),
        format!("**@{}**{}", escaped(name), country.map(|country| format!(" · {country}")).unwrap_or_default()),
        Some(escaped(text(profile, "aboutMe"))).filter(|about| !about.is_empty()).map(|about| format!("> {about}")).unwrap_or_default(),
        "## Problems Solved".into(),
        format!("| 🟢 Easy | 🟠 Medium | 🔴 Hard | Σ Total |\n| --- | --- | --- | --- |\n| {} |", solved.join(" | ")),
        format!("**Acceptance Rate:** {rate}"),
    ];
    let markdown = parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n");

    let ranked = |value: &Value| number(value).filter(|n| *n > 0.0).map_or("N/A".into(), |n| format!("#{}", kit::grouped(n)));
    let plain = |value: &Value| kit::grouped(number(value).unwrap_or(0.0));
    let mut facts = vec![
        Fact::label("Global Ranking", ranked(&profile["ranking"])),
        Fact::label("Reputation", plain(&profile["reputation"])),
        Fact::label("Company", text(profile, "company")),
        Fact::label("School", text(profile, "school")),
        Fact::Line,
    ];
    if contest.is_object() {
        let badge = text(&contest["badge"], "name");
        facts.extend([
            Fact::label("Contest Rating", number(&contest["rating"]).map_or("N/A".into(), |n| format!("{n:.0}"))),
            Fact::Tags("Contest Badge", if badge.is_empty() { vec![] } else { vec![(badge.to_owned(), "yellow")] }),
            Fact::label("Global Contest Rank", ranked(&contest["globalRanking"])),
            Fact::label("Top %", number(&contest["topPercentage"]).map_or("N/A".into(), |n| format!("{n:.1}%"))),
            Fact::label("Contests Attended", plain(&contest["attendedContestsCount"])),
        ]);
    } else {
        facts.push(Fact::label("Contest Rating", "No contests"));
    }
    facts.extend([
        Fact::Line,
        Fact::label("Current Streak", format!("{} days", plain(&user["userCalendar"]["streak"]))),
        Fact::label("Active Days (this year)", plain(&user["userCalendar"]["totalActiveDays"])),
        Fact::Line,
    ]);
    for (title, key) in [("GitHub", "githubUrl"), ("Twitter", "twitterUrl"), ("LinkedIn", "linkedinUrl")] {
        facts.push(Fact::link(title, &handle_of(text(user, key)), text(user, key)));
    }
    let badges = array(&user["badges"]).iter().take(6).map(|badge| (text(badge, "displayName").to_owned(), "purple"));
    facts.extend([Fact::Line, Fact::Tags("Badges", badges.collect())]);

    let mut ids = vec![];
    if !array(recent).is_empty() {
        ids.push(view.action("View Recent Submissions", "push", json!({"kind": "recent", "username": name, "submissions": recent})));
    }
    ids.push(view.action("Open Profile", "open", format!("https://leetcode.com/{}/", sdk::encode_component(name))));
    ids.push(view.action("Copy Username", "copy", name));
    ids.push(kit::refresh(view));
    Page::new(format!("{name} · LeetCode"), kit::detail(&markdown, facts, ids))
}

fn draw_recent(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for (index, one) in array(&screen["submissions"]).iter().enumerate() {
        let (slug, difficulty) = (text(one, "titleSlug"), text(one, "difficulty"));
        let at = number(&one["timestamp"]).and_then(|seconds| DateTime::from_timestamp(seconds as i64, 0));
        let at = at.map(|at| at.with_timezone(&Local).format("%d %b %Y %H:%M").to_string()).unwrap_or_default();
        let mut accessories = tags(difficulty, &one["rating"]);
        accessories.push(kit::note(at));
        let actions = vec![preview(view, "Preview Problem", slug), view.action("Open Problem in Browser", "open", problem_url(slug))];
        rows.push(Row { id: &format!("s-{index}"), title: text(one, "title"), accessories, actions, ..Row::default() }.build());
    }
    let title = format!("{} · Recent Accepted", text(screen, "username"));
    Page::new(title, kit::list(rows, json!({"searchBarPlaceholder": "Filter recent submissions"})))
}

impl LeetCode<'_> {
    fn draw_search(&self, screen: &Value, view: &mut View) -> Page {
        let with_stats = self.preferences["showProblemStats"] != false;
        let mut rows = vec![];
        for problem in array(&screen["problems"]) {
            let slug = text(problem, "slug");
            let url = problem_url(slug);
            let mut accessories = if problem["paid"] == true { vec![kit::note("🔒")] } else { vec![] };
            accessories.extend(tags(if with_stats { text(problem, "difficulty") } else { "" }, &problem["rating"]));
            let mut actions = vec![preview(view, "Preview Problem", slug)];
            actions.extend(view.link_actions("Open in Browser", "Copy Link to Clipboard", &url));
            let subtitle = if with_stats { text(problem, "rate") } else { "" };
            rows.push(Row { id: slug, title: text(problem, "title"), subtitle, accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let refresh = kit::refresh(view);
            rows.push(ui::empty("List.EmptyView", "No Results Found", "Try other words or another category.", &[refresh]));
        }
        let mut root = kit::list(rows, kit::searching(text(screen, "query"), "Search LeetCode problems"));
        root["props"]["searchBarAccessory"] = view.dropdown("Select Category", text(screen, "category"), "category", CATEGORIES.into_iter());
        root["props"]["pagination"] = json!({"hasMore": screen["more"] == true, "pageSize": SEARCH_PAGE});
        Page::new("Search LeetCode Problems", root)
    }
}

/// The countdown to the next daily challenge, which starts at midnight UTC.
pub struct Today;

fn time_left(now: DateTime<Utc>) -> String {
    let minutes = (86_400 - now.timestamp().rem_euclid(86_400)) / 60;
    if minutes >= 60 { format!("{}h {}m", minutes / 60, minutes % 60) } else { format!("{minutes}m") }
}

fn today(data: &Value, tracked: bool, now: DateTime<Utc>) -> Menu {
    let problem = &data["daily"]["problem"];
    let slug = text(problem, "titleSlug");
    let midnight = now.timestamp() - now.timestamp().rem_euclid(86_400);
    let done = |one: &Value| one["titleSlug"] == slug && number(&one["timestamp"]).is_some_and(|at| at >= midnight as f64);
    let solved = !slug.is_empty() && array(&data["recentAcSubmissionList"]).iter().any(done);
    let left = time_left(now);
    let mut menu = match solved {
        true => Menu::named("✓", "LeetCode Daily Challenge · Solved"),
        false => Menu::named(&left, &format!("LeetCode Daily Challenge · {left} left")),
    };
    let url = if slug.is_empty() { "https://leetcode.com/problemset/".into() } else { problem_url(slug) };
    if slug.is_empty() {
        menu.label("Could not load today's problem");
    } else {
        let title = format!("{}. {} · {}", text(problem, "questionFrontendId"), text(problem, "title"), text(problem, "difficulty"));
        menu.action(&title, json!({"open": url}));
    }
    menu.separator();
    match (tracked, solved) {
        (false, _) => menu.action("Set your username to track status", json!({"tray": "settings"})),
        (true, true) => menu.label("Solved today"),
        (true, false) => menu.label("Not solved yet"),
    }
    menu.separator();
    menu.action("Open Problem in Browser", json!({"open": url}));
    menu
}

impl Source for Today {
    const KEY: &'static str = "daily-challenge";
    const NAME: &'static str = "LeetCode Daily Challenge";
    const EVERY: Duration = Duration::from_secs(15 * 60);

    async fn build(preferences: &Value) -> Result<Menu, String> {
        let name = text(preferences, "username").trim();
        let answer = if name.is_empty() {
            ask(&format!("query {{ {TODAY} }}"), json!({})).await?
        } else {
            let recent = "recentAcSubmissionList(username: $username, limit: 20) { titleSlug timestamp }";
            ask(&format!("query($username: String!) {{ {TODAY} {recent} }}"), json!({"username": name})).await?
        };
        Ok(today(&answer["data"], !name.is_empty(), Utc::now()))
    }

    async fn clicked(ctx: &ExtensionContext, data: &Value) -> Result<(), String> {
        kit::open(ctx, text(data, "open")).await
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    if command == "potd-menu-bar" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        return tray::enable::<Today>(ctx, json!({"username": preferences["username"]})).await;
    }
    kit::serve(&LeetCode { command, preferences }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    #[test]
    fn ratings_are_read_line_by_line() {
        let file = "Rating\tID\tTitle\tZH\tSlug\tContest\tIndex\n1199.5\t1\tA\tа\ta-b\tw\tQ1\nx\t2\tB\tб\tb\nNaN\t3\tC\tв\tc\n900\t4\n2100.4\t5\tE\tд\te\tw\tQ2\r\n";
        assert_eq!(parse_ratings(file), HashMap::from([("a-b".into(), 1200), ("e".into(), 2100)]));
        let colors = [json!(1199), json!(1200), json!(1600), json!(2000), json!("Unrated")].map(|r| rating_tag(&r).unwrap().1);
        assert_eq!(colors, ["green", "yellow", "orange", "red", "secondary"]);
        assert_eq!(rating_tag(&rating(&None, "a-b")), None);
    }

    #[test]
    fn topics_become_slugs() {
        assert_eq!(topic_slug("Heap (Priority Queue)"), "heap-priority-queue");
        assert_eq!(topic_slug("Depth-First Search"), "depth-first-search");
        let chosen = choices(&json!({"difficulty": "HARD", "categorySlug": null, "tags": ["Two Pointers", "x"], "excludePremium": true}));
        assert_eq!(chosen, json!({"difficulty": "HARD", "categorySlug": "", "tags": ["Two Pointers"], "excludePremium": true}));
        assert_eq!(filters(&chosen), json!({"difficulty": "HARD", "tags": ["two-pointers"]}));
        assert_eq!(filters(&choices(&Value::Null)), json!({}));
    }

    #[test]
    fn the_day_ends_at_midnight_utc() {
        assert_eq!(time_left(at("2026-01-02T00:00:00Z")), "24h 0m");
        assert_eq!(time_left(at("2026-01-02T21:29:30Z")), "2h 30m");
        assert_eq!(time_left(at("2026-01-02T23:59:01Z")), "0m");
        let now = at("2026-01-02T10:00:00Z");
        let data = |slug: &str, time: &str| {
            json!({"daily": {"problem": {"titleSlug": "two-sum", "title": "Two Sum", "questionFrontendId": "1", "difficulty": "Easy"}},
                "recentAcSubmissionList": [{"titleSlug": slug, "timestamp": at(time).timestamp().to_string()}]})
        };
        assert_eq!(today(&data("two-sum", "2026-01-02T00:00:00Z"), true, now).title, "✓");
        for open in [data("two-sum", "2026-01-01T23:59:59Z"), data("other", "2026-01-02T09:00:00Z"), Value::Null] {
            assert_eq!(today(&open, true, now).title, "14h 0m");
        }
    }

    #[test]
    fn a_problem_follows_the_settings() {
        let problem = json!({"questionFrontendId": "1", "title": "Two Sum", "difficulty": "Easy", "likes": 1234, "content": "<p>n &lt;= 10<sup>4</sup></p>",
            "stats": "{\"totalAccepted\":\"1M\",\"totalSubmission\":\"2M\",\"acRate\":\"50%\"}", "topicTags": [{"name": "Array"}],
            "codeSnippets": [{"lang": "C++", "langSlug": "cpp", "code": "a"}, {"lang": "Go", "langSlug": "golang", "code": "b"}]});
        let all = full(&problem, "2026-01-02", &json!(1500), &json!({"showTopicTags": true}));
        for part in ["# 1\\. Two Sum", "1,234", "**📈 Rating**: 1500", "Array", "10^4", "**Accepted** 1M"] {
            assert!(all.contains(part), "{part} in {all}");
        }
        let bare = full(&problem, "", &Value::Null, &json!({"showProblemStats": false}));
        assert_eq!(bare, "# 1\\. Two Sum\n\nn \\<= 10^4");
        let names = |language: &str| templates(&problem, &json!({"defaultLanguage": language})).iter().map(|t| text(t, "name").to_owned()).collect::<Vec<_>>();
        assert_eq!((names("go"), names("rust")), (vec!["⭐ Go".into(), "C++".into()], vec!["C++".into(), "Go".into()]));
        assert!(full(&json!({"isPaidOnly": true, "content": null}), "", &Value::Null, &json!({})).contains("Premium"));
    }
}
