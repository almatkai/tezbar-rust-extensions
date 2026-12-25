//! What the extension keeps: own apps, which apps are shown, the history and the favourites.
use super::{
    catalog::{Catalog, Platform},
    links,
};
use crate::kit;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};

const STORE: &str = "profiles";
pub const MOST: usize = 100;
/// The history also holds the names that were looked for.
pub const SEARCH: &str = "find-profile";

const DEFAULTS: [(&str, &str, &str); 12] = [
    ("Bluesky", "bluesky", "https://bsky.app/profile/{profile}"),
    ("Raycast", "raycast", "https://www.raycast.com/{profile}"),
    ("Threads", "threads", "https://www.threads.net/@{profile}"),
    ("X", "x", "https://x.com/{profile}"),
    ("GitHub", "github", "https://github.com/{profile}"),
    ("Facebook", "facebook", "https://www.facebook.com/{profile}"),
    ("Reddit", "reddit", "https://www.reddit.com/user/{profile}"),
    ("YouTube", "youtube", "https://www.youtube.com/user/{profile}"),
    ("YouTube Brand", "youtube-brand", "https://www.youtube.com/@{profile}"),
    ("Instagram", "instagram", "https://www.instagram.com/{profile}"),
    ("LinkedIn", "linkedin", "https://www.linkedin.com/in/{profile}"),
    ("TikTok", "tiktok", "https://www.tiktok.com/@{profile}"),
];

