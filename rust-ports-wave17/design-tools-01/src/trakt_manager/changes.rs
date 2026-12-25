//! What the actions of a title, a list or a person do.
//!
//! Trakt answers changes with success even when it changed nothing, so every answer is counted.
use super::{api, marks, media};
use crate::kit::{self, array, text, After, Fault};
use chrono::{Days, Local, NaiveDate, NaiveTime, SecondsFormat, TimeZone, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

/// The title an action belongs to.
fn find(screen: &Value, key: &str) -> Result<Value, Fault> {
    let in_days = array(&screen["days"]).iter().flat_map(|day| array(&day["entries"])).map(|entry| &entry["item"]);
    let mut all = array(&screen["items"]).iter().chain(in_days).chain([&screen["title"]]);
    all.find(|item| item.is_object() && media::key(item) == key).cloned().ok_or_else(|| "This title is not on screen any more".into())
}

fn id(value: &Value) -> u64 {
    value["id"].as_u64().unwrap_or(0)
}

/// Says what was done. The small screens that only ask for something close themselves.
fn said(screen: &Value, title: &str, item: &Value) -> After {
    let (title, name) = (title.to_owned(), media::name(item));
    match text(screen, "kind") {
        "rate" | "when" | "pick" => After::Leave(title, name),
        _ if screen["source"] == "up-next" => After::Changed(title, name),
        _ => After::Said(title, name),
    }
}

/// The moment for Trakt: now, or a day in the user's own time zone.
fn watched_at(values: &Value, today: NaiveDate) -> Result<String, String> {
    match text(values, "when") {
        "released" => return Ok("released".into()),
        "unknown" => return Ok("unknown".into()),
        _ => {}
    }
    let day = text(values, "date").trim().get(..10).and_then(|day| NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()).ok_or("Choose the day")?;
    if day > today {
        return Err("This day has not come yet".into());
    }
    if day == today {
        return Ok(now());
    }
    let noon = day.and_time(NaiveTime::from_hms_opt(12, 0, 0).unwrap_or(NaiveTime::MIN));
    let at = Local.from_local_datetime(&noon).earliest().ok_or("Choose another day")?;
    Ok(at.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

async fn watch(ctx: &ExtensionContext, item: &Value, at: &str) -> Result<(), Fault> {
    let kind = text(item, "kind");
    let body = api::title(kind, id(item), json!({"watched_at": at}));
    // Shows and seasons are counted by their episodes.
    let (_, answer) = api::send(ctx, Method::POST, "/sync/history", Some(body)).await?;
    if api::counted(&answer, &["added"], &[if kind == "movie" { "movies" } else { "episodes" }]) == 0 {
        return Err(Fault::titled("Nothing Changed", "Trakt did not find this title, so nothing was marked as watched."));
    }
    marks::set_watched(item, true);
    marks::set_gone("up-next", &media::key(item), true);
    if let Some(playback) = item["playback"].as_u64() {
        if !api::erase(ctx, &format!("/sync/playback/{playback}")).await {
            return Err(Fault::titled("Marked as Watched", "Trakt still keeps its paused place, though. Do not mark it again; remove the place on Trakt."));
        }
    }
    Ok(())
}

async fn unwatch(ctx: &ExtensionContext, item: &Value) -> Result<bool, Fault> {
    let message = if item["kind"] == "show" { "Every play of every episode is removed from your history." } else { "Every play of it is removed from your history." };
    if !kit::confirm(ctx, &format!("Remove {} from your history?", media::name(item)), message, "Remove").await? {
        return Ok(false);
    }
    let body = api::title(text(item, "kind"), id(item), json!({}));
    api::write(ctx, "/sync/history/remove", body, &["deleted"], "Trakt found no plays of this title.").await?;
    marks::set_watched(item, false);
    Ok(true)
}

/// Hides a show from Continue Watching and from the calendar.
async fn drop_show(ctx: &ExtensionContext, item: &Value) -> Result<bool, Fault> {
    let show = &item["show"];
    let message = "It leaves Continue Watching and your calendar. The command Dropped Shows brings it back.";
    if !kit::confirm(ctx, &format!("Drop {}?", text(show, "title")), message, "Drop Show").await? {
        return Ok(false);
    }
    let body = || api::title("show", id(show), json!({}));
    api::write(ctx, "/users/hidden/dropped", body(), &["added"], "Trakt did not drop this show. It may be dropped already.").await?;
    marks::set_gone("up-next", &media::key(item), true);
    marks::set_gone("dropped", &format!("show:{}", id(show)), false);
    for _ in 0..2 {
        if api::send(ctx, Method::POST, "/users/hidden/calendar", Some(body())).await.is_ok() {
            return Ok(true);
        }
    }
    Err(Fault::titled("Show Dropped", "It is still in your calendar, though. Hide it there on Trakt."))
}

async fn restore(ctx: &ExtensionContext, item: &Value) -> Result<(), Fault> {
    let body = || api::title("show", id(item), json!({}));
    let (_, answer) = api::send(ctx, Method::POST, "/users/hidden/dropped/remove", Some(body())).await?;
    let restored = api::counted(&answer, &["deleted"], &["shows"]) > 0;
    // Runs in any case, so that a second try completes a first one that stopped half-way.
    let calendar = api::send(ctx, Method::POST, "/users/hidden/calendar/remove", Some(body())).await;
    let shown = calendar.as_ref().is_ok_and(|(_, answer)| api::counted(answer, &["deleted"], &["shows"]) > 0);
    if !restored && !shown {
        return Err(Fault::titled("Nothing Changed", "Trakt did not restore this show. It may not be dropped any more."));
    }
    if calendar.is_err() {
        return Err(Fault::titled("Show Restored", "It is still missing in your calendar, though. Try to restore it again."));
    }
    marks::set_gone("dropped", &media::key(item), true);
    Ok(())
}

async fn rate(ctx: &ExtensionContext, item: &Value, rating: u64) -> Result<(), Fault> {
    let body = api::title(text(item, "kind"), id(item), json!({"rating": rating}));
    api::write(ctx, "/sync/ratings", body, &["added", "existing"], "Trakt did not store this rating.").await?;
    marks::set_rating(item, Some(rating));
    Ok(())
}

async fn check_in(ctx: &ExtensionContext, item: &Value) -> Result<(), Fault> {
    let mut body = json!({"sharing": {"twitter": false, "mastodon": false, "tumblr": false}});
    body[text(item, "kind")] = json!({"ids": {"trakt": id(item)}});
    api::send(ctx, Method::POST, "/checkin", Some(body)).await?;
    marks::set_watching(Some(item));
    Ok(())
}

/// The first episode of a show, marked as watched.
async fn first_episode(ctx: &ExtensionContext, show: &Value) -> Result<(), Fault> {
    let found = api::get(ctx, &format!("/shows/{}/seasons/1/episodes/1", id(show)), &[]).await?.data;
    let mut episode = media::item("episode", &found).ok_or_else(|| Fault::titled("Not Found", "Trakt has no first episode of this show."))?;
    episode["show"] = show.clone();
    watch(ctx, &episode, &now()).await
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    if verb.starts_with("list-") {
        return list(ctx, verb, data, payload, screen).await;
    }
    let item = find(screen, text(data, "of"))?;
    let kind = text(&item, "kind").to_owned();
    // An episode leads to its show, everything else to itself.
    let show = if kind == "show" { media::parent_of(&item) } else { item["show"].clone() };
    let title = match verb {
        "detail" => return Ok(After::Push(json!({"kind": "detail", "title": item, "from": screen["source"]}))),
        "seasons" => return Ok(After::Push(json!({"kind": "titles", "source": "seasons", "grid": true, "show": show}))),
        "season" => return Ok(After::Push(json!({"kind": "titles", "source": "episodes", "grid": true, "show": show, "season": item["season"]}))),
        "related" => return Ok(After::Push(json!({"kind": "titles", "source": "related", "grid": true, "title": item}))),
        "rate" | "when" | "pick" => return Ok(After::Push(json!({"kind": verb, "title": item}))),
        "add" | "remove" => {
            let (path, groups, nothing): (_, &[&str], _) = if verb == "add" {
                ("/sync/watchlist", &["added", "existing"], "Trakt did not put this title on your watchlist.")
            } else {
                ("/sync/watchlist/remove", &["deleted"], "This title is not on your watchlist.")
            };
            api::write(ctx, path, api::title(&kind, id(&item), json!({})), groups, nothing).await?;
            marks::set_listed(&item, verb == "add");
            if verb == "add" { "Added to Watchlist" } else { "Removed from Watchlist" }
        }
        "watched" => {
            watch(ctx, &item, &now()).await?;
            "Marked as Watched"
        }
        "watched-on" => {
            let values = kit::typed(payload, screen);
            match watched_at(&values, Local::now().date_naive()) {
                Ok(at) => watch(ctx, &item, &at).await?,
                Err(problem) => kit::wrong(screen, vec![("date", problem)])?,
            }
            "Marked as Watched"
        }
        "first" => {
            first_episode(ctx, &media::parent_of(&item)).await?;
            "First Episode Marked as Watched"
        }
        "unwatch" => {
            if !unwatch(ctx, &item).await? {
                return Ok(After::Redraw);
            }
            "Removed from History"
        }
        "score" => {
            rate(ctx, &item, data["rating"].as_u64().unwrap_or(0).clamp(1, 10)).await?;
            "Rating Saved"
        }
        "unrate" => {
            if !kit::confirm(ctx, &format!("Remove your rating of {}?", media::name(&item)), "It is removed from Trakt.", "Remove").await? {
                return Ok(After::Redraw);
            }
            api::write(ctx, "/sync/ratings/remove", api::title(&kind, id(&item), json!({})), &["deleted"], "Trakt has no rating of this title.").await?;
            marks::set_rating(&item, None);
            "Rating Removed"
        }
        "check-in" => {
            check_in(ctx, &item).await?;
            "Checked In"
        }
        "check-out" => {
            api::send(ctx, Method::DELETE, "/checkin", None).await?;
            marks::set_watching(None);
            "Check-In Stopped"
        }
        "drop" => {
            if kind == "episode" {
                if !drop_show(ctx, &item).await? {
                    return Ok(After::Redraw);
                }
                "Show Dropped"
            } else {
                let message = "It leaves Continue Watching, and the place where you paused is lost.";
                if !kit::confirm(ctx, &format!("Drop {}?", media::name(&item)), message, "Drop Movie").await? {
                    return Ok(After::Redraw);
                }
                if !api::erase(ctx, &format!("/sync/playback/{}", item["playback"].as_u64().unwrap_or(0))).await {
                    return Err(Fault::titled("Nothing Changed", "Trakt kept this movie in Continue Watching. Try again."));
                }
                marks::set_gone("up-next", &media::key(&item), true);
                "Movie Dropped"
            }
        }
        "not-interested" => {
            api::send(ctx, Method::DELETE, &format!("/recommendations/{}/{}", api::plural(&kind), id(&item)), None).await?;
            marks::set_gone("recommendations", &media::key(&item), true);
            "Not Recommended Any More"
        }
        "restore" => {
            restore(ctx, &item).await?;
            "Show Restored"
        }
        _ => return Ok(After::Redraw),
    };
    Ok(said(screen, title, &item))
}

fn find_list(screen: &Value, wanted: &Value) -> Result<Value, Fault> {
    array(&screen["lists"]).iter().find(|list| list["id"] == *wanted).cloned().ok_or_else(|| "This list is not on screen any more".into())
}

/// Actions of the personal lists.
async fn list(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "list-open" => Ok(After::Push(json!({"kind": "entries", "list": find_list(screen, &data["list"])?}))),
        "list-form" => {
            let list = if data["list"].is_null() { Value::Null } else { find_list(screen, &data["list"])? };
            Ok(After::Push(json!({"kind": "list-form", "list": list})))
        }
        "list-save" => save(ctx, &kit::typed(payload, screen), screen).await,
        "list-delete" => {
            let list = find_list(screen, &data["list"])?;
            let count = usize::try_from(list["count"].as_u64().unwrap_or(0)).unwrap_or(0);
            let message = format!("It has {}. This cannot be undone.", kit::plural(count, "title"));
            if !kit::confirm(ctx, &format!("Delete the list {}?", text(&list, "name")), &message, "Delete List").await? {
                return Ok(After::Redraw);
            }
            api::send(ctx, Method::DELETE, &format!("/users/me/lists/{}", id(&list)), None).await?;
            // Trakt goes on sending a deleted list for a while.
            marks::set_gone("lists", &id(&list).to_string(), true);
            Ok(After::Said("List Deleted".into(), text(&list, "name").into()))
        }
        "list-add" => {
            let (list, item) = (find_list(screen, &data["list"])?, screen["title"].clone());
            let (_, answer) = api::send(ctx, Method::POST, &format!("/users/me/lists/{}/items", id(&list)), Some(api::title(text(&item, "kind"), id(&item), json!({})))).await?;
            let kinds = ["movies", "shows", "seasons", "episodes"];
            let title = if api::counted(&answer, &["added"], &kinds) > 0 {
                marks::set_gone(&format!("list {}", id(&list)), &media::key(&item), false);
                "Added to the List"
            } else if api::counted(&answer, &["existing"], &kinds) > 0 {
                "Already on the List"
            } else {
                return Err(Fault::titled("Nothing Changed", "Trakt did not put this title on the list."));
            };
            Ok(After::Leave(title.into(), text(&list, "name").into()))
        }
        "list-remove" => {
            let (item, list) = (find(screen, text(data, "of"))?, screen["list"].clone());
            if !kit::confirm(ctx, &format!("Remove {} from the list?", media::name(&item)), text(&list, "name"), "Remove").await? {
                return Ok(After::Redraw);
            }
            let path = format!("/users/me/lists/{}/items/remove", id(&list));
            api::write(ctx, &path, api::title(text(&item, "kind"), id(&item), json!({})), &["deleted"], "This title is not on the list any more.").await?;
            marks::set_gone(&format!("list {}", id(&list)), &media::key(&item), true);
            Ok(After::Said("Removed from the List".into(), media::name(&item)))
        }
        "list-person" => {
            let person = array(&screen["people"]).iter().find(|person| person["id"] == data["person"]).cloned().unwrap_or_default();
            Ok(After::Push(json!({"kind": "titles", "source": "credits", "grid": true, "person": person, "type": data["type"]})))
        }
        _ => Ok(After::Redraw),
    }
}

async fn save(ctx: &ExtensionContext, values: &Value, screen: &mut Value) -> Result<After, Fault> {
    let name = ui::clean_line(text(values, "name"), 200);
    if name.is_empty() {
        return kit::wrong(screen, vec![("name", "A list needs a name".into())]).map(|()| After::Redraw);
    }
    let privacy = Some(text(values, "privacy")).filter(|choice| matches!(*choice, "private" | "link" | "friends" | "public")).unwrap_or("private");
    let body = json!({"name": name, "description": ui::bounded(text(values, "description").trim(), 2000), "privacy": privacy});
    let old = screen["list"]["id"].as_u64();
    let (_, answer) = match old {
        Some(old) => api::send(ctx, Method::PUT, &format!("/users/me/lists/{old}"), Some(body)).await?,
        None => api::send(ctx, Method::POST, "/users/me/lists", Some(body)).await?,
    };
    if text(&answer, "name") != name {
        return Err(Fault::titled("Not Confirmed", "Trakt did not confirm this change. Look at your lists before you try again."));
    }
    Ok(After::Return(if old.is_some() { "List Saved" } else { "List Created" }.into(), name))
}

/// The day before `today` as the date field writes it.
pub fn yesterday(today: NaiveDate) -> String {
    today.checked_sub_days(Days::new(1)).unwrap_or(today).format("%Y-%m-%d").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_become_moments() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        let at = |values: Value| watched_at(&values, today);
        assert_eq!((at(json!({"when": "released"})).unwrap(), at(json!({"when": "unknown"})).unwrap()), ("released".into(), "unknown".into()));
        // Noon is on the same day or the one next to it, wherever the test runs.
        let noon = at(json!({"when": "other", "date": "2026-12-20"})).unwrap();
        assert!(["2026-12-19", "2026-12-20", "2026-12-21"].iter().any(|day| noon.starts_with(day)) && noon.ends_with(".000Z"), "{noon}");
        assert!(at(json!({"when": "other", "date": "2026-12-25"})).unwrap().ends_with('Z'));
        assert!(at(json!({"when": "other", "date": "2026-12-26"})).is_err());
        assert!(at(json!({"when": "other", "date": "когда-то"})).is_err() && at(json!({})).is_err());
        assert_eq!(yesterday(today), "2026-12-24");
    }

    #[test]
    fn titles_are_found_by_their_key() {
        let screen = json!({"items": [{"kind": "movie", "id": 1}], "days": [{"entries": [{"item": {"kind": "episode", "id": 2}}]}], "title": {"kind": "show", "id": 3}});
        for key in ["movie:1", "episode:2", "show:3"] {
            assert!(find(&screen, key).is_ok(), "{key}");
        }
        assert!(find(&screen, "show:1").is_err() && find(&json!({}), "").is_err());
    }
}
