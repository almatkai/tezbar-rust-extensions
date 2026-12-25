//! The account's numbers in the menu bar (notification area on Windows).
use crate::{kit::{array, text, Fault}, threads_api::{self as api, compact, plain, Client, Trouble}, tray::{Menu, Source}};
use chrono::{Days, Utc};
use serde_json::{json, Value};
use std::{sync::Mutex, time::Duration};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

pub struct Numbers;

/// What was loaded last, shown with a note while Threads cannot be reached.
static LAST: Mutex<Option<Value>> = Mutex::new(None);

async fn fetch(client: &Client, days: i64) -> Result<Value, Trouble> {
    let until = Utc::now();
    let since = until.checked_sub_days(Days::new(days.unsigned_abs())).unwrap_or(until);
    let (me, account, (posts, _)) = tokio::try_join!(client.profile(), client.account_numbers(since, until), client.posts(5))?;
    let posts = client.with_numbers(posts).await?;
    Ok(json!({"user": me["user"], "days": days, "account": account, "posts": posts, "at": api::when(until)}))
}

/// "1,234 views", with "–" for a number that is not given.
fn counted(numbers: &Value, name: &str, one: &str) -> String {
    format!("{} {}", plain(&numbers[name]), if numbers[name] == 1 { one } else { name })
}

fn short(value: &Value) -> Option<String> {
    value.as_i64().map(compact)
}

/// The text beside the icon, if there is an honest one, and what it means.
fn heading(data: &Value, wish: &str) -> (Option<String>, String) {
    let (account, latest) = (&data["account"], &data["posts"][0]);
    let followers = format!("Followers: {}", plain(&account["followers"]));
    match wish {
        "views" | "likes" | "replies" => {
            let mut name = wish.to_owned();
            name[..1].make_ascii_uppercase();
            (short(&account[wish]), format!("{name} in the last {} days: {}", data["days"], plain(&account[wish])))
        }
        "latestPost" if latest.is_null() => (None, "No posts yet".into()),
        "latestPost" => {
            let (title, numbers) = (api::headline(text(latest, "text"), 20), &latest["numbers"]);
            if numbers.is_null() {
                return (Some(title), "Latest post: no numbers available".into());
            }
            let all: Vec<String> = ["views", "likes", "replies"].iter().filter_map(|name| short(&numbers[*name])).collect();
            (Some(format!("{title} · {}", all.join(" · "))), format!("Latest post: {}", summary(numbers)))
        }
        "none" => (None, followers),
        _ => (short(&account["followers"]), followers),
    }
}

fn summary(numbers: &Value) -> String {
    if numbers.is_null() {
        return "no numbers available".into();
    }
    [counted(numbers, "views", "view"), counted(numbers, "likes", "like"), counted(numbers, "replies", "reply")].join(" · ")
}

fn fill(menu: &mut Menu, data: &Value) {
    let user = text(data, "user");
    let (account, analytics) = (&data["account"], json!({"go": "analytics"}));
    menu.label(&format!("@{user}"));
    menu.action(&format!("Followers: {}", plain(&account["followers"])), analytics.clone());
    menu.separator();
    menu.label(&format!("Last {} Days", data["days"]));
    for (name, title) in [("views", "Views"), ("likes", "Likes"), ("replies", "Replies"), ("reposts", "Reposts"), ("quotes", "Quotes")] {
        menu.action(&format!("{title}: {}", plain(&account[name])), analytics.clone());
    }
    let posts = array(&data["posts"]);
    if !posts.is_empty() {
        menu.separator();
        menu.label("Recent Posts");
    }
    for post in posts {
        let link = text(post, "link");
        let link = if link.is_empty() { format!("{}/@{user}", api::SITE) } else { link.to_owned() };
        menu.link(&format!("{}: {}", api::headline(text(post, "text"), 60), summary(&post["numbers"])), &link);
    }
}

fn menu(result: Result<Value, Fault>, last: Option<Value>, wish: &str) -> Menu {
    let mut menu = Menu::default();
    let data = match result {
        Ok(data) => {
            let (title, meaning) = heading(&data, wish);
            menu.title = title.unwrap_or_default();
            menu.tooltip = format!("@{} · {meaning}", text(&data, "user"));
            Some(data)
        }
        Err(fault) => {
            menu.tooltip = fault.title.clone();
            // A click leads to what helps.
            menu.action(&fault.title, json!({"tray": if fault.setup { "settings" } else { "refresh" }}));
            menu.label(&fault.message);
            if last.is_some() {
                menu.separator();
            }
            last
        }
    };
    if let Some(data) = &data {
        fill(&mut menu, data);
    }
    menu.separator();
    menu.action("Open Analytics", json!({"go": "analytics"}));
    if let Some(data) = &data {
        menu.label(&format!("Updated {}", text(data, "at")));
    }
    menu
}

impl Source for Numbers {
    const KEY: &'static str = "analytics-menu-bar";
    const NAME: &'static str = "Threads Analytics";
    const EVERY: Duration = Duration::from_secs(30 * 60);

    async fn build(_ctx: &ExtensionContext, access: &Value, preferences: &Value) -> Menu {
        let token = text(access, "token");
        let result = if token.is_empty() {
            Err(api::token_needed())
        } else {
            fetch(&Client::new(token.to_owned()), api::period(text(preferences, "period"))).await.map_err(Fault::from)
        };
        let last = LAST.lock().ok().and_then(|mut last| {
            if let Ok(data) = &result {
                *last = Some(data.clone());
            }
            last.clone()
        });
        menu(result, last, text(preferences, "titleMetric"))
    }

    async fn clicked(ctx: &ExtensionContext, _data: &Value) -> Result<(), String> {
        let started = ctx.host("host.window.launchCommand", json!({"commandName": "analytics"})).await.and_then(|reply| ui::checked(reply, ""));
        if started.is_err() {
            // The command may be switched off.
            ui::open_url(ctx, &format!("{}/insights", api::SITE)).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> Value {
        json!({"user": "ann", "days": 7, "at": "now", "account": {"followers": 12_345, "views": 1, "likes": null},
            "posts": [{"text": "Привет, это довольно длинный текст", "link": "", "numbers": {"views": 1500, "likes": 1, "replies": 0}}]})
    }

    #[test]
    fn the_title_shows_what_was_chosen() {
        let of = |wish: &str| heading(&data(), wish);
        assert_eq!(of("followers"), (Some("12.3K".into()), "Followers: 12,345".into()));
        assert_eq!(of("views"), (Some("1".into()), "Views in the last 7 days: 1".into()));
        assert_eq!(of("likes"), (None, "Likes in the last 7 days: –".into()));
        assert_eq!(of("none").0, None);
        assert_eq!(of("latestPost"), (Some("Привет, это довольно… · 1.5K · 1 · 0".into()), "Latest post: 1,500 views · 1 like · 0 replies".into()));
        assert_eq!(heading(&json!({"posts": []}), "latestPost").1, "No posts yet");
    }

    #[test]
    fn old_numbers_stay_beside_a_problem() {
        let shown = menu(Err(Trouble::Limited.into()), Some(data()), "followers");
        assert_eq!((shown.title.as_str(), shown.tooltip.as_str()), ("", "Threads Limits Requests"));
        assert!(shown != menu(Err(Trouble::Limited.into()), None, "followers"));
    }
}
