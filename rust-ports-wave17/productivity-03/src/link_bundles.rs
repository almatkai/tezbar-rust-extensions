//! Link Bundles: groups of links that open together, in Chrome or in the default browser.
use crate::{
    launch, places,
    shared::{self, blocking, change_list, checked, choice, confirm, entered, field, form, list, preference, row, say, step, Step},
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "bundles";
const LIST: &str = "items";
const MOST_LINKS: usize = 50;
/// The defaults of the settings, which only fit macOS.
const MAC_APPS: &str = "/Applications";
const MAC_PROFILES: &str = "~/Library/Application Support/Google/Chrome";

// ---- Chrome ----

/// The folder from the settings, or nothing when it is empty or the default of the other system.
fn own_folder(payload: &Value, name: &str, mac: &str) -> Option<PathBuf> {
    let raw = preference(payload, name);
    let foreign = cfg!(windows) && raw.trim_end_matches('/') == mac;
    (!raw.is_empty() && !foreign).then(|| shared::expand_home(&raw))
}

#[cfg(windows)]
fn chrome(folder: Option<PathBuf>) -> Option<PathBuf> {
    let candidates = match folder {
        Some(folder) => ["chrome.exe", "Application/chrome.exe", "Google/Chrome/Application/chrome.exe"].map(|end| folder.join(end)).to_vec(),
        None => places::programs().into_iter().map(|folder| folder.join("Google/Chrome/Application/chrome.exe")).collect(),
    };
    candidates.into_iter().find(|path| path.is_file())
}

#[cfg(not(windows))]
fn chrome(folder: Option<PathBuf>) -> Option<PathBuf> {
    let app = folder.unwrap_or_else(|| MAC_APPS.into()).join("Google Chrome.app");
    app.is_dir().then_some(app)
}

fn profiles_folder(payload: &Value) -> Option<PathBuf> {
    own_folder(payload, "chromeProfilesDirectory", MAC_PROFILES).or_else(|| {
        #[cfg(windows)]
        return Some(places::local()?.join("Google/Chrome/User Data"));
        #[cfg(not(windows))]
        return Some(places::settings()?.join("Google/Chrome"));
    })
}

/// Folder name and shown name of each profile, from Chrome's file "Local State".
fn read_profiles(state: &Value) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = state["profile"]["info_cache"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(folder, _)| usable_profile(folder))
        .map(|(folder, about)| {
            let name = shared::show(&about["name"]);
            (folder.clone(), if name.is_empty() { folder.clone() } else { name })
        })
        .collect();
    found.sort_by_key(|(folder, name)| (folder != "Default", name.to_lowercase()));
    if found.is_empty() {
        found.push(("Default".into(), "Default Profile".into()));
    }
    found
}

/// Chrome names its folders "Default" and "Profile 3". Anything that looks like a path is refused.
fn usable_profile(folder: &str) -> bool {
    !folder.is_empty() && folder.len() <= 100 && !folder.contains(['/', '\\', '"', '\0']) && !folder.starts_with('.')
}

async fn profiles(payload: &Value) -> Vec<(String, String)> {
    let folder = profiles_folder(payload);
    let read = blocking(move || {
        let bytes = folder.and_then(|folder| std::fs::read(folder.join("Local State")).ok()).unwrap_or_default();
        Ok(read_profiles(&serde_json::from_slice(&bytes).unwrap_or(Value::Null)))
    });
    read.await.unwrap_or_else(|_| read_profiles(&Value::Null))
}

fn chrome_arguments(bundle: &Value, profiles: &[(String, String)]) -> Vec<String> {
    let mut out = vec![];
    if bundle["openInNewWindow"] == true {
        out.push("--new-window".to_owned());
    }
    if bundle["openInIncognitoWindow"] == true {
        out.push("--incognito".into());
    } else {
        // A profile that was deleted meanwhile must not be created again.
        let wanted = ui::text(bundle, "chromeProfileDirectory");
        let known = profiles.iter().any(|(folder, _)| folder == wanted);
        out.push(format!("--profile-directory={}", if known { wanted } else { "Default" }));
    }
    out.extend(links_of(bundle));
    out
}

// ---- Bundles ----

fn links_of(bundle: &Value) -> Vec<String> {
    list(&bundle["links"]).iter().filter_map(|link| web::safe_link(link.as_str()?)).take(MOST_LINKS).collect()
}

/// One link per line. `example.com/a` is completed to an address.
fn read_links(raw: &str) -> Result<Vec<String>, String> {
    let mut links = vec![];
    for line in raw.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let full = if line.contains("://") || !line.contains('.') { line.to_owned() } else { format!("https://{line}") };
        let link = web::safe_link(&full).ok_or_else(|| format!("\"{}\" is not a web address", shared::clip(line, 60)))?;
        if !links.contains(&link) {
            links.push(link);
        }
    }
    match links.len() {
        0 => Err("Enter at least one link".into()),
        n if n > MOST_LINKS => Err(format!("A bundle can hold {MOST_LINKS} links")),
        _ => Ok(links),
    }
}

