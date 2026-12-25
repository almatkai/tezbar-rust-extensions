//! Reading the official Threads API with the user's own access token: the profile, the posts,
//! their numbers and the replies to a post. Nothing here changes anything on Threads.
use crate::kit::{self, array, int, show, text, Fault};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::{Arc, Mutex}};
use tezbar_port_kit::{ui, web::Request};

pub const SITE: &str = "https://www.threads.com";
const API: &str = "https://graph.threads.net/v1.0";
/// Where Meta explains how to get a token.
const TOKEN_HELP: &str = "https://developers.facebook.com/docs/threads/get-started/get-access-tokens-and-permissions";
/// The API has no numbers from before 13 April 2024 and refuses to look for them.
const FIRST_DAY: i64 = 1_712_991_600;
/// Pages of 100 posts. Reposts are left out, so an account that only reposts needs an end too.
const POST_PAGES: usize = 25;
const REPLY_PAGES: usize = 100;
pub const METRICS: [&str; 6] = ["views", "likes", "replies", "reposts", "quotes", "shares"];

#[derive(Clone, Debug, PartialEq)]
pub enum Trouble {
    Expired,
    Limited,
    /// The token lacks a permission, which is named when the request tells which.
    Permission(&'static str),
    /// This one item is refused; others may work.
    Refused(String),
    /// Anything that would hit every other request too.
    Other(String),
}

impl From<Trouble> for Fault {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::Expired => Fault::setup("Threads Access Token Expired", "Threads no longer accepts this token. Create a new one with Meta and enter it in the extension settings.").page("How to Get an Access Token", TOKEN_HELP),
            Trouble::Limited => Fault::titled("Threads Limits Requests", "Threads allows no more requests for this token at the moment. Try again in a little while."),
            Trouble::Permission(name) => {
                let which = if name.is_empty() { "a permission".into() } else { format!("the permission {name}") };
                Fault::setup("Token Lacks a Permission", format!("Threads asks for {which}. Create a new token with threads_basic, threads_manage_insights and threads_read_replies, and enter it in the extension settings.")).page("How to Get an Access Token", TOKEN_HELP)
            }
            Trouble::Refused(said) | Trouble::Other(said) => Fault::titled("Threads Did Not Answer as Expected", said),
        }
    }
}

pub fn token_needed() -> Fault {
    Fault::setup("Threads Access Token Needed", "Enter your own long-lived Threads access token in the extension settings. You create it with Meta, for an app of your own.").page("How to Get an Access Token", TOKEN_HELP)
}

/// What a failed answer means.
fn judge(path: &str, status: u16, answer: &Value, token: &str) -> Trouble {
    let error = &answer["error"];
    let code = error["code"].as_i64().unwrap_or(0);
    let said = ui::clean_line(&text(error, "message").replace(token, "…"), 300);
    let named = said.split_once("threads_").is_some_and(|(_, rest)| rest.split_once(' ').is_some_and(|(_, next)| next.starts_with("permission")));
    match (status, code) {
        (_, 190) => Trouble::Expired,
        (429, _) | (_, 4 | 17 | 32 | 613) => Trouble::Limited,
        _ if code == 10 || (200..300).contains(&code) || named => Trouble::Permission(if path.ends_with("/conversation") {
            "threads_read_replies"
        } else if path.ends_with("insights") {
            "threads_manage_insights"
        } else {
            ""
        }),
        _ => {
            let said = if said.is_empty() { format!("Threads answered with HTTP {status}.") } else { format!("Threads said: {said}") };
            let passing = error["is_transient"] == true || code == 2;
            if (400..500).contains(&status) && !passing { Trouble::Refused(said) } else { Trouble::Other(said) }
        }
    }
}

/// `None` for an item that Threads refuses, so that one post cannot spoil the whole list.
fn unless_refused<T>(result: Result<T, Trouble>) -> Result<Option<T>, Trouble> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(Trouble::Refused(_)) => Ok(None),
        Err(trouble) => Err(trouble),
    }
}

/// The time in an answer, such as "2026-03-05T14:30:00+0000".
pub fn moment(raw: &str) -> Option<DateTime<Utc>> {
    let at = DateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%z").or_else(|_| DateTime::parse_from_rfc3339(raw)).ok()?;
    Some(at.with_timezone(&Utc))
}

/// Date and time where the user is.
pub fn when(at: DateTime<Utc>) -> String {
    at.with_timezone(&Local).format("%b %-d, %Y %H:%M").to_string()
}

pub fn day(at: DateTime<Utc>) -> String {
    at.with_timezone(&Local).format("%b %-d, %Y").to_string()
}

