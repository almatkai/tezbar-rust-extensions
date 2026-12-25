//! What the reader keeps: subscriptions, read marks and when a feed was last seen.
use super::feed::{self, Feed, Page};
use crate::{play::put, secrets, shared};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const FEEDS: &str = "feeds";
const READ: &str = "read";
const SEEN: &str = "seen";
const LOGINS: &str = "logins";
const MOST_FEEDS: usize = 500;
const MOST_MARKS: usize = 20_000;
const FRESH_FOR: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Subscription {
    /// Never holds a user name or password.
    pub url: String,
    pub title: String,
    pub link: String,
    pub icon: String,
    pub original_title: Option<String>,
    pub time_zone: Option<String>,
    /// Whether the encrypted store has a user name and password for this feed.
    pub login: bool,
}

impl Subscription {
    pub fn zone(&self) -> Option<Tz> {
        self.time_zone.as_deref()?.parse().ok()
    }
}

fn stored(store: &Value) -> Vec<Subscription> {
    shared::list(&store["list"]).iter().filter_map(|feed| serde_json::from_value(feed.clone()).ok()).collect()
}

/// An unreadable store is an error: treating it as empty would lose the subscriptions.
pub async fn feeds(ctx: &ExtensionContext) -> Result<Vec<Subscription>, String> {
    Ok(stored(&sdk::read_store(ctx, FEEDS).await?))
}

/// Changes the list as it is now, which another window may have changed meanwhile.
pub async fn change(
    ctx: &ExtensionContext,
    change: impl FnOnce(&mut Vec<Subscription>) -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    sdk::update_store(ctx, FEEDS, move |store| {
        let mut feeds = stored(store);
        change(&mut feeds)?;
        put(store, "list", serde_json::to_value(feeds).map_err(|_| "The subscriptions could not be saved")?);
        Ok(())
    })
    .await
    .map(|_| ())
}

pub async fn edit(ctx: &ExtensionContext, url: &str, edit: impl FnOnce(&mut Subscription) + Send + 'static) -> Result<(), String> {
    let url = url.to_owned();
    change(ctx, move |feeds| {
        let feed = feeds.iter_mut().find(|feed| feed.url == url).ok_or("This subscription no longer exists")?;
        edit(feed);
        Ok(())
    })
    .await
}

/// Moves a feed one place; at the end of the list nothing happens.
pub async fn shift(ctx: &ExtensionContext, url: &str, up: bool) -> Result<(), String> {
    let url = url.to_owned();
    change(ctx, move |feeds| {
        let at = feeds.iter().position(|feed| feed.url == url).ok_or("This subscription no longer exists")?;
        let to = if up { at.checked_sub(1) } else { Some(at + 1).filter(|to| *to < feeds.len()) };
        if let Some(to) = to {
            feeds.swap(at, to);
        }
        Ok(())
    })
    .await
}

pub async fn remove(ctx: &ExtensionContext, url: &str) -> Result<(), String> {
    let (gone, login) = (url.to_owned(), url.to_owned());
    let had_login = feeds(ctx).await?.iter().any(|feed| feed.url == url && feed.login);
    change(ctx, move |feeds| {
        feeds.retain(|feed| feed.url != gone);
        Ok(())
    })
    .await?;
    if had_login {
        secrets::update(ctx, LOGINS, move |store| {
            if let Some(store) = store.as_object_mut() {
                store.remove(&login);
            }
            Ok(())
        })
        .await
        .map_err(|reason| format!("The feed is removed, but its password could not be deleted: {reason}"))?;
    }
    Ok(())
}

// ---- Addresses ----

/// A typed address without its user name and password, and those as "user:password".
pub fn split_login(typed: &str) -> Result<(String, Option<String>), String> {
    let bad = "Enter the web address of a feed";
    let typed = typed.trim();
    let typed = typed.strip_prefix("feed:").map_or(typed, |rest| rest.trim_start_matches("//"));
    if typed.is_empty() || typed.len() > 4000 {
        return Err(bad.into());
    }
    let whole = if typed.contains("://") { typed.to_owned() } else { format!("https://{typed}") };
    let mut url = Url::parse(&whole).map_err(|_| bad)?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none_or(str::is_empty) {
        return Err(bad.into());
    }
    let plain = |text: &str| decoded(text);
    let login = (!url.username().is_empty() || url.password().is_some())
        .then(|| format!("{}:{}", plain(url.username()), plain(url.password().unwrap_or_default())));
    url.set_username("").and_then(|()| url.set_password(None)).map_err(|()| bad)?;
    url.set_fragment(None);
    Ok((url.into(), login))
}

