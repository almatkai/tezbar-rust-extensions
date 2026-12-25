//! Requests to the Trakt API, version 2.
use super::signin;
use crate::kit::{self, array, text, Fault};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{
    ui,
    web::{Body, Reply, Request},
};

pub const HOST: &str = "trakt.tv";
/// The whole history of somebody who watches a lot is long.
const LIMIT: usize = 24 * 1024 * 1024;

pub type Query<'a> = &'a [(&'a str, &'a str)];

/// One part of a list, and how many parts there are.
pub struct Page {
    pub data: Value,
    pub count: u64,
}

fn request(grant: &signin::Grant, method: &Method, address: &str, body: Option<&Value>) -> Request {
    let request = Request::new(method.clone(), address).header("trakt-api-version", "2").header("trakt-api-key", &grant.client);
    let request = request.bearer(&grant.token).limit(LIMIT).timeout(20);
    match body {
        Some(body) => request.body(Body::Json(body.clone())),
        None => request,
    }
}

async fn call(ctx: &ExtensionContext, method: Method, path: &str, query: Query<'_>, body: Option<Value>) -> Result<Reply, Fault> {
    let mut address = url::Url::parse(&format!("https://api.{HOST}{path}")).map_err(|_| "Invalid address")?;
    if !query.is_empty() {
        address.query_pairs_mut().extend_pairs(query);
    }
    let mut refused: Option<String> = None;
    loop {
        let grant = signin::grant(ctx, refused.as_deref()).await?;
        let make = || request(&grant, &method, address.as_str(), body.as_ref());
        // A write is never repeated: Trakt would count a second play.
        let reply = if method == Method::GET { kit::read(make).await } else { make().send().await };
        let reply = reply.map_err(|error| Fault::titled("No Connection", error))?;
        if reply.status == 401 && refused.is_none() {
            // The token was turned down, so nothing has happened yet: renew it and ask again.
            refused = Some(grant.token);
            continue;
        }
        return Ok(reply);
    }
}

/// The reason of a failed request, in words.
fn failed(reply: &Reply) -> Fault {
    let (title, message) = match reply.status {
        403 => ("No Access", "Trakt refused this request. Check that your app still exists on Trakt."),
        420 => ("Account Limit Reached", "Your Trakt account cannot hold more lists or list items."),
        423 => ("Account Locked", "Trakt has locked this account. Contact their support."),
        426 => ("Trakt VIP Needed", "Trakt offers this only to VIP members."),
        status => return kit::refused(status, "Trakt"),
    };
    Fault::titled(title, message)
}

pub async fn get(ctx: &ExtensionContext, path: &str, query: Query<'_>) -> Result<Page, Fault> {
    let reply = call(ctx, Method::GET, path, query, None).await?;
    if reply.status == 204 {
        return Ok(Page { data: Value::Null, count: 1 });
    }
    if !reply.ok() {
        return Err(failed(&reply));
    }
    let count = reply.header("x-pagination-page-count").and_then(|count| count.trim().parse().ok()).unwrap_or(1);
    let data = reply.json().map_err(|error| Fault::titled("Unreadable Answer", error))?;
    Ok(Page { data, count })
}

/// All parts of a list. A list that is longer than `most` parts is an error, not a shorter list.
pub async fn all(ctx: &ExtensionContext, path: &str, query: Query<'_>, most: u64) -> Result<Vec<Value>, Fault> {
    let (mut found, mut number) = (vec![], 1);
    loop {
        let page = number.to_string();
        let query: Vec<_> = query.iter().copied().chain([("page", page.as_str()), ("limit", "100")]).collect();
        let part = get(ctx, path, &query).await?;
        found.extend(array(&part.data).iter().cloned());
        if number >= part.count {
            return Ok(found);
        }
        if number >= most {
            return Err("This list is too long to read".into());
        }
        number += 1;
    }
}

/// A change. Answers the status, too, because some changes are confirmed by nothing else.
pub async fn send(ctx: &ExtensionContext, method: Method, path: &str, body: Option<Value>) -> Result<(u16, Value), Fault> {
    let reply = call(ctx, method, path, &[], body).await?;
    if reply.status == 409 && path == "/checkin" {
        let until = reply.json().ok().and_then(|answer| super::media::moment(text(&answer, "expires_at")));
        let until = until.map(|at| format!(" until {at}")).unwrap_or_default();
        return Err(Fault::titled("Already Watching", format!("Another check-in is active{until}. Stop it first.")));
    }
    if !reply.ok() {
        return Err(failed(&reply));
    }
    Ok((reply.status, reply.json().unwrap_or_default()))
}

/// Deletes something that may be gone already. Asking twice is harmless here.
pub async fn erase(ctx: &ExtensionContext, path: &str) -> bool {
    for _ in 0..2 {
        if call(ctx, Method::DELETE, path, &[], None).await.is_ok_and(|reply| reply.ok() || reply.status == 404) {
            return true;
        }
    }
    false
}

/// The word Trakt uses for many of a kind.
pub fn plural(kind: &str) -> String {
    format!("{kind}s")
}

/// One title as the body of a change, with more about it in `extra`.
pub fn title(kind: &str, id: u64, extra: Value) -> Value {
    let mut entry = json!({"ids": {"trakt": id}});
    for (name, value) in extra.as_object().into_iter().flatten() {
        entry[name] = value.clone();
    }
    let mut body = json!({});
    body[plural(kind)] = json!([entry]);
    body
}

/// How many entries a change touched. Trakt answers with success even when it changed nothing.
pub fn counted(answer: &Value, groups: &[&str], kinds: &[&str]) -> u64 {
    let count = |group: &str| kinds.iter().filter_map(|kind| answer[group][*kind].as_u64()).sum::<u64>();
    groups.iter().map(|group| count(group)).sum()
}

/// A change to a set of titles that has to touch at least one entry.
pub async fn write(ctx: &ExtensionContext, path: &str, body: Value, groups: &[&str], nothing: &str) -> Result<u64, Fault> {
    let (_, answer) = send(ctx, Method::POST, path, Some(body)).await?;
    match counted(&answer, groups, &["movies", "shows", "seasons", "episodes"]) {
        0 => Err(Fault::titled("Nothing Changed", ui::clean_line(nothing, 300))),
        count => Ok(count),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_counted_and_not_believed() {
        let answer = json!({"added": {"movies": 0, "episodes": 2}, "existing": {"movies": 1}, "not_found": {"movies": [{}]}});
        assert_eq!(counted(&answer, &["added"], &["movies", "episodes"]), 2);
        assert_eq!(counted(&answer, &["added", "existing"], &["movies"]), 1);
        assert_eq!(counted(&json!("junk"), &["added"], &["movies"]), 0);
        assert_eq!(title("movie", 5, json!({"rating": 7})), json!({"movies": [{"ids": {"trakt": 5}, "rating": 7}]}));
    }
}