/// The first line of a post that is not empty.
pub fn headline(post: &str, max_chars: usize) -> String {
    let line = post.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("(No text)");
    kit::clip(line, max_chars)
}

/// 12345 becomes "12,345"; a number that Threads does not give is a dash.
pub fn plain(value: &Value) -> String {
    value.as_i64().map_or("–".into(), kit::thousands)
}

/// 12345 becomes "12.3K".
pub fn compact(number: i64) -> String {
    if number.unsigned_abs() < 1000 {
        return number.to_string();
    }
    // Counted in tenths, so rounding up to the next unit is noticed.
    let mut tenths = number.unsigned_abs().saturating_mul(10);
    let mut unit = "";
    for next in ["K", "M", "B"] {
        tenths = tenths.saturating_add(500) / 1000;
        unit = next;
        if tenths < 10_000 {
            break;
        }
    }
    let sign = if number < 0 { "-" } else { "" };
    let (whole, tenth) = (tenths / 10, tenths % 10);
    if tenth == 0 { format!("{sign}{whole}{unit}") } else { format!("{sign}{whole}.{tenth}{unit}") }
}

fn metric<'a>(answer: &'a Value, name: &str) -> &'a Value {
    array(&answer["data"]).iter().find(|metric| metric["name"] == name).unwrap_or(&Value::Null)
}

/// The total of a number, or the sum of its days.
fn total(answer: &Value, name: &str) -> i64 {
    let metric = metric(answer, name);
    if metric["total_value"].is_object() {
        return int(&metric["total_value"]["value"]).unwrap_or(0);
    }
    array(&metric["values"]).iter().filter_map(|entry| int(&entry["value"])).fold(0, i64::saturating_add)
}

/// Goes on only when the answer also names a next page: the cursor alone can lead nowhere.
fn cursor(answer: &Value) -> Option<String> {
    answer["paging"]["next"].as_str()?;
    answer["paging"]["cursors"]["after"].as_str().filter(|after| !after.is_empty()).map(str::to_owned)
}

pub fn posts_in(answer: &Value) -> Vec<Value> {
    let known = |post: &&Value| post["media_type"] != "REPOST_FACADE" && moment(text(post, "timestamp")).is_some();
    let slim = |post: &Value| {
        let id = plain_id(post)?;
        Some(json!({
            "id": id, "text": ui::bounded(text(post, "text"), 8000), "at": text(post, "timestamp"),
            "kind": show(&post["media_type"]), "link": kit::picture(&post["permalink"]),
        }))
    };
    array(&answer["data"]).iter().filter(known).filter_map(slim).collect()
}