/// How well the letters of the search occur in this order in a text, from 0 to about 2.
fn score(needle: &str, text: &str) -> f64 {
    let squeeze = |text: &str| text.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect::<Vec<char>>();
    let (needle, hay) = (squeeze(needle), squeeze(text));
    if needle.is_empty() {
        return 1.0;
    }
    if hay.windows(needle.len()).any(|part| part == needle) {
        let bonus = if hay.starts_with(&needle) { 0.5 } else { 0.0 };
        return 1.0 + bonus + needle.len() as f64 / (2 * hay.len()) as f64;
    }
    let (mut found, mut runs, mut before) = (0, 0, false);
    for c in &hay {
        let hit = needle.get(found) == Some(c);
        found += usize::from(hit);
        runs += usize::from(hit && before);
        before = hit;
    }
    if found < needle.len() {
        return 0.0;
    }
    (needle.len() + runs) as f64 / (2 * hay.len()) as f64
}

/// The bundles that fit the search, best first; all of them by title without a search.
fn search(bundles: &[Value], query: &str) -> Vec<Value> {
    let mut ranked: Vec<(f64, &Value)> = bundles
        .iter()
        .map(|bundle| (score(query, ui::text(bundle, "title")) * 1.5).max(score(query, ui::text(bundle, "description"))))
        .zip(bundles)
        .filter(|(score, _)| *score > 0.15)
        .collect();
    ranked.sort_by(|(a, x), (b, y)| {
        let titles = || ui::text(x, "title").to_lowercase().cmp(&ui::text(y, "title").to_lowercase());
        b.total_cmp(a).then_with(titles)
    });
    ranked.into_iter().map(|(_, bundle)| bundle.clone()).collect()
}

fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|_| "The system's random source is not available")?;
    Ok(format!("{:016x}", u64::from_le_bytes(bytes)))
}

fn read_form(payload: &Value) -> Result<Value, String> {
    let title = ui::clean_line(&entered(payload, "title"), 200);
    if title.is_empty() {
        return Err("Enter a title for the bundle".into());
    }
    let on = |name: &str| payload["formValues"][name] == true;
    let profile = entered(payload, "chromeProfile");
    Ok(json!({
        "title": title,
        "description": ui::clean_line(&entered(payload, "description"), 500),
        "links": read_links(&entered(payload, "links"))?,
        "chromeProfileDirectory": if usable_profile(&profile) { profile } else { "Default".into() },
        "openInNewWindow": on("newWindow"),
        "openInIncognitoWindow": on("incognito"),
        "openInDefaultBrowser": on("openInDefaultBrowser"),
    }))
}

/// Adds the bundle, or replaces the one with `id`. Two bundles never have the same title.
fn store(bundles: &mut Vec<Value>, mut bundle: Value, id: &str, fresh: &str) -> Result<(), String> {
    let title = ui::text(&bundle, "title").to_lowercase();
    if bundles.iter().any(|other| other["id"] != id && ui::text(other, "title").to_lowercase() == title) {
        return Err("There is already a bundle with this title".into());
    }
    let place = bundles.iter().position(|other| !id.is_empty() && other["id"] == id);
    if let Some(fields) = bundle.as_object_mut() {
        fields.insert("id".into(), json!(if place.is_some() { id } else { fresh }));
    }
    match place.and_then(|place| bundles.get_mut(place)) {
        Some(old) => *old = bundle,
        None => bundles.push(bundle),
    }
    Ok(())
}

async fn open(ctx: &ExtensionContext, payload: &Value, bundle: &Value) -> Result<String, String> {
    let links = links_of(bundle);
    if links.is_empty() {
        return Err("This bundle has no links".into());
    }
    let title = ui::text(bundle, "title");
    if bundle["openInDefaultBrowser"] == true {
        for (done, link) in links.iter().enumerate() {
            if ui::open_url(ctx, link).await.is_err() {
                return Err(format!("Opened {done} of {} links. The browser did not accept the next one.", links.len()));
            }
        }
        return Ok(format!("Opened {title} in your browser"));
    }
    let folder = own_folder(payload, "chromeApplicationDirectory", MAC_APPS);
    let program = blocking(move || Ok(chrome(folder))).await?;
    let program = program.ok_or("Google Chrome was not found. Choose its folder in the extension settings, or let the bundle open in the default browser.")?;
    let profiles = profiles(payload).await;
    launch::start(Path::new(&program), chrome_arguments(bundle, &profiles)).await?;
    Ok(format!("Opened {title} in Chrome"))
}

