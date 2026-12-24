//! The notification menu: what happened in the last week that concerns the signed-in user.
use super::api::{days, path, pipeline_state, pr_url, quoted, Api, SITE};
use crate::{
    kit::{self, array, text},
    tray::{Menu, Source},
};
use chrono::{Duration, SecondsFormat, Utc};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, encode_component as enc, ExtensionContext};
use tezbar_port_kit::{ui, web};

const GROUPS: [&str; 5] = ["Review Requests", "Reviews", "Comments", "Merged and Declined", "Failed Pipelines"];

pub struct Notifications;

struct Event {
    key: String,
    group: &'static str,
    title: String,
    url: String,
    at: String,
}

/// What `me` should know about one pull request, without its comments.
fn pull_events(pr: &Value, me: &str, since: &str) -> Vec<Event> {
    let (repo, number) = (text(pr, "repo"), kit::id(&pr["id"]));
    let (url, title) = (pr_url(repo, &pr["id"]), ui::clean_line(text(pr, "title"), 120));
    let event = |key: String, group, title: String, at: &str| Event { key, group, title, url: url.clone(), at: at.into() };
    let mine = pr["authorId"] == me;
    let mut found = vec![];
    if pr["state"] != "OPEN" {
        if mine && text(pr, "updated") >= since {
            let verb = if pr["state"] == "MERGED" { "Merged" } else { "Declined" };
            found.push(event(format!("closed:{repo}:{number}"), "Merged and Declined", format!("{verb}: {title}"), text(pr, "updated")));
        }
        return found;
    }
    for person in array(&pr["participants"]) {
        let (id, state) = (text(&person["user"], "uuid"), text(person, "state"));
        if !mine && id == me && person["role"] == "REVIEWER" && state.is_empty() {
            found.push(event(format!("review:{repo}:{number}"), "Review Requests", title.clone(), text(pr, "created")));
        }
        let at = text(person, "participated_on");
        if mine && id != me && !state.is_empty() && at >= since {
            let what = if state == "approved" { "approved" } else { "requested changes on" };
            let name = ui::clean_line(text(&person["user"], "display_name"), 60);
            found.push(event(format!("{state}:{repo}:{number}:{id}:{at}"), "Reviews", format!("{name} {what} {title}"), at));
        }
    }
    found
}

fn comment_events(pr: &Value, comments: &Value, me: &str) -> Vec<Event> {
    let mine = pr["authorId"] == me;
    array(comments)
        .iter()
        .filter(|c| c["deleted"] != true && c["user"]["uuid"] != me)
        .filter_map(|c| {
            let mentioned = text(&c["content"], "raw").contains(me);
            (mentioned || mine).then(|| {
                let who = ui::clean_line(text(&c["user"], "display_name"), 60);
                let what = if mentioned { "mentioned you" } else { "commented" };
                let link = web::safe_link(text(&c["links"]["html"], "href"));
                Event {
                    key: format!("comment:{}", kit::id(&c["id"])),
                    group: "Comments",
                    title: format!("{who} {what}: {}", ui::clean_line(text(pr, "title"), 120)),
                    url: link.unwrap_or_else(|| pr_url(text(pr, "repo"), &pr["id"])),
                    at: text(c, "created_on").into(),
                }
            })
        })
        .collect()
}

/// The events of one repository, and whether a part of it could not be read.
async fn repository_events(api: Api, repo: String, me: String, since: String) -> (Vec<Event>, bool) {
    let user = quoted(&me);
    let filter = format!(
        "(state=\"OPEN\" AND (author.uuid={user} OR reviewers.uuid={user})) OR ((state=\"MERGED\" OR state=\"DECLINED\") AND author.uuid={user} AND updated_on>{since})"
    );
    let mut failed = false;
    let mut events = vec![];
    match api.pulls(&repo, &filter).await {
        Ok(pulls) => {
            for pr in &pulls {
                events.extend(pull_events(pr, &me, &since));
                let quiet = pr["comments"].as_u64() == Some(0) || text(pr, "updated") < since.as_str();
                if pr["state"] != "OPEN" || quiet {
                    continue;
                }
                let route = format!("/repositories/{}/pullrequests/{}/comments", path(&repo), enc(&kit::id(&pr["id"])));
                let query = [("q", format!("created_on>{since}")), ("sort", "-created_on".into()), ("pagelen", "50".into())];
                match api.get(&route, &query).await {
                    Ok(reply) => events.extend(comment_events(pr, &reply["values"], &me)),
                    Err(_) => failed = true,
                }
            }
        }
        Err(_) => failed = true,
    }
    let query = [
        ("pagelen", "30".into()),
        ("sort", "-created_on".into()),
        ("fields", "values.uuid,values.build_number,values.creator.uuid,values.created_on,values.state,values.target.ref_name".into()),
    ];
    // Repositories without pipelines answer with an error; that is not worth a warning.
    if let Ok(reply) = api.get(&format!("/repositories/{}/pipelines", path(&repo)), &query).await {
        for p in array(&reply["values"]) {
            let bad = matches!(pipeline_state(&p["state"]), "FAILED" | "ERROR");
            if bad && p["creator"]["uuid"] == me.as_str() && text(p, "created_on") >= since.as_str() {
                let number = kit::id(&p["build_number"]);
                events.push(Event {
                    key: format!("pipeline:{}", text(p, "uuid")),
                    group: "Failed Pipelines",
                    title: format!("{repo} #{number} {}", text(&p["target"], "ref_name")),
                    url: format!("{SITE}/{}/pipelines/results/{number}", path(&repo)),
                    at: text(p, "created_on").into(),
                });
            }
        }
    }
    (events, failed)
}

