//! Looks for a name on many sites in the background and keeps what was found.
use super::{
    apps::{App, Data},
    catalog::{Catalog, Grade, Site},
    check::{self, Log, Status, Target},
    links,
};
use crate::kit;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tokio::sync::Notify;

const STORE: &str = "findings";
/// Names whose findings are kept.
const MOST: usize = 100;

/// Asked besides the own apps. A pair names the default app that stands for the site.
const USUAL: [&str; 23] = [
    "Blacksky", "DEV Community", "Discord", "Docker Hub", "Flickr", "GitLab", "Gumroad", "Keybase", "Letterboxd", "Linktree", "Medium",
    "pixelfed.social", "ProductHunt", "Replit.com", "Snapchat", "SoundCloud", "Substack", "Telegram", "Vimeo", "WordPress", "mastodon.social",
    "Pinterest", "tumblr",
];
const USUAL_APPS: [&str; 5] = ["bluesky", "github", "instagram", "linkedin", "tiktok"];
/// Signal has no public list of names, so only the form of a name can be checked: 3 to 32
/// characters, a dot and at least two digits.
const SIGNAL: &str = "^[A-Za-z_][A-Za-z0-9_]{2,31}\\.(0[1-9]|[1-9][0-9]|[1-9][0-9]{2,8})$";

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub key: String,
    pub name: String,
    /// Missing when the site has no page for a profile.
    pub template: Option<String>,
    pub target: Option<Target>,
    pub pattern: Option<String>,
    pub mine: bool,
    pub nsfw: bool,
    pub domain: Option<String>,
}

impl Entry {
    fn app(app: App, catalog: &Catalog) -> Self {
        let (target, pattern) = catalog.check(&app);
        Self { key: app.value, name: app.name, template: Some(app.url_template), target, pattern, mine: true, nsfw: app.nsfw, domain: app.handle_domain }
    }

    fn site(site: &Site) -> Self {
        let target = site.target(None);
        let pattern = target.as_ref().and_then(|target| target.pattern.clone()).or_else(|| site.username_pattern.clone());
        Self {
            key: site.id.clone(),
            name: site.name.clone(),
            template: site.url_template.clone(),
            target,
            pattern,
            mine: false,
            nsfw: site.nsfw,
            domain: site.handle_domain.clone(),
        }
    }

    /// Changes when the site is asked or opened in another way: an old finding is then worthless.
    pub fn identity(&self) -> String {
        let parts = json!([self.template, self.domain, self.target.as_ref().map(|target| &target.check), self.pattern]);
        Sha256::digest(parts.to_string())[..8].iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

/// The sites to ask, each once. An app stands before the catalog site with the same address.
pub fn entries(everywhere: bool, data: &Data, catalog: &Catalog, nsfw: bool) -> Vec<Entry> {
    let (mut keys, mut templates) = (BTreeSet::new(), BTreeSet::new());
    let (wanted, unwanted): (Vec<App>, Vec<App>) = data.apps().into_iter().partition(|app| nsfw || !app.nsfw);
    // An app that is left out also keeps out the site with the same profiles.
    for app in &unwanted {
        keys.insert(app.value.clone());
        templates.insert(links::comparable(&app.url_template));
    }
    let mut found = vec![];
    let mut add = |entry: Entry| {
        let template = entry.template.as_deref().map(links::comparable);
        if keys.contains(&entry.key) || template.as_ref().is_some_and(|template| templates.contains(template)) {
            return;
        }
        keys.insert(entry.key.clone());
        templates.extend(template);
        found.push(entry);
    };
    let (shown, hidden): (Vec<App>, Vec<App>) = wanted.into_iter().partition(|app| data.is_shown(&app.value));
    let usual = hidden.into_iter().filter(|app| USUAL_APPS.contains(&app.value.as_str()));
    for app in shown.into_iter().chain(usual) {
        add(Entry::app(app, catalog));
    }
    for site in USUAL.into_iter().filter_map(|name| catalog.called(name)) {
        add(Entry::site(site));
    }
    let signal = Entry { key: "format-signal".into(), name: "Signal".into(), template: None, target: None, pattern: Some(SIGNAL.into()), mine: false, nsfw: false, domain: None };
    add(signal);
    if everywhere {
        for site in catalog.sites.iter().filter(|site| site.reliability == Grade::Works && (nsfw || !site.nsfw)) {
            add(Entry::site(site));
        }
    }
    found
}

/// What a search found, also as it is kept.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Findings {
    pub profile: String,
    pub everywhere: bool,
    /// Milliseconds since 1970.
    pub finished_at: i64,
    pub duration_ms: i64,
    pub total: usize,
    pub canceled: bool,
    pub outcomes: BTreeMap<String, Status>,
    pub checked: BTreeMap<String, String>,
}

#[derive(Clone)]
pub struct Run {
    pub findings: Findings,
    pub searching: bool,
    /// Why the findings could not be saved.
    pub trouble: String,
    stop: Arc<Notify>,
}

static RUNS: Mutex<BTreeMap<u64, Run>> = Mutex::new(BTreeMap::new());

fn runs() -> MutexGuard<'static, BTreeMap<u64, Run>> {
    RUNS.lock().unwrap_or_else(|broken| broken.into_inner())
}

