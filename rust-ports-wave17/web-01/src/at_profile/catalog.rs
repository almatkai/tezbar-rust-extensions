//! The list of sites that Find Profile knows, and how each of them is asked.
//!
//! The first copy is the graded list that the original extension publishes. "Update Catalog"
//! replaces it with the current list of the Sherlock project, tested from here.
use super::{
    apps::{self, App},
    check::{self, Check, Log, Signal, Status, Target},
    links,
};
use crate::kit::{self, text, Fault};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::web::Request;
use tokio::sync::Mutex;

const STORE: &str = "catalog";
const FIRST: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/at-profile/src/catalog/sherlock.json";

/// Software that many sites run. Each answers the same questions on every one of its sites.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Mastodon,
    Lemmy,
    Discourse,
    AtProto,
    GitLab,
}

impl Platform {
    pub const ALL: [Self; 5] = [Self::Mastodon, Self::Lemmy, Self::Discourse, Self::AtProto, Self::GitLab];

    pub fn id(self) -> &'static str {
        match self {
            Self::Mastodon => "mastodon",
            Self::Lemmy => "lemmy",
            Self::Discourse => "discourse",
            Self::AtProto => "atproto",
            Self::GitLab => "gitlab",
        }
    }

    pub fn named(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|platform| platform.id() == id)
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Mastodon => "Mastodon",
            Self::Lemmy => "Lemmy",
            Self::Discourse => "Discourse",
            Self::AtProto => "AT Protocol",
            Self::GitLab => "GitLab",
        }
    }

    fn pattern(self) -> &'static str {
        match self {
            Self::Mastodon => "^[A-Za-z0-9_]+([.-]+[A-Za-z0-9_]+)*$",
            Self::Lemmy => "^[A-Za-z0-9_]+$",
            Self::Discourse => "^[^\\s/?#]+$",
            Self::AtProto => "^[A-Za-z0-9.-]+$",
            Self::GitLab => "^[A-Za-z0-9_][A-Za-z0-9_.-]*$",
        }
    }

    pub fn target(self, template: &str) -> Target {
        let base = origin(template).unwrap_or_default();
        let by_status = |path: &str| Check {
            signals: vec![Signal::Status],
            method: Some("GET".into()),
            probe_url: Some(format!("{base}{path}")),
            ..Check::default()
        };
        let check = match self {
            Self::Mastodon => by_status("/api/v1/accounts/lookup?acct={profile}"),
            Self::Lemmy => by_status("/api/v3/user?username={profile}"),
            Self::Discourse => by_status("/u/{profile}.json"),
            // This service finds an account on any server. For an unknown name it answers with
            // status 500 and a sentence.
            Self::AtProto => Check {
                signals: vec![Signal::Status, Signal::Message],
                method: Some("GET".into()),
                probe_url: Some("https://slingshot.microcosm.blue/xrpc/com.atproto.identity.resolveHandle?handle={profile}".into()),
                not_found_text: vec!["Could not resolve handle".into()],
                ..Check::default()
            },
            // An empty list means nobody.
            Self::GitLab => Check {
                signals: vec![Signal::Message],
                probe_url: Some(format!("{base}/api/v4/users?username={{profile}}")),
                not_found_body: Some("[]".into()),
                ..Check::default()
            },
        };
        Target { template: template.into(), check, pattern: Some(self.pattern().into()) }
    }

    /// An address that only this software answers in this way. Apps of the AT Protocol have none.
    fn sign(self) -> Option<&'static str> {
        match self {
            Self::Mastodon => Some("/api/v1/instance"),
            Self::Lemmy => Some("/api/v3/site"),
            Self::Discourse => Some("/site.json"),
            Self::GitLab => Some("/api/v4/users?username=root"),
            Self::AtProto => None,
        }
    }

    fn matches(self, answer: &Value) -> bool {
        match self {
            Self::Mastodon => answer["uri"].is_string(),
            Self::Lemmy => answer["site_view"].is_object(),
            Self::Discourse => answer.get("default_archetype").is_some(),
            Self::GitLab => answer.is_array(),
            Self::AtProto => false,
        }
    }
}