fn decoded(text: &str) -> String {
    let mut bytes = vec![];
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        let hex = |byte: u8| char::from(byte).to_digit(16);
        match (first, tail) {
            (b'%', [high, low, after @ ..]) if hex(*high).is_some() && hex(*low).is_some() => {
                bytes.push((hex(*high).unwrap_or(0) * 16 + hex(*low).unwrap_or(0)) as u8);
                rest = after;
            }
            _ => {
                bytes.push(*first);
                rest = tail;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

async fn logins(ctx: &ExtensionContext, feeds: &[Subscription]) -> Result<Value, String> {
    if feeds.iter().any(|feed| feed.login) { secrets::load(ctx, LOGINS).await } else { Ok(json!({})) }
}

/// Whether both addresses belong to the same server, so that one may get the login of the other.
fn same_server(one: &str, two: &str) -> bool {
    matches!((Url::parse(one), Url::parse(two)), (Ok(one), Ok(two)) if one.origin() == two.origin())
}

// ---- Adding ----

/// Loads the feed at a typed address and subscribes to it.
pub async fn subscribe(ctx: &ExtensionContext, typed: &str) -> Result<Subscription, String> {
    let (mut url, login) = split_login(typed)?;
    let mut page = feed::load(&url, login.as_deref()).await?;
    if let Page::Hint(target) = page {
        if login.is_some() && !same_server(&url, &target) {
            return Err("The address did not return a feed".into());
        }
        page = feed::load(&target, login.as_deref()).await?;
        url = target;
    }
    let Page::Feed(found) = page else { return Err("The address did not return a feed".into()) };
    let icon = if found.image.is_empty() { String::new() } else { found.image.clone() };
    let feed = Subscription {
        title: if found.title.is_empty() { host(&url) } else { found.title.clone() },
        link: found.link.clone(),
        icon,
        login: login.is_some(),
        url,
        ..Default::default()
    };
    add(ctx, feed.clone(), login).await?;
    remember(&feed.url, found).await;
    Ok(feed)
}

fn host(url: &str) -> String {
    Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_else(|| "Feed".into())
}

async fn add(ctx: &ExtensionContext, feed: Subscription, login: Option<String>) -> Result<(), String> {
    let check = |feeds: &[Subscription], url: &str| {
        if let Some(known) = feeds.iter().find(|feed| feed.url == url) {
            return Err(format!("You already have this feed: {}", known.title));
        }
        if feeds.len() >= MOST_FEEDS { Err(format!("There is room for {MOST_FEEDS} feeds")) } else { Ok(()) }
    };
    check(&feeds(ctx).await?, &feed.url)?;
    if let Some(login) = login {
        let url = feed.url.clone();
        secrets::update(ctx, LOGINS, move |store| {
            put(store, &url, login);
            Ok(())
        })
        .await
        .map_err(|reason| format!("The password could not be kept safely, so the feed was not added: {reason}"))?;
    }
    change(ctx, move |feeds| {
        check(feeds, &feed.url)?;
        feeds.push(feed);
        Ok(())
    })
    .await
}

/// A second subscription with another address, taking over the other settings.
pub async fn duplicate(ctx: &ExtensionContext, from: &str, typed: &str, title: &str) -> Result<Subscription, String> {
    let original = feeds(ctx).await?.into_iter().find(|feed| feed.url == from).ok_or("This subscription no longer exists")?;
    let (url, mut login) = split_login(typed)?;
    if login.is_none() && original.login && same_server(from, &url) {
        login = logins(ctx, std::slice::from_ref(&original)).await?[from].as_str().map(str::to_owned);
    }
    let title = ui::clean_line(title, 300);
    let feed = Subscription {
        url,
        title: if title.is_empty() { original.title.clone() } else { title },
        original_title: None,
        login: login.is_some(),
        ..original
    };
    add(ctx, feed.clone(), login).await?;
    Ok(feed)
}

// ---- Stories ----

fn cache_key(url: &str) -> String {
    format!("feed {url}")
}

async fn remember(url: &str, feed: Feed) {
    let value = serde_json::to_value(feed).map_err(|_| String::new());
    let _ = shared::cached(&cache_key(url), shared::FRESH, async { value }).await;
}

async fn articles(url: String, login: Option<String>, fresh: bool) -> Result<Arc<Value>, String> {
    let age = if fresh { shared::FRESH } else { FRESH_FOR };
    shared::cached(&cache_key(&url), age, async {
        match feed::load(&url, login.as_deref()).await? {
            Page::Feed(feed) => serde_json::to_value(feed).map_err(|_| "The feed could not be read".into()),
            Page::Hint(_) => Err("The address no longer returns a feed".into()),
        }
    })
    .await
}

/// The articles of every feed, and why some could not be loaded.
pub struct Loaded {
    pub feeds: Vec<(Subscription, Arc<Value>)>,
    pub failed: Vec<(String, String)>,
}

/// Loads up to eight feeds at a time and gives up on what is not there after a minute.
pub async fn load_all(ctx: &ExtensionContext, feeds: &[Subscription], fresh: bool) -> Loaded {
    let end = Instant::now() + Duration::from_secs(60);
    let logins = logins(ctx, feeds).await;
    let mut loaded = Loaded { feeds: vec![], failed: vec![] };
    for batch in feeds.chunks(8) {
        let tasks: Vec<_> = batch
            .iter()
            .map(|feed| {
                let login = match (&logins, feed.login) {
                    (_, false) => Ok(None),
                    (Ok(logins), true) => match logins[feed.url.as_str()].as_str() {
                        Some(login) => Ok(Some(login.to_owned())),
                        None => Err("The saved password is missing. Add the feed again.".to_owned()),
                    },
                    (Err(reason), true) => Err(reason.clone()),
                };
                let url = feed.url.clone();
                (feed, tokio::spawn(async move { articles(url, login?, fresh).await }))
            })
            .collect();
        for (feed, mut task) in tasks {
            let result = tokio::time::timeout_at(end.into(), &mut task).await;
            match result {
                Ok(done) => match done.unwrap_or_else(|_| Err("Loading was interrupted".into())) {
                    Ok(articles) => loaded.feeds.push((feed.clone(), articles)),
                    Err(reason) => loaded.failed.push((feed.title.clone(), reason)),
                },
                Err(_) => {
                    task.abort();
                    loaded.failed.push((feed.title.clone(), "It took too long".into()));
                }
            }
        }
    }
    loaded
}

// ---- Marks ----

pub type Marks = BTreeMap<String, i64>;

fn marks(store: &Value) -> Marks {
    store.as_object().into_iter().flatten().filter_map(|(id, at)| Some((id.clone(), at.as_i64()?))).collect()
}

pub async fn read_marks(ctx: &ExtensionContext) -> Marks {
    marks(&sdk::read_store(ctx, READ).await.unwrap_or_default())
}

pub async fn mark_read(ctx: &ExtensionContext, id: &str, at: i64) -> Result<(), String> {
    let id = id.to_owned();
    sdk::update_store(ctx, READ, move |store| {
        put(store, &id, at);
        let mut known = marks(store);
        if known.len() > MOST_MARKS {
            // The oldest tenth goes at once, so that this does not happen every time.
            let mut times: Vec<i64> = known.values().copied().collect();
            times.sort_unstable();
            let limit = times.get(known.len() - MOST_MARKS * 9 / 10).copied().unwrap_or(0);
            known.retain(|_, at| *at >= limit);
            *store = json!(known);
        }
        Ok(())
    })
    .await
    .map(|_| ())
    .map_err(|_| "The read mark could not be saved".into())
}

/// When each feed was last seen, and from now on the newest dates in `newest`.
pub async fn swap_seen(ctx: &ExtensionContext, newest: Map<String, Value>) -> Marks {
    let before = marks(&sdk::read_store(ctx, SEEN).await.unwrap_or_default());
    // Without this the green dots only stay longer than they should.
    let _ = sdk::update_store(ctx, SEEN, move |store| {
        if let Some(store) = store.as_object_mut() {
            store.extend(newest);
        }
        Ok(())
    })
    .await;
    before
}

/// The page of a feed's site, if it can be opened.
pub fn site(feed: &Subscription) -> Option<String> {
    web::safe_link(&feed.link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_leaves_the_address() {
        let split = |text: &str| split_login(text).unwrap();
        assert_eq!(split("https://ann:p%40ss@e.org/feed?x=1#top"), ("https://e.org/feed?x=1".into(), Some("ann:p@ss".into())));
        assert_eq!(split(" e.org/feed "), ("https://e.org/feed".into(), None));
        assert_eq!(split("feed://e.org/a").0, "https://e.org/a");
        assert_eq!(split("feed:http://e.org/a").0, "http://e.org/a");
        assert_eq!(decoded("%D0%96%zz%"), "Ж%zz%");
        for bad in ["", "file:///etc/passwd", "https://", "🎉 🎉", "javascript://x"] {
            assert!(split_login(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_login_only_goes_to_its_own_server() {
        assert!(same_server("https://e.org/a", "https://e.org/b"));
        for other in ["http://e.org/a", "https://f.org/a", "https://e.org:444/a", "x"] {
            assert!(!same_server("https://e.org/a", other), "{other}");
        }
    }

    #[test]
    fn old_and_odd_entries_are_read() {
        let store = json!({"list": [{"url": "https://e.org", "title": "E", "timeZone": "Asia/Tokyo", "later": 1}, 5]});
        let feeds = stored(&store);
        assert_eq!((feeds.len(), feeds[0].zone(), feeds[0].login), (1, Some(Tz::Asia__Tokyo), false));
        assert_eq!(marks(&json!({"a": 5, "b": "x"})).len(), 1);
    }
}