pub fn run(id: &Value) -> Option<Run> {
    runs().get(&id.as_u64()?).cloned()
}

/// Ends a search but keeps what it found so far.
pub fn cancel(id: &Value) {
    if let Some(run) = run(id) {
        run.stop.notify_one();
    }
}

/// Ends a search whose results nobody wants any more.
pub fn forget(id: &Value) {
    let gone = id.as_u64().and_then(|id| runs().remove(&id));
    if let Some(run) = gone {
        run.stop.notify_one();
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn start(ctx: &ExtensionContext, profile: &str, everywhere: bool, entries: Vec<Entry>, log: Log) -> Result<u64, String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut findings = Findings { profile: profile.into(), everywhere, total: entries.len(), ..Findings::default() };
    let mut waiting = vec![];
    for entry in entries {
        let name = links::complete(entry.domain.as_deref(), profile);
        findings.checked.insert(entry.key.clone(), entry.identity());
        if !check::fits(entry.pattern.as_deref(), &name) {
            findings.outcomes.insert(entry.key, Status::Invalid);
        } else if let Some(target) = entry.target {
            waiting.push((entry.key, target, name));
        } else {
            findings.outcomes.insert(entry.key, Status::Unchecked);
        }
    }
    let stop = Arc::new(Notify::new());
    runs().insert(id, Run { findings, searching: true, trouble: String::new(), stop: stop.clone() });
    let session = ctx.clone();
    let started = ctx.spawn(async move { work(&session, id, waiting, if everywhere { 16 } else { 8 }, &stop, log).await });
    if started.is_err() {
        runs().remove(&id);
    }
    started.map(|()| id)
}

async fn work(ctx: &ExtensionContext, id: u64, waiting: Vec<(String, Target, String)>, limit: usize, stop: &Notify, log: Log) {
    let began = now();
    let mut waiting = waiting.into_iter();
    let mut asked = tokio::task::JoinSet::new();
    let mut drawn = Instant::now();
    let canceled = loop {
        while asked.len() < limit {
            let Some((key, target, name)) = waiting.next() else { break };
            asked.spawn(async move { (key, check::ask(&target, &name, log).await) });
        }
        let answer = tokio::select! {
            answer = asked.join_next() => answer,
            () = stop.notified() => break true,
        };
        let Some(answer) = answer else { break false };
        if let (Ok((key, status)), Some(run)) = (answer, runs().get_mut(&id)) {
            run.findings.outcomes.insert(key, status);
        }
        if drawn.elapsed() > Duration::from_millis(700) {
            drawn = Instant::now();
            let _ = ctx.invalidate();
        }
    };
    drop(asked);
    let ended = now();
    let findings = runs().get_mut(&id).map(|run| {
        run.findings = Findings { canceled, finished_at: ended, duration_ms: ended - began, ..run.findings.clone() };
        run.findings.clone()
    });
    // Without an entry the search was replaced or cleared.
    let Some(findings) = findings else { return };
    let saved = save(ctx, findings).await;
    if let Some(run) = runs().get_mut(&id) {
        run.searching = false;
        run.trouble = saved.err().unwrap_or_default();
    }
    let _ = ctx.invalidate();
    // A redraw that met a running action was skipped; ask once more.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let _ = ctx.invalidate();
}

fn key(profile: &str) -> String {
    links::clean(profile).to_lowercase()
}

/// A search that began earlier does not replace the findings of a later one.
fn insert(store: &mut Value, findings: &Findings) {
    let mut names: BTreeMap<String, Findings> = BTreeMap::new();
    for (name, saved) in store["names"].as_object().into_iter().flatten() {
        if let Ok(saved) = Findings::deserialize(saved) {
            names.insert(name.clone(), saved);
        }
    }
    let begun = |one: &Findings| one.finished_at - one.duration_ms;
    let name = key(&findings.profile);
    if names.get(&name).is_some_and(|saved| begun(saved) > begun(findings)) {
        return;
    }
    let last = names.get(kit::text(store, "last")).map_or(i64::MIN, begun);
    let last = if last <= begun(findings) { json!(name) } else { store["last"].clone() };
    names.insert(name, findings.clone());
    while names.len() > MOST {
        let oldest = names.iter().min_by_key(|(_, one)| one.finished_at).map(|(name, _)| name.clone());
        oldest.and_then(|name| names.remove(&name));
    }
    *store = json!({"names": names, "last": last});
}

async fn save(ctx: &ExtensionContext, findings: Findings) -> Result<(), String> {
    kit::change(ctx, STORE, move |store| {
        insert(store, &findings);
        Ok(())
    })
    .await
}

/// The findings for a name, or those of the last search.
pub async fn saved(ctx: &ExtensionContext, profile: &str) -> Result<Option<Findings>, String> {
    let store = sdk::read_store(ctx, STORE).await?;
    let name = if profile.is_empty() { kit::text(&store, "last").to_owned() } else { key(profile) };
    Ok(Findings::deserialize(&store["names"][&name]).ok().filter(|findings| !name.is_empty() && !findings.profile.is_empty()))
}

/// The next time the command opens empty. The findings stay for the history.
pub async fn forget_last(ctx: &ExtensionContext) -> Result<(), String> {
    kit::change(ctx, STORE, |store| {
        if let Some(store) = store.as_object_mut() {
            store.remove("last");
        }
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(everywhere: bool, data: &Data, nsfw: bool) -> Vec<String> {
        entries(everywhere, data, &super::super::catalog::tests::sample(), nsfw).into_iter().map(|entry| entry.key).collect()
    }

    #[test]
    fn every_site_is_asked_once() {
        let mut data = Data::default();
        let dev = App { name: "Dev".into(), url_template: "https://www.dev.to/{profile}".into(), ..App::default() };
        let adult = App { name: "Mine".into(), url_template: "https://adult.example/{profile}".into(), nsfw: true, ..App::default() };
        let (dev, adult) = (data.add(dev).unwrap().value, data.add(adult).unwrap().value);
        data.shown.extend([("x".to_owned(), false), ("github".to_owned(), false)]);
        let usual = keys(false, &data, false);
        assert!(usual.contains(&dev) && !usual.contains(&adult) && !usual.contains(&"x".to_owned()));
        // GitHub is hidden but one of the usual sites; the catalog entry for dev.to is the own app.
        assert!(usual.contains(&"github".to_owned()) && !usual.contains(&"catalog-dev-community".to_owned()));
        assert!(usual.contains(&"catalog-discord".to_owned()) && usual.contains(&"format-signal".to_owned()));
        let all = keys(true, &data, false);
        assert!(all.starts_with(&usual) && all.contains(&"catalog-twitter".to_owned()));
        for left_out in ["catalog-adult", "catalog-liar", "catalog-shy", "catalog-github"] {
            assert!(!all.contains(&left_out.to_owned()), "{left_out}");
        }
        assert!(keys(false, &data, true).contains(&adult));
    }

    #[test]
    fn a_signal_name_has_digits_at_its_end() {
        assert!(check::fits(Some(SIGNAL), "anna.01") && check::fits(Some(SIGNAL), "anna.123"));
        assert!(!check::fits(Some(SIGNAL), "anna") && !check::fits(Some(SIGNAL), "anna.00") && !check::fits(Some(SIGNAL), "an.01"));
    }

    #[test]
    fn later_searches_win() {
        let found = |profile: &str, finished_at: i64| Findings { profile: profile.into(), finished_at, duration_ms: 5, ..Findings::default() };
        let mut store = json!({});
        insert(&mut store, &found("@Anna", 100));
        insert(&mut store, &found("anna", 50));
        assert_eq!((store["last"].as_str(), store["names"]["anna"]["finishedAt"].as_i64()), (Some("anna"), Some(100)));
        insert(&mut store, &found("bob", 60));
        assert_eq!((store["last"].as_str(), store["names"].as_object().unwrap().len()), (Some("anna"), 2));
        for index in 0..150 {
            insert(&mut store, &found(&format!("n{index}"), 1000 + index));
        }
        assert_eq!((store["last"].as_str(), store["names"].as_object().unwrap().len()), (Some("n149"), MOST));
    }

    #[test]
    fn an_edited_app_has_another_identity() {
        let data = Data::default();
        let catalog = super::super::catalog::tests::sample();
        let entry = entries(false, &data, &catalog, false).remove(0);
        assert_eq!(entry.identity(), entry.clone().identity());
        assert_ne!(Entry { domain: Some("b.example".into()), ..entry.clone() }.identity(), entry.identity());
    }
}
