//! The YAML file with which apps, their visibility and the history move between computers.
use super::{
    apps::{self, App, Data, Visit, MOST, SEARCH},
    catalog::{Catalog, Platform},
    links,
};
use crate::kit::{self, count};
use serde::Serialize;
use serde_yaml::Value;
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct File<'a> {
    version: &'static str,
    usage_history: Vec<Visit>,
    visible: BTreeMap<String, bool>,
    custom_apps: Vec<Exported<'a>>,
}

#[derive(Serialize)]
struct Exported<'a> {
    #[serde(flatten)]
    app: &'a App,
    visible: bool,
}

pub fn text_of(data: &Data) -> Result<String, String> {
    let mut history = data.history.clone();
    apps::newest_first(&mut history);
    let defaults = data.apps().into_iter().filter(|app| apps::is_default(&app.value));
    let file = File {
        version: "1.0",
        usage_history: history,
        visible: defaults.map(|app| (app.value.clone(), data.is_shown(&app.value))).collect(),
        custom_apps: data.custom.iter().map(|app| Exported { app, visible: data.is_shown(&app.value) }).collect(),
    };
    serde_yaml::to_string(&file).map_err(|_| "The settings could not be written as YAML".into())
}

fn home() -> Option<PathBuf> {
    #[cfg(feature = "fixture-network")]
    return std::env::var_os("TEZBAR_PORT_FIXTURE_HOME").map(PathBuf::from);
    #[cfg(not(feature = "fixture-network"))]
    dirs::home_dir()
}

/// The export folder of the settings; `~` is the home folder.
fn folder(setting: &str, home: Option<PathBuf>) -> Result<PathBuf, String> {
    let setting = if setting.trim().is_empty() { "~/Downloads" } else { setting.trim() };
    let path = match setting.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\'])) {
        Some(rest) => home.ok_or("The home folder was not found. Set an Export Directory in the extension settings.")?.join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(setting),
    };
    if path.is_absolute() { Ok(path) } else { Err("The Export Directory in the extension settings has to be a full path".into()) }
}

/// Writes a new file and never replaces one: the next free name gets a number.
pub fn save(setting: &str, content: &str) -> Result<PathBuf, String> {
    let folder = folder(setting, home())?;
    std::fs::create_dir_all(&folder).map_err(|error| format!("The export folder cannot be created: {error}"))?;
    let base = format!("at-profile-settings-{}", chrono::Utc::now().format("%Y-%m-%d"));
    for number in 1..1000 {
        let name = if number == 1 { format!("{base}.yaml") } else { format!("{base} {number}.yaml") };
        let path = folder.join(name);
        match std::fs::File::create_new(&path) {
            Ok(mut file) => {
                file.write_all(content.as_bytes()).map_err(|error| format!("The file could not be written: {error}"))?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("The file could not be created: {error}")),
        }
    }
    Err("The export folder already holds too many exports of today".into())
}

pub fn is_yaml(path: &Path) -> bool {
    path.extension().and_then(|end| end.to_str()).is_some_and(|end| end.eq_ignore_ascii_case("yaml") || end.eq_ignore_ascii_case("yml"))
}

pub fn read(path: &Path) -> Result<String, String> {
    const LARGEST: u64 = 5_000_000;
    let file = std::fs::File::open(path).map_err(|error| format!("The file cannot be opened: {error}"))?;
    let mut content = String::new();
    file.take(LARGEST + 1).read_to_string(&mut content).map_err(|_| "This is not a text file")?;
    if content.len() as u64 > LARGEST { Err("The file is too large for an export of @ Profile".into()) } else { Ok(content) }
}

#[derive(Default, Debug, PartialEq)]
pub struct Summary {
    added: usize,
    present: usize,
    pub failed: usize,
    visits_added: usize,
    visits_updated: usize,
    visits_skipped: usize,
    visits_too_old: usize,
    shown: usize,
    hidden: usize,
    other_version: bool,
    pub first_problem: String,
}