fn menu(mut events: Vec<Event>, failed: usize, workspace: &str, preferences: &Value) -> Option<Menu> {
    let count = events.len();
    if count == 0 && preferences["alwaysShow"] == false {
        return None;
    }
    events.sort_by(|a, b| b.at.cmp(&a.at));
    let keys: Vec<String> = events.iter().map(|e| e.key.clone()).collect();
    events.truncate(20);
    let mut menu = Menu::named(&format!("Bitbucket: {count} notifications"));
    if count > 0 && preferences["showCount"] != false {
        menu.title = count.to_string();
    }
    if count == 0 {
        menu.label("No New Notifications");
    }
    for group in GROUPS {
        let mut rows = events.iter().filter(|e| e.group == group).peekable();
        if rows.peek().is_some() {
            menu.label(group);
        }
        for e in rows {
            menu.action(&e.title, json!({"open": e.url, "seen": [e.key]}));
        }
    }
    menu.separator();
    if failed > 0 {
        menu.label(&format!("{failed} repositories could not be read"));
    }
    if count > 0 {
        menu.action("Mark All as Read", json!({"seen": keys}));
    }
    let page = format!("{SITE}/{}/workspace/pull-requests", enc(workspace));
    menu.action("Open Pull Requests on Bitbucket", json!({"open": page}));
    menu.command("Search My Open Pull Requests", "searchMyOpenPullRequests");
    Some(menu)
}

impl Source for Notifications {
    const KEY: &'static str = "notifications";
    const NAME: &'static str = "Notifications";
    const EVERY: std::time::Duration = std::time::Duration::from_secs(1800);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Option<Menu>, String> {
        let api = Api::new(preferences).map_err(|f| f.message)?;
        let me = api.me().await.map_err(|f| f.message)?;
        let since = (Utc::now() - Duration::days(7)).to_rfc3339_opts(SecondsFormat::Secs, false);
        let age = days(preferences).map_err(|f| f.message)?;
        let repositories = api.repositories(age).await.map_err(|f| f.message)?;
        let total = repositories.len();
        let results = kit::fan_out(repositories, 10, |repo| repository_events(api.clone(), repo, me.clone(), since.clone())).await;
        let failed = total - results.len() + results.iter().filter(|(_, failed)| *failed).count();
        if total > 0 && failed == total && results.iter().all(|(events, _)| events.is_empty()) {
            return Err("Bitbucket could not be read. It is tried again later.".into());
        }
        let store = sdk::read_store(ctx, "notifications").await?;
        let seen: HashSet<&str> = array(&store["seen"]).iter().filter_map(Value::as_str).collect();
        let mut keys = HashSet::new();
        let events = results
            .into_iter()
            .flat_map(|(events, _)| events)
            .filter(|e| !seen.contains(e.key.as_str()) && keys.insert(e.key.clone()))
            .collect();
        Ok(menu(events, failed, &api.workspace, preferences))
    }

    async fn clicked(ctx: &ExtensionContext, _preferences: &Value, data: &Value) -> Result<(), String> {
        let new = array(&data["seen"]).to_vec();
        if !new.is_empty() {
            sdk::update_store(ctx, "notifications", move |store| {
                let mut seen = array(&store["seen"]).to_vec();
                seen.extend(new);
                // Events older than a week are never fetched again, so old keys can go.
                let extra = seen.len().saturating_sub(2000);
                store["seen"] = json!(seen.split_off(extra));
                Ok(())
            })
            .await?;
        }
        if let Some(url) = data["open"].as_str() {
            ui::open_url(ctx, url).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_only_those_that_concern_me() {
        let since = "2026-01-01T00:00:00+00:00";
        let pr = |state: &str, author: &str, people: Value| {
            json!({"id": 7, "repo": "w/r", "title": "Т", "state": state, "authorId": author, "updated": "2026-01-02T00:00:00+00:00", "participants": people})
        };
        let person = |id: &str, role: &str, state: Value| {
            json!({"user": {"uuid": id, "display_name": "Ann"}, "role": role, "state": state, "participated_on": "2026-01-02T00:00:00+00:00"})
        };
        let groups = |pr: Value| pull_events(&pr, "me", since).into_iter().map(|e| e.group).collect::<Vec<_>>();
        assert_eq!(groups(pr("OPEN", "other", json!([person("me", "REVIEWER", Value::Null)]))), ["Review Requests"]);
        assert!(groups(pr("OPEN", "other", json!([person("me", "REVIEWER", json!("approved"))]))).is_empty());
        assert_eq!(groups(pr("OPEN", "me", json!([person("x", "REVIEWER", json!("changes_requested"))]))), ["Reviews"]);
        assert_eq!(groups(pr("MERGED", "me", json!([]))), ["Merged and Declined"]);
        assert!(groups(pr("MERGED", "other", json!([]))).is_empty());
        let comments = json!([
            {"id": 1, "user": {"uuid": "x"}, "content": {"raw": "hi me"}},
            {"id": 2, "user": {"uuid": "x"}, "content": {"raw": "hi"}},
            {"id": 3, "user": {"uuid": "me"}, "content": {"raw": "me"}},
            {"id": 4, "deleted": true, "user": {"uuid": "x"}, "content": {"raw": "me"}},
        ]);
        assert_eq!(comment_events(&pr("OPEN", "other", json!([])), &comments, "me").len(), 1);
        assert_eq!(comment_events(&pr("OPEN", "me", json!([])), &comments, "me").len(), 2);
    }

    #[test]
    fn the_menu_hides_only_when_asked() {
        assert!(menu(vec![], 0, "w", &json!({"alwaysShow": false})).is_none());
        assert_eq!(menu(vec![], 0, "w", &json!({"alwaysShow": true})).unwrap().title, "");
    }
}