/// An id that is safe to put into a path.
fn plain_id(item: &Value) -> Option<String> {
    let id = show(&item["id"]);
    (!id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')).then_some(id)
}

pub fn period(days: &str) -> i64 {
    days.parse().ok().filter(|days| [7, 14, 30, 90].contains(days)).unwrap_or(30)
}

/// The replies to a post, without those that must not take part in a giveaway.
#[derive(Default)]
pub struct Replies {
    /// `{id, user, text, at, link}`
    pub list: Vec<Value>,
    /// The end was not reached.
    pub cut: bool,
    /// Threads does not say who wrote them, because the account is private.
    pub private: usize,
    /// Hidden by the owner, or from accounts that are blocked or restricted.
    pub hidden: usize,
}

impl Replies {
    /// Takes over one page.
    fn add(&mut self, answer: &Value, seen: &mut BTreeSet<String>) {
        for reply in array(&answer["data"]) {
            let Some(id) = plain_id(reply).filter(|id| seen.insert(id.clone())) else { continue };
            let (user, at) = (show(&reply["username"]), text(reply, "timestamp"));
            if ["HIDDEN", "COVERED", "BLOCKED", "RESTRICTED"].contains(&text(reply, "hide_status")) {
                self.hidden += 1;
            } else if user.is_empty() || moment(at).is_none() {
                self.private += 1;
            } else {
                self.list.push(json!({"id": id, "user": user, "text": ui::bounded(text(reply, "text"), 8000), "at": at, "link": kit::picture(&reply["permalink"])}));
            }
        }
    }
}

#[derive(Clone)]
pub struct Client {
    token: String,
}

impl Client {
    pub fn new(token: String) -> Self {
        Self { token }
    }

    async fn get(&self, path: &str, pairs: &[(&str, &str)]) -> Result<Value, Trouble> {
        let request = Request::get(kit::address(&format!("{API}{path}"), pairs)).bearer(&self.token).timeout(20);
        let reply = request.send().await.map_err(Trouble::Other)?;
        let answer = reply.json();
        if !reply.ok() {
            return Err(judge(path, reply.status, &answer.unwrap_or_default(), &self.token));
        }
        answer.ok().filter(Value::is_object).ok_or_else(|| Trouble::Other("Threads sent an answer that could not be read.".into()))
    }

    /// `{user, name, picture, about}`
    pub async fn profile(&self) -> Result<Value, Trouble> {
        let answer = self.get("/me", &[("fields", "id,username,name,threads_profile_picture_url,threads_biography")]).await?;
        let user = show(&answer["username"]);
        if user.is_empty() {
            return Err(Trouble::Other("Threads did not say which account this is.".into()));
        }
        Ok(json!({"user": user, "name": show(&answer["name"]), "picture": kit::picture(&answer["threads_profile_picture_url"]), "about": ui::bounded(text(&answer, "threads_biography"), 2000)}))
    }

    /// The user's own newest posts, and whether there are more.
    pub async fn posts(&self, most: usize) -> Result<(Vec<Value>, bool), Trouble> {
        let (mut posts, mut seen, mut after) = (vec![], BTreeSet::new(), String::new());
        for page in 1..=POST_PAGES {
            let mut pairs = vec![("fields", "id,text,timestamp,media_type,permalink"), ("limit", "100")];
            if !after.is_empty() {
                pairs.push(("after", &after));
            }
            let answer = self.get("/me/threads", &pairs).await?;
            posts.extend(posts_in(&answer));
            let next = cursor(&answer).filter(|_| !array(&answer["data"]).is_empty());
            let Some(next) = next else { break };
            // A cursor that comes back would only fetch the same page again.
            if posts.len() >= most || page == POST_PAGES || !seen.insert(next.clone()) {
                posts.truncate(most);
                return Ok((posts, true));
            }
            after = next;
        }
        let more = posts.len() > most;
        posts.truncate(most);
        Ok((posts, more))
    }

    /// The numbers of a post since it was published; null when Threads refuses them.
    async fn post_numbers(&self, id: &str) -> Result<Value, Trouble> {
        let answer = unless_refused(self.get(&format!("/{id}/insights"), &[("metric", &METRICS.join(","))]).await)?;
        Ok(answer.map_or(Value::Null, |answer| METRICS.iter().map(|name| ((*name).to_owned(), json!(total(&answer, name)))).collect::<serde_json::Map<_, _>>().into()))
    }

    /// Adds `numbers` to every post. The first trouble that concerns all requests ends it.
    pub async fn with_numbers(&self, posts: Vec<Value>) -> Result<Vec<Value>, Trouble> {
        let trouble: Arc<Mutex<Option<Trouble>>> = Arc::default();
        let done = kit::fan_out(posts, 8, |mut post| {
            let (client, trouble) = (self.clone(), trouble.clone());
            async move {
                let stopped = trouble.lock().is_ok_and(|trouble| trouble.is_some());
                if !stopped {
                    match client.post_numbers(text(&post, "id")).await {
                        Ok(numbers) => post["numbers"] = numbers,
                        Err(error) => {
                            if let Ok(mut trouble) = trouble.lock() {
                                trouble.get_or_insert(error);
                            }
                        }
                    }
                }
                post
            }
        })
        .await;
        let trouble = trouble.lock().map_err(|_| Trouble::Other("Reading the numbers was interrupted.".into()))?.take();
        trouble.map_or(Ok(done), Err)
    }

    /// The numbers of the account from `since` to `until`, or null when Threads refuses them.
    pub async fn account_numbers(&self, since: DateTime<Utc>, until: DateTime<Utc>) -> Result<Value, Trouble> {
        let (since, until) = (since.timestamp().max(FIRST_DAY).to_string(), until.timestamp().to_string());
        let path = "/me/threads_insights";
        let pairs = [("metric", "views,likes,replies,reposts,quotes"), ("period", "day"), ("since", since.as_str()), ("until", until.as_str())];
        let (days, followers) = tokio::join!(self.get(path, &pairs), self.get(path, &[("metric", "followers_count")]));
        let followers = unless_refused(followers)?;
        let Some(days) = unless_refused(days)? else { return Ok(Value::Null) };
        let mut numbers = json!({"followers": followers.and_then(|answer| int(&metric(&answer, "followers_count")["total_value"]["value"]))});
        for name in ["views", "likes", "replies", "reposts", "quotes"] {
            numbers[name] = json!(total(&days, name));
        }
        numbers["days"] = array(&metric(&days, "views")["values"])
            .iter()
            .filter_map(|entry| Some(json!([moment(text(entry, "end_time"))?.timestamp(), int(&entry["value"]).unwrap_or(0)])))
            .take(100)
            .collect();
        Ok(numbers)
    }

    /// All replies to one of the user's own posts, also the replies to replies.
    pub async fn replies(&self, post: &str) -> Result<Replies, Trouble> {
        let mut replies = Replies::default();
        let (mut known, mut seen, mut after) = (BTreeSet::new(), BTreeSet::new(), String::new());
        for _ in 0..REPLY_PAGES {
            let mut pairs = vec![("fields", "id,username,text,timestamp,permalink,hide_status"), ("limit", "100")];
            if !after.is_empty() {
                pairs.push(("after", &after));
            }
            let answer = self.get(&format!("/{post}/conversation"), &pairs).await?;
            replies.add(&answer, &mut known);
            match cursor(&answer) {
                None => return Ok(replies),
                Some(next) if !seen.insert(next.clone()) => break,
                Some(next) => after = next,
            }
        }
        replies.cut = true;
        Ok(replies)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn troubles_differ_by_what_helps() {
        let of = |path: &str, status, code: i64, message: &str| judge(path, status, &json!({"error": {"code": code, "message": message}}), "THsecret");
        assert_eq!(of("/me", 400, 190, "Malformed access token THsecret"), Trouble::Expired);
        assert_eq!([of("/me", 429, 0, ""), of("/me", 400, 4, "")], [Trouble::Limited, Trouble::Limited]);
        assert_eq!(of("/me/threads_insights", 403, 10, ""), Trouble::Permission("threads_manage_insights"));
        assert_eq!(of("/1/conversation", 400, 200, ""), Trouble::Permission("threads_read_replies"));
        assert_eq!(of("/me", 400, 100, "needs the threads_basic permission"), Trouble::Permission(""));
        assert_eq!(of("/1/insights", 400, 100, "No such THsecret"), Trouble::Refused("Threads said: No such …".into()));
        assert_eq!(of("/1/insights", 400, 2, "Later"), Trouble::Other("Threads said: Later".into()));
        assert_eq!(judge("/me", 502, &Value::Null, "x"), Trouble::Other("Threads answered with HTTP 502.".into()));
        assert!(Fault::from(Trouble::Permission("")).setup && !Fault::from(Trouble::Limited).setup);
    }

    #[test]
    fn numbers_are_short_or_exact() {
        let short = compact;
        assert_eq!([short(0), short(999), short(1000), short(1234), short(12_345), short(999_949), short(999_950)], ["0", "999", "1K", "1.2K", "12.3K", "999.9K", "1M"]);
        assert_eq!([short(2_500_000), short(3_000_000_000), short(-1500)], ["2.5M", "3B", "-1.5K"]);
        assert_eq!([plain(&json!(12_345)), plain(&Value::Null)], ["12,345", "–"]);
    }

    #[test]
    fn totals_come_whole_or_by_day() {
        let answer = json!({"data": [{"name": "views", "values": [{"value": 2}, {"value": 3}, {}]}, {"name": "likes", "total_value": {"value": 9}}, 7]});
        assert_eq!([total(&answer, "views"), total(&answer, "likes"), total(&answer, "quotes"), total(&json!([]), "x")], [5, 9, 0, 0]);
    }

    #[test]
    fn posts_and_replies_are_sorted_out() {
        let at = "2026-03-05T14:30:00+0000";
        let posts = posts_in(&json!({"data": [
            {"id": "1", "text": "Привет 👋", "timestamp": at, "media_type": "TEXT", "permalink": "https://www.threads.com/@a/post/A"},
            {"id": "2", "timestamp": at, "media_type": "REPOST_FACADE"}, {"id": "3"}, {"id": "../4", "timestamp": at}, null,
        ]}));
        assert_eq!((posts.len(), &posts[0]["text"]), (1, &json!("Привет 👋")));
        let mut replies = Replies::default();
        let page = json!({"data": [
            {"id": "1", "username": "ann", "timestamp": at, "text": "hi"}, {"id": "1", "username": "ann", "timestamp": at},
            {"id": "2", "timestamp": at}, {"id": "3", "username": "bob", "timestamp": at, "hide_status": "HIDDEN"},
            {"id": "4", "username": "eve", "timestamp": at, "hide_status": "NOT_HUSHED"},
        ]});
        replies.add(&page, &mut BTreeSet::new());
        assert_eq!((replies.list.len(), replies.private, replies.hidden), (2, 1, 1));
    }

    #[test]
    fn times_and_headlines_are_read() {
        assert_eq!(moment("2026-03-05T14:30:00+0000"), moment("2026-03-05T14:30:00Z"));
        assert!(moment("yesterday").is_none() && moment("").is_none());
        assert_eq!([headline("\n  Привет, мир \nx", 6), headline(" \n", 9)], ["Привет…", "(No text)"]);
        assert_eq!((period("7"), period("x"), period("5")), (7, 30, 30));
    }
}