fn origin(template: &str) -> Option<String> {
    let url = url::Url::parse(&template.trim().replace(links::MARK, "x")).ok()?;
    Some(url.origin().ascii_serialization()).filter(|origin| origin != "null")
}

/// Asks a site which software it runs. `Err` means that it did not answer at all.
pub async fn detect(template: &str) -> Result<Option<Platform>, String> {
    let Some(base) = origin(template) else { return Ok(None) };
    let answers = kit::fan_out(Platform::ALL.to_vec(), 5, |platform| {
        let url = platform.sign().map(|path| format!("{base}{path}"));
        async move {
            let reply = Request::get(url?).header("Accept", "application/json").timeout(6).follow().allow_http().send().await.ok()?;
            Some((platform, reply.ok() && reply.json().is_ok_and(|answer| platform.matches(&answer))))
        }
    });
    let answers: Vec<(Platform, bool)> = answers.await.into_iter().flatten().collect();
    if answers.is_empty() {
        return Err("The site did not answer".into());
    }
    Ok(answers.into_iter().find(|(_, matches)| *matches).map(|(platform, _)| platform))
}

/// How far the answers of a site can be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Grade {
    Works,
    /// The site did not let itself be tested.
    Unverified,
    /// It gave a wrong answer, so it is never asked.
    Unreliable,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Site {
    /// Also the id of the app when the site is added, so it never changes.
    pub id: String,
    pub name: String,
    /// Missing when the site has no page for a profile and only says whether a name is taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url_template: Option<String>,
    pub homepage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username_pattern: Option<String>,
    pub known_username: String,
    pub nsfw: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle_domain: Option<String>,
    pub check: Check,
    pub reliability: Grade,
}

impl Site {
    pub fn app(&self) -> Option<App> {
        Some(App {
            name: self.name.clone(),
            value: self.id.clone(),
            url_template: self.url_template.clone()?,
            platform: self.platform,
            nsfw: self.nsfw,
            handle_domain: self.handle_domain.clone(),
        })
    }

    /// Nothing when the site gives wrong answers.
    pub fn target(&self, template: Option<&str>) -> Option<Target> {
        if self.reliability == Grade::Unreliable {
            return None;
        }
        let template = template.or(self.url_template.as_deref()).unwrap_or(&self.homepage);
        let Some(platform) = self.platform else {
            return Some(Target { template: template.into(), check: self.check.clone(), pattern: self.username_pattern.clone() });
        };
        let target = platform.target(template);
        Some(Target { pattern: self.username_pattern.clone().or(target.pattern.clone()), ..target })
    }
}

/// One that the Sherlock project does not list.
fn blacksky() -> Site {
    Site {
        id: "catalog-blacksky".into(),
        name: "Blacksky".into(),
        url_template: Some("https://blacksky.community/profile/{profile}".into()),
        homepage: "https://blacksky.community".into(),
        username_pattern: None,
        known_username: String::new(),
        nsfw: false,
        platform: Some(Platform::AtProto),
        handle_domain: Some("blacksky.app".into()),
        check: Check { signals: vec![Signal::Status], ..Check::default() },
        reliability: Grade::Works,
    }
}

#[derive(Default)]
pub struct Catalog {
    pub sites: Vec<Site>,
    /// `comparable` of every site, in the same order.
    templates: Vec<String>,
    /// The day it was tested.
    pub tested: String,
    /// Built by "Update Catalog".
    pub updated: bool,
}

impl Catalog {
    fn new(mut sites: Vec<Site>, tested: &str, updated: bool) -> Self {
        let extra = blacksky();
        sites.retain(|site| site.id != extra.id);
        sites.push(extra);
        let templates = sites.iter().map(|site| site.url_template.as_deref().map(links::comparable).unwrap_or_default()).collect();
        Self { sites, templates, tested: tested.into(), updated }
    }