impl Summary {
    /// "1 app added (2 already set up) · 19 profiles added to History"
    pub fn line(&self) -> String {
        let some = |number: usize, words: String| (number > 0).then_some(words);
        let mut apps = if self.added == 0 { "No apps added".into() } else { format!("{} added", count(self.added, "app")) };
        apps += &some(self.present, format!(" ({} already set up)", self.present)).unwrap_or_default();
        apps += &some(self.failed, format!(", {} rejected", self.failed)).unwrap_or_default();
        let visible = [some(self.hidden, format!("{} hidden", count(self.hidden, "app"))), some(self.shown, format!("{} shown", count(self.shown, "app")))];
        let changes = [
            some(self.visits_added, format!("{} added to History", count(self.visits_added, "profile"))),
            some(self.visits_updated, format!("{} updated in History", count(self.visits_updated, "profile"))),
        ];
        let mut history = changes.into_iter().flatten().collect::<Vec<_>>().join(", ");
        if history.is_empty() {
            history = "History unchanged".into();
        }
        let left = [some(self.visits_skipped, format!("{} skipped", self.visits_skipped)), some(self.visits_too_old, format!("{} older than the {MOST} kept", self.visits_too_old))];
        let left = left.into_iter().flatten().collect::<Vec<_>>().join(", ");
        if !left.is_empty() {
            history = format!("{history} ({left})");
        }
        let newer = if self.other_version { "From another version: some settings may be missing".to_owned() } else { String::new() };
        let parts = [apps, visible.into_iter().flatten().collect::<Vec<_>>().join(", "), history, newer];
        parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
    }

    fn reject(&mut self, problem: String) {
        self.failed += 1;
        if self.first_problem.is_empty() {
            self.first_problem = problem;
        }
    }
}