pub fn is_default(id: &str) -> bool {
    DEFAULTS.iter().any(|(_, known, _)| *known == id)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct App {
    pub name: String,
    /// The id. It stays the same when the app is edited.
    pub value: String,
    pub url_template: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub nsfw: bool,
    /// A bare name belongs to this server: `anna` means `anna.bsky.social`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle_domain: Option<String>,
}

fn defaults() -> Vec<App> {
    let app = |(name, value, template): (&str, &str, &str)| {
        let bluesky = value == "bluesky";
        App {
            name: name.into(),
            value: value.into(),
            url_template: template.into(),
            platform: bluesky.then_some(Platform::AtProto),
            nsfw: false,
            handle_domain: bluesky.then(|| "bsky.social".into()),
        }
    };
    DEFAULTS.into_iter().map(app).collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Visit {
    pub profile: String,
    pub app: String,
    pub app_name: String,
    /// Milliseconds since 1970.
    pub timestamp: i64,
    pub count: u64,
}

/// One key per profile and app, so "@Alice" and "alice" are the same.
pub fn pair(profile: &str, app: &str) -> String {
    format!("{}::{}", app.trim().to_lowercase(), links::clean(profile).to_lowercase())
}

impl Visit {
    pub fn key(&self) -> String {
        pair(&self.profile, &self.app)
    }
}

pub fn newest_first(history: &mut [Visit]) {
    history.sort_by_key(|visit| std::cmp::Reverse(visit.timestamp));
}

#[derive(Clone, Debug, Default)]
pub struct Data {
    pub custom: Vec<App>,
    /// Apps that are not in here are shown.
    pub shown: BTreeMap<String, bool>,
    pub history: Vec<Visit>,
    pub starred: Vec<String>,
}

/// The entries that can be read.
fn list<T: DeserializeOwned>(value: &Value) -> Vec<T> {
    kit::array(value).iter().filter_map(|item| T::deserialize(item).ok()).collect()
}

impl Data {
    fn read(store: &Value) -> Self {
        let shown = store["shown"].as_object().into_iter().flatten().filter_map(|(id, shown)| Some((id.clone(), shown.as_bool()?)));
        Self { custom: list(&store["customApps"]), shown: shown.collect(), history: list(&store["history"]), starred: list(&store["starred"]) }
    }

    fn write(&self, store: &mut Value) {
        if let Some(store) = store.as_object_mut() {
            store.insert("customApps".into(), json!(self.custom));
            store.insert("shown".into(), json!(self.shown));
            store.insert("history".into(), json!(self.history));
            store.insert("starred".into(), json!(self.starred));
        }
    }

    pub fn apps(&self) -> Vec<App> {
        defaults().into_iter().chain(self.custom.iter().cloned()).collect()
    }

    pub fn is_shown(&self, id: &str) -> bool {
        self.shown.get(id).copied().unwrap_or(true)
    }

    pub fn visible(&self) -> Vec<App> {
        self.apps().into_iter().filter(|app| self.is_shown(&app.value)).collect()
    }

    /// Also a site of the catalog that is not an app yet, so a profile found there can be opened.
    pub fn find(&self, id: &str, catalog: &Catalog) -> Option<App> {
        self.apps().into_iter().find(|app| app.value == id).or_else(|| catalog.site(id)?.app())
    }

    pub fn same_site(&self, template: &str, except: &str) -> Option<App> {
        let wanted = links::comparable(template);
        self.apps().into_iter().find(|app| app.value != except && links::comparable(&app.url_template) == wanted)
    }

    fn verify(&self, input: &App, except: &str) -> Result<(), String> {
        if input.name.trim().is_empty() {
            return Err("Enter a name".into());
        }
        if let Some(problem) = links::problem(&input.url_template) {
            return Err(problem.into());
        }
        match self.same_site(&input.url_template, except) {
            Some(app) => Err(format!("\"{}\" already opens profiles on this site", app.name)),
            None => Ok(()),
        }
    }

    /// Adds an app and returns it. An `input.value` is the id of a catalog site; without one the
    /// id follows from the address.
    pub fn add(&mut self, input: App) -> Result<App, String> {
        self.verify(&input, "")?;
        let apps = self.apps();
        let value = if input.value.is_empty() {
            let base = links::app_id(&input.url_template);
            if base.is_empty() {
                return Err("No id can be made from this URL template".into());
            }
            // An id that the history or the favourites still use belongs to a deleted app.
            let starred = self.starred.iter().filter_map(|pair| Some(pair.split_once("::")?.0));
            let used = self.history.iter().map(|visit| visit.app.as_str()).chain(starred).chain(self.shown.keys().map(String::as_str));
            let used: BTreeSet<&str> = used.chain(apps.iter().map(|app| app.value.as_str())).collect();
            let mut names = std::iter::once(base.clone()).chain((2..).map(|number| format!("{base}-{number}")));
            names.find(|name| !used.contains(name.as_str())).unwrap_or(base)
        } else if apps.iter().any(|app| app.value == input.value) {
            return Err("This site is already in My Apps".into());
        } else {
            input.value.clone()
        };
        let app = App { name: input.name.trim().into(), value, url_template: input.url_template.trim().into(), ..input };
        self.custom.push(app.clone());
        Ok(app)
    }

    pub fn edit(&mut self, id: &str, input: App) -> Result<App, String> {
        self.verify(&input, id)?;
        let app = self.custom.iter_mut().find(|app| app.value == id).ok_or("This app does not exist any more")?;
        *app = App { name: input.name.trim().into(), value: id.into(), url_template: input.url_template.trim().into(), ..input };
        Ok(app.clone())
    }

    pub fn remove(&mut self, id: &str) {
        self.custom.retain(|app| app.value != id);
        self.shown.remove(id);
    }

    /// The opened pair goes to the top.
    pub fn record(&mut self, profile: &str, app: &str, name: &str, now: i64) {
        let key = pair(profile, app);
        let (same, mut others): (Vec<Visit>, Vec<Visit>) = std::mem::take(&mut self.history).into_iter().partition(|visit| visit.key() == key);
        let count = same.iter().fold(1u64, |sum, visit| sum.saturating_add(visit.count));
        newest_first(&mut others);
        others.insert(0, Visit { profile: links::clean(profile).into(), app: app.into(), app_name: name.into(), timestamp: now, count });
        others.truncate(MOST);
        self.history = others;
    }

    /// Two entries with the same name afterwards become one.
    pub fn rename(&mut self, old: &str, app: &str, new: &str) {
        let (from, to) = (pair(old, app), pair(new, app));
        let Some(renamed) = self.history.iter().find(|visit| visit.key() == from).cloned() else { return };
        let (same, mut others): (Vec<Visit>, Vec<Visit>) =
            std::mem::take(&mut self.history).into_iter().partition(|visit| visit.key() == from || visit.key() == to);
        others.push(Visit {
            profile: links::clean(new).into(),
            timestamp: same.iter().map(|visit| visit.timestamp).max().unwrap_or(renamed.timestamp),
            count: same.iter().fold(0u64, |sum, visit| sum.saturating_add(visit.count)),
            ..renamed
        });
        newest_first(&mut others);
        self.history = others;
        if self.starred.contains(&from) {
            self.starred.retain(|pair| *pair != from && *pair != to);
            self.starred.push(to);
        }
    }

    /// Returns whether it is a favourite now.
    pub fn star(&mut self, profile: &str, app: &str) -> bool {
        let key = pair(profile, app);
        let before = self.starred.len();
        self.starred.retain(|pair| *pair != key);
        let added = self.starred.len() == before;
        if added {
            self.starred.push(key);
        }
        added
    }
}

pub async fn data(ctx: &ExtensionContext) -> Result<Data, String> {
    Ok(Data::read(&sdk::read_store(ctx, STORE).await?))
}

/// Reads, changes and saves in one step.
pub async fn edit<T: Send + 'static>(ctx: &ExtensionContext, work: impl FnOnce(&mut Data) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    kit::change(ctx, STORE, move |store| {
        let mut data = Data::read(store);
        let done = work(&mut data)?;
        data.write(store);
        Ok(done)
    })
    .await
}