    /// A list in which more than a tenth is damaged is not used.
    fn read(value: &Value, updated: bool) -> Option<Self> {
        let rows = value["sites"].as_array()?;
        let good = |row: &Value| Site::deserialize(row).ok().filter(|site| !site.check.signals.is_empty());
        let sites: Vec<Site> = rows.iter().filter_map(good).collect();
        let enough = !sites.is_empty() && sites.len() * 10 >= rows.len() * 9;
        enough.then(|| Self::new(sites, text(value, "probedAt"), updated))
    }

    pub fn site(&self, id: &str) -> Option<&Site> {
        self.sites.iter().find(|site| site.id == id)
    }

    pub fn called(&self, name: &str) -> Option<&Site> {
        self.sites.iter().find(|site| site.name == name)
    }

    fn opening(&self, template: &str) -> Option<&Site> {
        let wanted = links::comparable(template);
        self.templates.iter().position(|known| !known.is_empty() && *known == wanted).map(|at| &self.sites[at])
    }

    /// How an app is asked, and which names it can have.
    pub fn check(&self, app: &App) -> (Option<Target>, Option<String>) {
        if apps::is_default(&app.value) {
            return self.built_in(app);
        }
        // An added site keeps its id when its address is edited, so the address decides.
        let site = self.site(&app.value).filter(|site| site.url_template.as_deref().map(links::comparable) == Some(links::comparable(&app.url_template)));
        let site = site.or_else(|| self.opening(&app.url_template));
        if let Some(site) = site.filter(|site| site.reliability == Grade::Unreliable) {
            return (None, site.username_pattern.clone());
        }
        let target = app.platform.map(|platform| platform.target(&app.url_template)).or_else(|| site?.target(Some(&app.url_template)));
        let pattern = target.as_ref().and_then(|target| target.pattern.clone());
        (target, pattern)
    }

    /// The default apps borrow the check of a catalog site or have none: X, Reddit, Threads and
    /// Facebook answer the same for every name.
    fn built_in(&self, app: &App) -> (Option<Target>, Option<String>) {
        let template = app.url_template.as_str();
        let borrowed = |name: &str, pattern: Option<&str>| {
            let site = self.called(name);
            let pattern = pattern.map(str::to_owned).or_else(|| site?.username_pattern.clone());
            (site.and_then(|site| site.target(Some(template))).map(|target| Target { pattern: pattern.clone(), ..target }), pattern)
        };
        let status = || Target { template: template.into(), check: Check { signals: vec![Signal::Status], ..Check::default() }, pattern: None };
        match app.value.as_str() {
            "bluesky" => {
                let target = Platform::AtProto.target(template);
                let pattern = target.pattern.clone();
                (Some(target), pattern)
            }
            "github" => borrowed("GitHub", None),
            "instagram" => borrowed("Instagram", None),
            "tiktok" => borrowed("TikTok", None),
            "youtube-brand" => borrowed("YouTube", None),
            "linkedin" => borrowed("LinkedIn", Some("^[A-Za-z0-9-]{3,100}$")),
            "raycast" | "youtube" => (Some(status()), None),
            "facebook" => (None, Some("^[A-Za-z0-9.]{5,}$".into())),
            "threads" => (None, Some("^[A-Za-z0-9._]{1,30}$".into())),
            "reddit" => (None, borrowed("Reddit", None).1),
            "x" => (None, borrowed("Twitter", None).1),
            _ => (None, None),
        }
    }
}

static KEPT: Mutex<Option<Arc<Catalog>>> = Mutex::const_new(None);