// ---- Screens ----

fn bundle_row(view: &mut ui::View, bundle: &Value, profiles: &[(String, String)]) -> Value {
    let id = ui::text(bundle, "id");
    let mut actions = vec![
        view.action("Open Bundle", "open-bundle", id),
        view.action("Edit Bundle", "push", json!({"screen": "form", "id": id})),
        view.action("Delete Bundle", "delete", id),
    ];
    shared::danger(view);
    actions.push(view.action("Create Bundle", "push", json!({"screen": "form", "id": ""})));
    actions.push(view.action("Open Settings", "settings", Value::Null));
    let folder = ui::text(bundle, "chromeProfileDirectory");
    let place = if bundle["openInDefaultBrowser"] == true {
        "Default browser"
    } else if bundle["openInIncognitoWindow"] == true {
        "Incognito"
    } else {
        profiles.iter().find(|(known, _)| known == folder).map_or("Default Profile", |(_, name)| name.as_str())
    };
    let links = shared::count(links_of(bundle).len(), "link");
    row(id, ui::text(bundle, "title"), ui::text(bundle, "description"), "raycast-link-16", &[place.into(), links], &actions)
}

fn list_view(state: &mut Value, bundles: &[Value], profiles: &[(String, String)]) -> Value {
    let mut view = ui::View::default();
    let query = shared::query(state);
    let found = search(bundles, &query);
    if found.is_empty() {
        let actions = [view.action("Create Bundle", "push", json!({"screen": "form", "id": ""}))];
        let (title, text) = if bundles.is_empty() {
            ("No Bundles Yet", "Create a bundle to open several links at once.")
        } else {
            ("No Matching Bundles", "Try another word from the title or the description.")
        };
        return shared::notice(state, view, title, text, &actions, None);
    }
    let rows = found.iter().take(200).map(|bundle| bundle_row(&mut view, bundle, profiles)).collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search bundles"}), rows);
    shared::finish(state, view, "Search Link Bundles", root)
}