/// What the screens remember: the last profile and app, the filter of the history.
pub async fn remembered(ctx: &ExtensionContext, name: &str) -> Result<Value, String> {
    Ok(sdk::read_store(ctx, STORE).await?[name].take())
}

pub async fn remember(ctx: &ExtensionContext, name: &'static str, value: Value) -> Result<(), String> {
    kit::change(ctx, STORE, move |store| {
        if let Some(store) = store.as_object_mut() {
            store.insert(name.into(), value);
        }
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(name: &str, template: &str) -> App {
        App { name: name.into(), url_template: template.into(), ..App::default() }
    }

    #[test]
    fn apps_are_added_once_and_keep_their_id() {
        let mut data = Data::default();
        let app = data.add(input(" Мой ", " https://social.example/@{profile} ")).unwrap();
        assert_eq!((app.name.as_str(), app.value.as_str()), ("Мой", "social-example"));
        for bad in [input("", "https://a.example/{profile}"), input("A", "https://a.example"), input("A", "http://www.x.com/{profile}/"), input("A", "https://social.example/@{profile}")] {
            assert!(data.add(bad.clone()).is_err(), "{bad:?}");
        }
        assert_eq!(data.edit("social-example", input("B", "https://b.example/{profile}")).unwrap().value, "social-example");
        assert!(data.edit("x", input("B", "https://c.example/{profile}")).is_err());
        data.record("anna", "social-example", "B", 1);
        data.remove("social-example");
        // The history still belongs to the deleted app.
        assert_eq!(data.add(input("C", "https://social.example/@{profile}")).unwrap().value, "social-example-2");
    }

    #[test]
    fn visits_are_counted_per_profile_and_app() {
        let mut data = Data::default();
        for (name, app, time) in [("Alice", "x", 1), ("bob", "x", 2), ("@alice", "x", 3), ("alice", "github", 4)] {
            data.record(name, app, app, time);
        }
        let seen: Vec<_> = data.history.iter().map(|visit| (visit.profile.as_str(), visit.app.as_str(), visit.count)).collect();
        assert_eq!(seen, [("alice", "github", 1), ("alice", "x", 2), ("bob", "x", 1)]);
        assert!(data.star("bob", "x") && data.star("alice", "x") && !data.star("ALICE", "x"));
        data.rename("bob", "x", "alice");
        assert_eq!((data.history.len(), data.history[1].count, data.starred.clone()), (2, 3, vec!["x::alice".to_owned()]));
        for index in 0..150 {
            data.record(&format!("n{index}"), "x", "X", index);
        }
        assert_eq!((data.history.len(), data.history[0].profile.as_str()), (MOST, "n149"));
    }

    #[test]
    fn a_damaged_file_loses_only_the_damaged_parts() {
        let store = json!({"customApps": [{"name": "A"}, {"name": "B", "value": "b", "urlTemplate": "https://b.example/{profile}"}],
            "shown": {"x": false, "y": 1}, "history": 5, "starred": ["x::a", 2], "last": {"app": "x"}});
        let data = Data::read(&store);
        assert_eq!((data.custom.len(), data.is_shown("x"), data.is_shown("y"), data.starred.len()), (1, false, true, 1));
        let mut again = store.clone();
        data.write(&mut again);
        assert_eq!(again["last"], store["last"]);
        assert_eq!(data.visible().len(), 12);
    }
}