/// The catalog. Without `fetch` it may be empty: opening a profile does not need it.
pub async fn load(ctx: &ExtensionContext, fetch: bool) -> Result<Arc<Catalog>, Fault> {
    let mut kept = KEPT.lock().await;
    if let Some(catalog) = kept.as_ref() {
        return Ok(catalog.clone());
    }
    // A damaged file is replaced by a new download.
    let saved = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let catalog = match Catalog::read(&saved, saved["updated"] == true) {
        Some(catalog) => catalog,
        None if !fetch => return Ok(Arc::new(Catalog::new(vec![], "", false))),
        None => {
            let reply = kit::read(|| Request::get(FIRST).limit(4 * 1024 * 1024)).await.map_err(|why| Fault::titled("Site List Not Loaded", why))?;
            let list = kit::judge(reply, "The site list on GitHub")?;
            let catalog = Catalog::read(&list, false).ok_or_else(|| Fault::titled("Site List Not Loaded", "The list on GitHub cannot be read. Try again later."))?;
            save(ctx, &catalog).await?;
            catalog
        }
    };
    Ok(kept.insert(Arc::new(catalog)).clone())
}

async fn save(ctx: &ExtensionContext, catalog: &Catalog) -> Result<(), String> {
    let file = json!({"sites": catalog.sites, "probedAt": catalog.tested, "updated": catalog.updated});
    kit::change(ctx, STORE, move |store| {
        *store = file;
        Ok(())
    })
    .await
}

// ---- Update ----

fn strings(value: &Value) -> Vec<String> {
    let one = value.as_str().map(str::to_owned);
    one.into_iter().chain(kit::array(value).iter().filter_map(|item| item.as_str().map(str::to_owned))).collect()
}

/// A site as Sherlock describes it, if it can be asked here.
fn convert(name: &str, raw: &Value) -> Option<Site> {
    // The first two ask services for stolen data, and Bluesky is a default app.
    if name.starts_with('$') || ["HudsonRock", "BreachSta.rs Forum", "Bluesky"].contains(&name) {
        return None;
    }
    let filled = |text: &str| text.replace("{}", links::MARK);
    let signal = |kind: String| match kind.as_str() {
        "status_code" => Some(Signal::Status),
        "message" => Some(Signal::Message),
        "response_url" => Some(Signal::Redirect),
        _ => None,
    };
    let signals = strings(&raw["errorType"]).into_iter().map(signal).collect::<Option<Vec<_>>>().filter(|signals| !signals.is_empty())?;
    let codes = raw["errorCode"].as_array().cloned().unwrap_or_else(|| vec![raw["errorCode"].clone()]);
    let headers = raw["headers"].as_object().into_iter().flatten();
    let check = Check {
        signals,
        probe_url: raw["urlProbe"].as_str().map(filled),
        method: raw["request_method"].as_str().filter(|method| ["GET", "HEAD", "POST", "PUT"].contains(method)).map(str::to_owned),
        headers: headers.filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned()))).collect(),
        body: raw.get("request_payload").map(|body| filled(&body.to_string())),
        not_found_text: strings(&raw["errorMsg"]),
        not_found_body: None,
        not_found_status: codes.iter().filter_map(|code| code.as_u64()?.try_into().ok()).collect(),
    };
    let url = raw["url"].as_str()?;
    Some(Site {
        id: format!("catalog-{}", links::slug(name)),
        name: name.into(),
        url_template: url.contains("{}").then(|| filled(url)),
        homepage: raw["urlMain"].as_str().unwrap_or(url).into(),
        username_pattern: raw["regexCheck"].as_str().map(str::to_owned),
        known_username: raw["username_claimed"].as_str()?.into(),
        nsfw: raw["isNSFW"] == true,
        platform: None,
        handle_domain: None,
        check,
        reliability: Grade::Unverified,
    })
}

/// From the answers for a name that exists and for one that does not.
fn grade(known: Status, nobody: Status) -> Grade {
    match (known, nobody) {
        (Status::Found, Status::NotFound) => Grade::Works,
        (Status::NotFound, _) | (_, Status::Found) => Grade::Unreliable,
        _ => Grade::Unverified,
    }
}

/// Only sites with such an address are asked which software they run.
fn may_have_platform(template: &str) -> bool {
    let path = template.trim_end_matches('/');
    let path = path.strip_suffix("/summary").unwrap_or(path);
    path.ends_with("/@{profile}") || path.ends_with("/u/{profile}") || template.starts_with("https://gitlab.")
}