fn form_view(state: &mut Value, payload: &Value, bundle: Option<&Value>, profiles: &[(String, String)]) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.submit("Save Bundle", "save", bundle.map_or("", |bundle| ui::text(bundle, "id"))),
        view.action("Open Settings", "settings", Value::Null),
    ];
    let text = |name: &str| bundle.map_or("", |bundle| ui::text(bundle, name));
    let on = |name: &str, default: &str| bundle.map_or_else(|| checked(payload, default), |bundle| bundle[name] == true);
    let checkbox = |id: &str, label: &str, value: bool| {
        ui::node("Form.Checkbox", json!({"id": id, "title": "", "label": label, "defaultValue": value}), vec![])
    };
    let mut options: Vec<(&str, &str)> = profiles.iter().map(|(folder, name)| (folder.as_str(), name.as_str())).collect();
    let mut profile = text("chromeProfileDirectory");
    if !options.iter().any(|(folder, _)| *folder == profile) {
        profile = options.first().map_or("Default", |(folder, _)| folder);
    }
    options.truncate(100);
    let fields = vec![
        field("TextField", "title", "Title", text("title"), "Morning reading"),
        field("TextField", "description", "Description", text("description"), "Optional"),
        field("TextArea", "links", "Links", &bundle.map(links_of).unwrap_or_default().join("\n"), "One address per line"),
        ui::node("Form.Separator", json!({}), vec![]),
        checkbox("openInDefaultBrowser", "Open in Default Browser", on("openInDefaultBrowser", "defaultOpenInDefaultBrowser")),
        shared::remark("", "The settings below are for Google Chrome."),
        checkbox("newWindow", "Open in New Window", on("openInNewWindow", "defaultNewWindow")),
        checkbox("incognito", "Open in Incognito Window", on("openInIncognitoWindow", "defaultIncognitoWindow")),
        choice("chromeProfile", "Chrome Profile", profile, &options),
    ];
    let title = if bundle.is_some() { "Edit Link Bundle" } else { "Create Link Bundle" };
    shared::finish(state, view, title, form(&actions, fields))
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let saved = sdk::read_store(ctx, STORE).await?;
    let bundles = list(&saved[LIST]);
    let profiles = profiles(payload).await;
    let screen = shared::top(state);
    if screen["screen"] != "form" {
        return Ok(list_view(state, bundles, &profiles));
    }
    let bundle = bundles.iter().find(|bundle| screen["id"] != "" && bundle["id"] == screen["id"]);
    Ok(form_view(state, payload, bundle, &profiles))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let listing = json!({"screen": "list", "q": ""});
    let root = if command == "create-link-bundle" { json!({"screen": "form", "id": ""}) } else { listing.clone() };
    let (verb, data) = match step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { .. } => return show(ctx, payload, state).await,
        Step::Verb(verb, data) => (verb, data),
    };
    let id = data.as_str().unwrap_or_default().to_owned();
    match verb.as_str() {
        "save" => {
            let (bundle, fresh) = (read_form(payload)?, new_id()?);
            // `change_list` hides reasons that come from the disk, so the title is checked first.
            let mut known = list(&sdk::read_store(ctx, STORE).await?[LIST]).to_vec();
            store(&mut known, bundle.clone(), &id, &fresh)?;
            change_list(ctx, STORE, LIST, move |bundles| store(bundles, bundle, &id, &fresh)).await?;
            if let Some(state) = state.as_object_mut() {
                state.insert("nav".into(), json!([listing]));
            }
            Ok(say(show(ctx, payload, state).await?, "Bundle saved"))
        }
        "open-bundle" | "delete" => {
            let saved = sdk::read_store(ctx, STORE).await?;
            let bundle = list(&saved[LIST]).iter().find(|bundle| bundle["id"] == id.as_str()).ok_or("That bundle no longer exists")?;
            if verb == "open-bundle" {
                return Ok(ui::hud(&open(ctx, payload, bundle).await?));
            }
            let question = format!("Delete \"{}\"?", ui::text(bundle, "title"));
            if !confirm(ctx, &question, "The bundle and its list of links are removed.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            change_list(ctx, STORE, LIST, move |bundles| {
                bundles.retain(|bundle| bundle["id"] != id.as_str());
                Ok(())
            })
            .await?;
            Ok(say(show(ctx, payload, state).await?, "Bundle deleted"))
        }
        _ => show(ctx, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_completed_and_checked() {
        assert_eq!(read_links("example.com/a\n\n https://пример.рф/б \nexample.com/a").unwrap(), ["https://example.com/a", "https://xn--e1afmkfd.xn--p1ai/%D0%B1"]);
        for bad in ["", "hello", "javascript:alert(1)", "file:///etc/passwd", "https://u:p@a.b"] {
            assert!(read_links(bad).is_err(), "{bad}");
        }
        assert!(read_links(&(0..60).map(|n| format!("https://a.b/{n}\n")).collect::<String>()).is_err());
    }

    #[test]
    fn titles_count_more_than_descriptions() {
        let bundle = |title: &str, description: &str| json!({"title": title, "description": description});
        let all = [bundle("Zoo", "news about animals"), bundle("Утро", "кофе ☕"), bundle("News", ""), bundle("alpha", "x")];
        let names = |query: &str| search(&all, query).iter().map(|b| ui::text(b, "title").to_owned()).collect::<Vec<_>>();
        assert_eq!(names(""), ["alpha", "News", "Zoo", "Утро"]);
        assert_eq!(names("news"), ["News", "Zoo"]);
        assert_eq!(names("нтр"), Vec::<String>::new());
        assert_eq!(names("утр"), ["Утро"]);
        assert_eq!(names("nws"), ["News"]);
        assert_eq!(names(&"x".repeat(3000)), Vec::<String>::new());
    }

    #[test]
    fn a_title_is_used_once() {
        let mut all = vec![];
        store(&mut all, json!({"title": "Работа"}), "", "1").unwrap();
        assert!(store(&mut all, json!({"title": "работа"}), "", "2").is_err());
        store(&mut all, json!({"title": "РАБОТА", "description": "d"}), "1", "3").unwrap();
        assert_eq!(all, [json!({"title": "РАБОТА", "description": "d", "id": "1"})]);
    }

    #[test]
    fn chrome_gets_the_right_arguments() {
        let state = json!({"profile": {"info_cache": {"Profile 2": {"name": "Работа"}, "Default": {"name": "Ann"}, "../x": {"name": "bad"}}}});
        let profiles = read_profiles(&state);
        assert_eq!(profiles, [("Default".into(), "Ann".into()), ("Profile 2".to_owned(), "Работа".to_owned())]);
        let mut bundle = json!({"links": ["https://a.b/", "bad"], "chromeProfileDirectory": "Profile 2", "openInNewWindow": true});
        assert_eq!(chrome_arguments(&bundle, &profiles), ["--new-window", "--profile-directory=Profile 2", "https://a.b/"]);
        bundle["chromeProfileDirectory"] = json!("Profile 9");
        assert_eq!(chrome_arguments(&bundle, &profiles)[1], "--profile-directory=Default");
        bundle["openInIncognitoWindow"] = json!(true);
        assert_eq!(chrome_arguments(&bundle, &profiles), ["--new-window", "--incognito", "https://a.b/"]);
        assert_eq!(read_profiles(&json!(7)), [("Default".to_owned(), "Default Profile".to_owned())]);
    }
}