/// YAML reads a name such as 12345 as a number.
fn words(value: &Value, key: &str) -> String {
    match &value[key] {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

fn whole(value: &Value) -> Option<i64> {
    // Whole numbers up to 2^53 are exact in both forms.
    value.as_i64().or_else(|| value.as_f64().filter(|n| n.is_finite() && n.abs() < 9e15).map(|n| n as i64))
}

/// Merges a file into what is there: apps first, because the history refers to them.
pub fn merge(content: &str, data: &mut Data, catalog: &Catalog) -> Result<Summary, String> {
    let file: Value = serde_yaml::from_str(content).map_err(|_| "This file is not valid YAML")?;
    if words(&file, "version").is_empty() {
        return Err("This file is not an export of @ Profile".into());
    }
    let mut summary = Summary { other_version: !["1", "1.0"].contains(&words(&file, "version").as_str()), ..Summary::default() };

    // The id of an app in the file and the id it has here.
    let mut ids: BTreeMap<String, String> = BTreeMap::new();
    let mut visibility: BTreeMap<String, bool> = BTreeMap::new();
    for row in file["customApps"].as_sequence().into_iter().flatten() {
        let (name, template, id) = (words(row, "name"), words(row, "urlTemplate"), words(row, "value"));
        if name.is_empty() || template.is_empty() {
            summary.reject(format!("\"{}\" needs a name and a URL template", if name.is_empty() { "An app without a name" } else { &name }));
            continue;
        }
        let here = match data.same_site(&template, "") {
            Some(app) => {
                summary.present += 1;
                app.value
            }
            None => {
                // A catalog site comes back under its own id, so its history stays with it.
                let own = |site: &&super::catalog::Site| site.url_template.as_deref().map(links::comparable) == Some(links::comparable(&template));
                let app = App {
                    value: catalog.site(&id).filter(own).map(|site| site.id.clone()).unwrap_or_default(),
                    platform: Platform::named(&words(row, "platform")),
                    nsfw: row["nsfw"].as_bool() == Some(true),
                    handle_domain: Some(words(row, "handleDomain")).filter(|domain| links::is_domain(domain)),
                    url_template: template,
                    name,
                };
                let name = app.name.clone();
                match data.add(app) {
                    Ok(app) => {
                        summary.added += 1;
                        app.value
                    }
                    Err(problem) => {
                        summary.reject(format!("\"{name}\": {problem}"));
                        continue;
                    }
                }
            }
        };
        if !apps::is_default(&here) {
            // Older exports called it "enabled".
            visibility.insert(here.clone(), row["visible"].as_bool().or(row["enabled"].as_bool()).unwrap_or(true));
        }
        if !id.is_empty() {
            ids.insert(id, here);
        }
    }

    for (key, shown) in file["visible"].as_mapping().into_iter().flatten() {
        let (Some(key), Some(shown)) = (key.as_str(), shown.as_bool()) else { continue };
        let here = ids.get(key).map_or(key, String::as_str);
        if here == key || !apps::is_default(here) {
            visibility.insert(here.into(), shown);
        }
    }
    for (id, shown) in visibility {
        if data.is_shown(&id) != shown {
            *(if shown { &mut summary.shown } else { &mut summary.hidden }) += 1;
        }
        data.shown.insert(id, shown);
    }

    if let Some(rows) = file["usageHistory"].as_sequence() {
        merge_history(rows, &ids, data, catalog, &mut summary);
    }
    Ok(summary)
}

fn visit(row: &Value, ids: &BTreeMap<String, String>, apps: &BTreeMap<String, App>, catalog: &Catalog) -> Option<Visit> {
    let (profile, app, name) = (words(row, "profile"), words(row, "app"), words(row, "appName"));
    let timestamp = whole(&row["timestamp"]).filter(|time| *time > 0)?;
    if profile.is_empty() || app.is_empty() || name.is_empty() {
        return None;
    }
    let here = ids.get(&app).unwrap_or(&app).clone();
    let site = catalog.site(&here);
    let (known, domain) = match (apps.get(&here), site) {
        _ if here == SEARCH => ("Find Profile", None),
        (Some(app), _) => (app.name.as_str(), app.handle_domain.as_deref()),
        (None, Some(site)) => (site.name.as_str(), site.handle_domain.as_deref()),
        (None, None) => return None,
    };
    let count = whole(&row["count"]).and_then(|count| u64::try_from(count).ok()).unwrap_or(1).max(1);
    let app_name = if here == app { name } else { known.to_owned() };
    Some(Visit { profile: links::complete(domain, &profile), app_name, app: here, timestamp, count })
}

fn merge_history(rows: &[Value], ids: &BTreeMap<String, String>, data: &mut Data, catalog: &Catalog, summary: &mut Summary) {
    let apps: BTreeMap<String, App> = data.apps().into_iter().map(|app| (app.value.clone(), app)).collect();
    let stored: BTreeMap<String, Visit> = data.history.iter().map(|visit| (visit.key(), visit.clone())).collect();
    let mut found: BTreeMap<String, Visit> = BTreeMap::new();
    for row in rows {
        let Some(mut visit) = visit(row, ids, &apps, catalog) else {
            summary.visits_skipped += 1;
            continue;
        };
        // Twice in the file: the later visit with the larger count.
        if let Some(other) = found.remove(&visit.key()) {
            let most = visit.count.max(other.count);
            visit = Visit { count: most, ..if other.timestamp >= visit.timestamp { other } else { visit } };
        }
        found.insert(visit.key(), visit);
    }
    let mut merged = stored.clone();
    for (key, visit) in &found {
        let before = stored.get(key).map_or(0, |visit| visit.count);
        merged.insert(key.clone(), Visit { count: visit.count.max(before), ..visit.clone() });
    }
    let mut kept: Vec<Visit> = merged.into_values().collect();
    apps::newest_first(&mut kept);
    kept.truncate(MOST);
    // Counted against what is really kept.
    for key in found.keys() {
        match (stored.get(key), kept.iter().find(|visit| visit.key() == *key)) {
            (None, Some(_)) => summary.visits_added += 1,
            (None, None) => summary.visits_too_old += 1,
            (Some(before), Some(after)) if before.timestamp != after.timestamp || before.count != after.count || before.profile != after.profile => summary.visits_updated += 1,
            _ => {}
        }
    }
    data.history = kept;
}

/// A path as people read it.
pub fn shown(path: &Path) -> String {
    match home().and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
}

/// Exports to the folder of the settings and answers with the path.
pub async fn export(ctx: &tezbar_extension_sdk::ExtensionContext, preferences: &serde_json::Value) -> Result<PathBuf, String> {
    let content = text_of(&apps::data(ctx).await?)?;
    let setting = kit::text(preferences, "exportDirectory").to_owned();
    kit::blocking(move || save(&setting, &content)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        super::super::catalog::tests::sample()
    }

    #[test]
    fn an_export_comes_back_complete() {
        let mut data = Data::default();
        let app = App { name: "Моя: сеть".into(), url_template: "https://social.example/@{profile}".into(), platform: Some(Platform::Mastodon), nsfw: true, ..App::default() };
        let id = data.add(app).unwrap().value;
        data.shown.extend([(id.clone(), false), ("x".to_owned(), false)]);
        data.record("12345", &id, "Моя: сеть", 1_700_000_000_123);
        data.record("🎉", SEARCH, "Find Profile", 1_700_000_000_124);
        let file = text_of(&data).unwrap();
        let mut other = Data::default();
        let summary = merge(&file, &mut other, &catalog()).unwrap();
        assert_eq!((&other.custom, &other.history), (&data.custom, &data.history));
        assert!(!other.is_shown(&id) && !other.is_shown("x") && other.is_shown("github"));
        assert_eq!(summary.line(), "1 app added · 2 apps hidden · 2 profiles added to History");
        let again = merge(&file, &mut other, &catalog()).unwrap();
        assert_eq!(again.line(), "No apps added (1 already set up) · History unchanged");
    }

    #[test]
    fn other_files_are_refused() {
        for bad in ["", "- 1", "a: b", "version: ''", "{", "a: &a [*a, *a]"] {
            assert!(merge(bad, &mut Data::default(), &catalog()).is_err(), "{bad}");
        }
    }

    #[test]
    fn incomplete_rows_are_counted_and_skipped() {
        let file = "version: 2\ncustomApps:\n  - 5\n  - {name: A, urlTemplate: 'https://a.example/'}\n  - {name: Dev, urlTemplate: 'https://dev.to/{profile}', value: catalog-dev-community, enabled: false}\n  - {name: Tweets, urlTemplate: 'https://www.x.com/{profile}', value: tweets}\n\
            visible: {github: false, tweets: false, reddit: maybe}\nusageHistory:\n  - {profile: 12345, app: tweets, appName: T, timestamp: 5, count: 3}\n  - {profile: '12345', app: x, appName: X, timestamp: 4, count: 9}\n\
            \x20 - {profile: a, app: gone, appName: G, timestamp: 5}\n  - {profile: a, app: x, appName: X, timestamp: .inf}\n  - {profile: anna, app: bluesky, appName: Bluesky, timestamp: 7, count: -2}\n";
        let mut data = Data::default();
        let summary = merge(file, &mut data, &catalog()).unwrap();
        assert_eq!((summary.added, summary.present, summary.failed, summary.hidden), (1, 1, 2, 2));
        assert_eq!((summary.visits_added, summary.visits_skipped, summary.other_version), (2, 2, true));
        assert_eq!(data.custom[0].value, "catalog-dev-community");
        assert!(!data.is_shown("catalog-dev-community") && data.is_shown("x") && !data.is_shown("github"));
        let seen: Vec<_> = data.history.iter().map(|visit| (visit.profile.as_str(), visit.app.as_str(), visit.count)).collect();
        assert_eq!(seen, [("anna.bsky.social", "bluesky", 1), ("12345", "x", 9)]);
        assert!(summary.first_problem.contains("needs a name"), "{}", summary.first_problem);
    }

    #[test]
    fn exports_never_replace_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let setting = folder.path().join("neu ü").display().to_string();
        let (first, second) = (save(&setting, "a").unwrap(), save(&setting, "b").unwrap());
        assert_eq!((std::fs::read_to_string(&first).unwrap(), std::fs::read_to_string(&second).unwrap()), ("a".into(), "b".into()));
        assert!(second.to_string_lossy().ends_with(" 2.yaml") && is_yaml(&second) && !is_yaml(Path::new("a.txt")));
        assert_eq!(super::folder("~/x", Some(folder.path().into())), Ok(folder.path().join("x")));
        assert_eq!(super::folder(" ", Some(folder.path().into())), Ok(folder.path().join("Downloads")));
        assert!(super::folder("x", None).is_err() && super::folder("~", None).is_err());
    }
}