async fn tested(mut site: Site) -> Site {
    // Names that nobody has; the second is for sites that allow only letters.
    const NOBODY: [&str; 2] = ["zq7xk2vplm9wq3t", "zqxkvplmwq"];
    if let Some(template) = site.url_template.as_deref().filter(|template| site.platform.is_none() && may_have_platform(template)) {
        site.platform = detect(template).await.unwrap_or_default();
    }
    if let Some(target) = site.target(None) {
        let nobody = NOBODY.into_iter().find(|name| check::fits(target.pattern.as_deref(), name)).unwrap_or(NOBODY[0]);
        let (known, nobody) = tokio::join!(check::ask(&target, &site.known_username, Log::default()), check::ask(&target, nobody, Log::default()));
        site.reliability = grade(known, nobody);
    }
    site
}

/// Downloads the current list and tests every site. Answers in a sentence.
pub async fn update(ctx: &ExtensionContext, progress: Arc<dyn Fn(usize, usize) + Send + Sync>) -> Result<String, Fault> {
    let api = "https://api.github.com/repos/sherlock-project/sherlock/commits/HEAD";
    let get = |url: String| async move {
        let reply = kit::read(|| Request::get(url.clone()).header("Accept", "application/json").limit(8 * 1024 * 1024)).await?;
        kit::judge(reply, "GitHub")
    };
    let head = get(api.into()).await?;
    let commit = Some(text(&head, "sha")).filter(|sha| !sha.is_empty() && sha.bytes().all(|b| b.is_ascii_hexdigit())).ok_or("GitHub sent an answer without a version.")?;
    let raw = get(format!("https://raw.githubusercontent.com/sherlock-project/sherlock/{commit}/sherlock_project/resources/data.json")).await?;
    let listed: Vec<Site> = raw.as_object().into_iter().flatten().filter_map(|(name, raw)| convert(name, raw)).collect();
    if listed.is_empty() {
        return Err(Fault::titled("Catalog Not Updated", "The list of the Sherlock project cannot be read. Try again later."));
    }
    let total = listed.len();
    let done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let test = |site| {
        let (done, progress) = (done.clone(), progress.clone());
        async move {
            let site = tested(site).await;
            progress(done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1, total);
            site
        }
    };
    let sites = kit::fan_out(listed, 16, test).await;
    // Some do not answer only because so many were asked at once.
    let (again, mut sites): (Vec<Site>, Vec<Site>) = sites.into_iter().partition(|site| site.reliability == Grade::Unverified);
    sites.extend(kit::fan_out(again, 2, tested).await);

    let before = load(ctx, false).await?;
    let fresh = sites.iter().filter(|site| before.site(&site.id).is_none()).count();
    let works = sites.iter().filter(|site| site.reliability == Grade::Works).count();
    let catalog = Catalog::new(sites, &chrono::Utc::now().format("%Y-%m-%d").to_string(), true);
    save(ctx, &catalog).await?;
    *KEPT.lock().await = Some(Arc::new(catalog));
    let fresh = if fresh > 0 { format!(", {fresh} new") } else { String::new() };
    Ok(format!("{}, {works} searchable{fresh}", kit::count(total, "site")))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn sample() -> Catalog {
        let site = |id: &str, name: &str, template: &str, grade: &str| {
            json!({"id": id, "name": name, "urlTemplate": template, "homepage": "https://a.example", "knownUsername": "blue", "nsfw": name == "Adult",
                "usernamePattern": "^[a-z-]+$", "check": {"signals": ["status"]}, "reliability": grade})
        };
        let sites = json!([
            site("catalog-github", "GitHub", "https://github.com/{profile}", "works"),
            site("catalog-twitter", "Twitter", "https://x.com/{profile}", "works"),
            site("catalog-dev-community", "DEV Community", "https://dev.to/{profile}", "works"),
            site("catalog-adult", "Adult", "https://adult.example/{profile}", "works"),
            site("catalog-liar", "Liar", "https://liar.example/{profile}", "unreliable"),
            site("catalog-shy", "Shy", "https://shy.example/{profile}", "unverified"),
            {"id": "catalog-discord", "name": "Discord", "homepage": "https://discord.com", "knownUsername": "blue", "nsfw": false, "reliability": "works",
                "check": {"signals": ["message"], "probeUrl": "https://discord.com/api", "method": "POST", "body": "{\"username\":\"{profile}\"}"}},
        ]);
        Catalog::read(&json!({"probedAt": "2026-01-02", "sites": sites}), false).unwrap()
    }

    #[test]
    fn damaged_lists_are_refused() {
        assert_eq!((sample().sites.len(), sample().tested.as_str()), (8, "2026-01-02"));
        for bad in [json!({}), json!({"sites": []}), json!({"sites": [{"id": "a"}, 5]}), json!({"sites": {"a": 1}})] {
            assert!(Catalog::read(&bad, false).is_none(), "{bad}");
        }
    }

    #[test]
    fn apps_find_their_check() {
        let catalog = sample();
        let app = |value: &str, template: &str, platform| App { value: value.into(), url_template: template.into(), platform, ..App::default() };
        let (target, pattern) = catalog.check(&app("github", "https://github.com/{profile}", None));
        assert_eq!((target.is_some(), pattern.as_deref()), (true, Some("^[a-z-]+$")));
        assert_eq!(catalog.check(&app("x", "https://x.com/{profile}", None)), (None, Some("^[a-z-]+$".into())));
        // By address, although the id is another one.
        assert!(catalog.check(&app("mine", "http://www.dev.to/{profile}/", None)).0.is_some());
        assert!(catalog.check(&app("catalog-shy", "https://other.example/{profile}", None)).0.is_none());
        assert!(catalog.check(&app("catalog-liar", "https://liar.example/{profile}", Some(Platform::Mastodon))).0.is_none());
        let (target, _) = catalog.check(&app("s", "https://social.example/@{profile}", Some(Platform::Mastodon)));
        assert_eq!(target.unwrap().check.probe_url.as_deref(), Some("https://social.example/api/v1/accounts/lookup?acct={profile}"));
    }

    #[test]
    fn descriptions_are_converted() {
        let raw = json!({"url": "https://a.example/{}", "urlMain": "https://a.example", "errorType": ["message", "status_code"], "errorMsg": "Nobody", "errorCode": 202,
            "regexCheck": "^.{,5}$", "username_claimed": "blue", "isNSFW": true, "request_payload": {"q": "{}"}, "headers": {"X-A": "1", "B": 2}, "request_method": "PATCH"});
        let site = convert("A. Example!", &raw).unwrap();
        assert_eq!((site.id.as_str(), site.url_template.as_deref(), site.nsfw), ("catalog-a-example", Some("https://a.example/{profile}"), true));
        assert_eq!((site.check.body.as_deref(), site.check.method, site.check.headers.len()), (Some("{\"q\":\"{profile}\"}"), None, 1));
        assert_eq!((site.check.not_found_status, site.check.not_found_text), (vec![202], vec!["Nobody".to_owned()]));
        for (name, change) in [("$schema", json!({})), ("Bluesky", json!({})), ("A", json!({"errorType": "new"})), ("A", json!({"url": 5}))] {
            let mut raw = raw.clone();
            raw.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            assert!(convert(name, &raw).is_none(), "{name} {change}");
        }
    }

    #[test]
    fn grades_need_both_answers() {
        use Status::*;
        let cases = [(Found, NotFound, Grade::Works), (NotFound, NotFound, Grade::Unreliable), (Found, Found, Grade::Unreliable)];
        for (known, nobody, expected) in cases.into_iter().chain([(Found, Blocked, Grade::Unverified), (Error, NotFound, Grade::Unverified), (Blocked, Found, Grade::Unreliable)]) {
            assert_eq!(grade(known, nobody), expected, "{known:?} {nobody:?}");
        }
        assert!(may_have_platform("https://a.example/@{profile}/") && may_have_platform("https://a.example/u/{profile}/summary"));
        assert!(!may_have_platform("https://a.example/{profile}"));
    }
}
