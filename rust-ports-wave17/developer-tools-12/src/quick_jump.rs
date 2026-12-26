//! Links of a team from a shared JSON file, opened in the browser or in the app the file names.
//! The file is read again for every page, so the session holds only what the page shows.
use crate::{files, kit::{self, key, text, After, App, Fault, Page, Row, View}};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

mod config;

const LIMIT: u64 = 1024 * 1024;
const BROWSERS: [&str; 12] = ["chrome", "chromium", "safari", "firefox", "edge", "arc", "brave", "opera", "vivaldi", "zen", "orion", "duckduckgo"];

/// What an address of the file leads to.
#[derive(Debug, PartialEq)]
enum Target {
    Web(String),
    /// Everything that can do more than show a page: other schemes, sign-ins and paths.
    Other(String),
}

/// Characters that change how the text around them is shown, so that a question could lie.
fn misleading(c: char) -> bool {
    c.is_control() || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
}

fn target(raw: &str) -> Result<Target, &'static str> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("This entry has no address.");
    }
    if raw.len() > config::URL_LIMIT {
        return Err("The address is too long.");
    }
    if raw.chars().any(misleading) || raw.contains('"') {
        return Err("The address contains characters that do not belong there.");
    }
    if raw.contains("${") {
        return Err("The address still has a placeholder without a value. Define it in the configuration file.");
    }
    if let Some(link) = web::safe_link(raw) {
        return Ok(Target::Web(link));
    }
    // One letter before the colon is a drive of Windows.
    let is_scheme = |name: &str| name.len() > 1 && name.starts_with(|c: char| c.is_ascii_alphabetic()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b));
    if let Some((scheme, _)) = raw.split_once(':').filter(|(scheme, _)| is_scheme(scheme)) {
        return match scheme.to_ascii_lowercase().as_str() {
            "javascript" | "vbscript" | "data" | "blob" => Err("Addresses of this kind can run code and are not opened."),
            _ => Ok(Target::Other(raw.to_owned())),
        };
    }
    let path = files::expand(raw);
    if path.is_absolute() {
        return Ok(Target::Other(path.to_string_lossy().into_owned()));
    }
    Err("This is not a complete address. It must start with a scheme such as https:// or be a full path.")
}

/// Name and path of the installed app that the file asks for.
fn installed(apps: &Value, wanted: &str) -> Option<(String, String)> {
    let same = |app: &&Value| ["name", "bundleId", "path"].iter().any(|field| text(app, field) == wanted);
    kit::array(apps).iter().find(same).map(|app| (text(app, "name").to_owned(), text(app, "path").to_owned())).filter(|(_, path)| !path.is_empty())
}

fn is_browser(name: &str) -> bool {
    name.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|word| BROWSERS.contains(&word))
}

/// Opens an address. Web pages open at once. For anything else, and for an app that is no browser,
/// the user first sees what will be opened, because somebody else may have written the file.
async fn open(ctx: &ExtensionContext, url: &str, wanted: &str) -> Result<After, Fault> {
    let refuse = |reason: &str| Fault::titled("Not Opened", reason);
    let target = target(url).map_err(refuse)?;
    let app = if wanted.is_empty() {
        None
    } else {
        let apps = ctx.host("host.apps.list", json!({})).await?;
        Some(installed(&apps, wanted).ok_or_else(|| refuse(&format!("The app “{wanted}” is not installed on this computer.")))?)
    };
    let (address, harmless) = match &target {
        Target::Web(link) => (link, app.as_ref().is_none_or(|(name, _)| is_browser(name))),
        Target::Other(other) => (other, false),
    };
    if !harmless {
        let place = app.as_ref().map(|(name, path)| format!("\n\nApp: {name}\n{path}")).unwrap_or_default();
        let message = format!("The configuration file wants to open this. It may start a program, so go on only if you know it.\n\n{address}{place}");
        if !kit::confirm(ctx, "Open This Address?", &message, "Open").await? {
            return Ok(After::Stay);
        }
    }
    let reply = match &app {
        Some((_, path)) => ctx.host("host.shell.openWithApp", json!({"path": address, "appPath": path})).await?,
        None => sdk::open(ctx, address).await?,
    };
    ui::checked(reply, "Tezbar could not open the address")?;
    Ok(After::Stay)
}

/// A picture that the file names. Names of pictures inside the original extension are not known here.
fn icon(row: &Value, usual: &str) -> Value {
    let raw = text(row, "icon");
    if web::safe_link(raw).is_some_and(|link| link.starts_with("https://")) {
        return json!({"source": raw, "fallback": usual});
    }
    let emoji = !raw.is_empty() && raw.chars().count() <= 8 && !raw.contains('.') && !raw.is_ascii();
    if emoji { json!({"source": raw}) } else { kit::icon(usual, "blue") }
}

struct Jump {
    file: PathBuf,
    flat: bool,
}

impl Jump {
    fn root(file: &Path) -> Result<Value, String> {
        config::parse(&files::read_text(file, LIMIT).map_err(|error| format!("{error}: {}", ui::clean_line(&file.to_string_lossy(), 500)))?)
    }

    /// Fills a page from the file.
    fn fill(&self, mut screen: Value) -> Result<Value, String> {
        let root = Self::root(&self.file)?;
        let name = text(&screen, "key").to_owned();
        let mut rows = config::Rows::new(&root);
        match text(&screen, "kind") {
            "home" => {
                let circles = config::circles(&root);
                screen["blocked"] = json!(!circles.is_empty());
                if !circles.is_empty() {
                    screen["rows"] = circles.into();
                    return Ok(screen);
                }
                let issues = config::issues(&root);
                (screen["errors"], screen["warnings"]) = (json!(issues.errors.len()), json!(issues.warnings.len()));
                rows.home(self.flat);
            }
            "issues" => {
                let issues = config::issues(&root);
                screen["rows"] = issues.errors.into_iter().chain(issues.warnings).collect();
                return Ok(screen);
            }
            _ if !root["groups"][&name].is_object() => return Err("This group is no longer in the configuration file.".into()),
            "about" => {
                screen["markdown"] = json!(config::about(&root, &name));
                return Ok(screen);
            }
            _ => rows.group(&name, false).map_err(|circle| format!("Circular dependency detected: {circle}"))?,
        }
        screen["cut"] = json!(rows.full());
        screen["rows"] = rows.all.into();
        Ok(screen)
    }

    fn address_actions(view: &mut View, item: &Value, detail: bool) -> Vec<String> {
        let (url, app) = (text(item, "url"), text(item, "app"));
        let title = if app.is_empty() { "Open in Browser".to_owned() } else { format!("Open in {app}") };
        let mut ids = vec![view.action(&title, "go", json!({"url": url, "app": app})), kit::copy(view, "Copy URL", url, "Copied")];
        if detail {
            ids.push(view.action("Show Details", "push", json!({"kind": "url", "item": item})));
            key(view, &["cmd"], "d");
        }
        ids.push(edit(view));
        ids
    }

    fn links(&self, screen: &Value, view: &mut View) -> Page {
        let words = |row: &&Value| format!("{} {}", text(row, "title"), kit::strings(&row["words"]).join(" "));
        let (found, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), words);
        let mut rows = vec![];
        let (errors, warnings) = (screen["errors"].as_u64().unwrap_or(0), screen["warnings"].as_u64().unwrap_or(0));
        if text(screen, "query").is_empty() && errors + warnings > 0 {
            let actions = vec![view.action("View Details", "push", kit::listing("issues", json!({}))), edit(view)];
            let (look, color) = if errors > 0 { ("raycast-x-mark-circle", "red") } else { ("raycast-exclamation-mark", "orange") };
            let row = Row { id: "status", title: "Configuration Issues Detected", subtitle: &format!("{errors} errors, {warnings} warnings"), icon: kit::icon(look, color), actions, ..Row::default() };
            rows.push(("Configuration Status".to_owned(), row.build()));
        }
        if text(screen, "query").is_empty() && screen["cut"] == true {
            let row = Row { id: "cut", title: "Not Everything Is Shown", subtitle: "The file holds more links than this extension can list", icon: kit::icon("raycast-exclamation-mark", "orange"), actions: vec![edit(view)], ..Row::default() };
            rows.push(("Configuration Status".to_owned(), row.build()));
        }
        for item in found {
            let is_group = item["row"] == "group";
            let actions = if is_group {
                let name = text(item, "key");
                let mut ids = vec![view.action("Browse Group", "push", kit::listing("group", json!({"key": name, "title": item["title"]})))];
                ids.push(view.action("Show Details", "push", json!({"kind": "about", "key": name, "title": item["title"]})));
                key(view, &["cmd"], "d");
                ids.push(edit(view));
                ids
            } else {
                Self::address_actions(view, item, true)
            };
            let usual = match (is_group, text(item, "app").is_empty()) {
                (true, _) => "raycast-folder",
                (_, true) => "raycast-link",
                _ => "raycast-app-window",
            };
            let accessories = config::shown_tags(item).iter().map(|tag| kit::tag(tag, "secondary-text")).collect();
            rows.push((text(item, "section").to_owned(), Row { id: text(item, "id"), title: text(item, "title"), subtitle: "", icon: icon(item, usual), accessories, actions }.build()));
        }
        let children = if rows.is_empty() {
            let ids = [edit(view), kit::refresh(view)];
            vec![kit::nothing(screen, "No Links", "The configuration file has no links here.", &ids)]
        } else {
            kit::sections(rows)
        };
        let title = if screen["kind"] == "home" { "Quick Jump" } else { text(screen, "title") };
        Page::new(title, kit::searchable(screen, "Search links, groups and tags", hidden, children))
    }

    fn issues(screen: &Value, view: &mut View) -> Page {
        let (found, hidden) = kit::window(screen, kit::array(&screen["rows"]).iter(), |row| format!("{} {}", text(row, "message"), text(row, "location")));
        let mut rows = vec![];
        for (index, issue) in found.into_iter().enumerate() {
            let error = issue["error"] == true;
            let actions = vec![view.action("Show Details", "push", json!({"kind": "issue", "issue": issue})), edit(view)];
            let (section, look, color) = if error { ("Errors", "raycast-x-mark-circle", "red") } else { ("Warnings", "raycast-exclamation-mark", "orange") };
            let row = Row { id: &format!("issue-{index}"), title: text(issue, "message"), subtitle: text(issue, "location"), icon: kit::icon(look, color), actions, ..Row::default() };
            rows.push((section.to_owned(), row.build()));
        }
        if rows.is_empty() && text(screen, "query").is_empty() {
            return Page::new("Configuration Issues", kit::searchable(screen, "Search issues", false, vec![kit::nothing(screen, "Configuration Is Valid", "No issues were found.", &[])]));
        }
        let row = Row { id: "edit", title: "Open Configuration File", subtitle: "Edit your JSON configuration", icon: kit::icon("raycast-gear", "secondary-text"), actions: vec![edit(view)], ..Row::default() };
        rows.push(("Quick Actions".to_owned(), row.build()));
        Page::new("Configuration Issues", kit::searchable(screen, "Search issues", hidden, kit::sections(rows)))
    }

    /// Circles make the values impossible, so nothing else is shown until they are gone.
    fn circles(screen: &Value, view: &mut View) -> Page {
        let all = kit::array(&screen["rows"]);
        let mut rows = vec![];
        for (index, circle) in all.iter().enumerate() {
            let (name, path) = (text(circle, "name"), text(circle, "path"));
            let look = match text(circle, "kind") {
                "Global" => "raycast-globe",
                "Group" => "raycast-folder",
                _ => "raycast-link",
            };
            let accessories = vec![kit::tag(text(circle, "kind"), "red"), kit::note(format!("Error {}/{}", index + 1, all.len()))];
            let mut row = Row { id: &format!("circle-{index}"), title: name, icon: kit::icon(look, "red"), accessories, actions: vec![edit(view)], ..Row::default() }.build();
            let markdown = format!(
                "# Circular Dependency\n\nThese placeholders need each other's value, so none of them can be worked out.\n\n**Cycle**\n\n{}\n\n**Location**\n\n{}\n\n## How to Fix\n\n1. Open the configuration file and go to the location above.\n2. Give one of the placeholders a plain value, or remove its reference to the next one.\n3. Save the file and refresh this page.\n\n{}",
                kit::fenced("", text(circle, "circle")),
                kit::fenced("", path),
                kit::fenced("json", "{\n  \"base\": \"/srv/project\",\n  \"docs\": \"${base}/docs\",\n  \"code\": \"${base}/code\"\n}"),
            );
            kit::aside(&mut row, &markdown);
            rows.push((format!("Circular Dependencies Found ({})", all.len()), row));
        }
        let actions = vec![edit(view), kit::refresh(view)];
        let mut row = Row { id: "summary", title: "All Issues Must Be Fixed", icon: kit::icon("raycast-exclamation-mark", "orange"), accessories: vec![kit::tag(kit::plural(all.len(), "issue"), "red")], actions, ..Row::default() }.build();
        kit::aside(&mut row, "# Quick Jump Is Blocked\n\nThe links cannot be shown while placeholders refer to each other in a circle. Each entry above names one circle and how to break it.");
        rows.push(("Summary".to_owned(), row));
        Page::new("Circular Dependencies", kit::list(kit::sections(rows), json!({"isShowingDetail": true})))
    }
}

fn edit(view: &mut View) -> String {
    let id = view.action("Open Config File", "edit", Value::Null);
    key(view, &["cmd", "shift"], "c");
    id
}

fn issue_page(issue: &Value) -> String {
    let error = issue["error"] == true;
    let about = if error { "" } else { "The configuration still works. This is only a hint for a tidier file.\n\n" };
    let example = match text(issue, "message") {
        message if message.starts_with("Template requires") => {
            let name = message.split('"').nth(1).unwrap_or("placeholder");
            format!("\n\nBeside the place where it is used, or in `globalPlaceholders` for all places:\n\n{}", kit::fenced("json", &serde_json::to_string_pretty(&json!({"templatePlaceholders": {name: "your-value"}})).unwrap_or_default()))
        }
        _ => String::new(),
    };
    format!(
        "# {}\n\n{about}**Location**\n\n{}\n\n## How to Fix\n\n{}{example}",
        ui::escape_markdown(text(issue, "message")), kit::fenced("", text(issue, "location")), ui::escape_markdown(text(issue, "hint")),
    )
}

fn url_page(item: &Value) -> String {
    let code = |all: Vec<String>, between: &str| all.iter().map(|one| format!("`{}`", one.replace('`', "'"))).collect::<Vec<_>>().join(between);
    let mut page = format!("# {}\n\n### URL\n\n{}\n", ui::escape_markdown(text(item, "title")), kit::fenced("", text(item, "url")));
    if !text(item, "app").is_empty() {
        page.push_str(&format!("\n### Application\n\n**Opens in:** {}\n", ui::escape_markdown(text(item, "app"))));
    }
    let tags = kit::strings(&item["tags"]);
    if !tags.is_empty() {
        page.push_str(&format!("\n### Tags\n\n{}\n", code(tags, " • ")));
    }
    let words = kit::strings(&item["words"]);
    let more = if words.len() > 10 { format!(" and {} more", words.len() - 10) } else { String::new() };
    page + &format!("\n### Search Keywords\n\n{}{more}\n", code(words.into_iter().take(10).collect(), ", "))
}

impl App for Jump {
    fn home(&self, _: &Value) -> Value {
        kit::listing("home", json!({}))
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if matches!(text(screen, "kind"), "url" | "issue") {
            return Ok(());
        }
        if !self.file.is_absolute() {
            return Err(Fault::setup("No Configuration File", "Choose the JSON file with your links in the settings.", None));
        }
        let (jump, page) = (Self { file: self.file.clone(), flat: self.flat }, screen.clone());
        let filled = kit::blocking(move || jump.fill(page)).await?;
        *screen = filled.map_err(|error| Fault::setup("Error Loading Data", error, None))?;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "home" if screen["blocked"] == true => Self::circles(screen, view),
            "issues" => Self::issues(screen, view),
            "issue" => {
                let ids = vec![edit(view)];
                Page::new("Issue", kit::detail(&issue_page(&screen["issue"]), vec![], ids))
            }
            "url" => {
                let ids = Self::address_actions(view, &screen["item"], false);
                Page::new(text(&screen["item"], "title"), kit::detail(&url_page(&screen["item"]), vec![], ids))
            }
            "about" => {
                let ids = vec![view.action("Browse Group", "push", kit::listing("group", json!({"key": screen["key"], "title": screen["title"]}))), edit(view)];
                Page::new(text(screen, "title"), kit::detail(text(screen, "markdown"), vec![], ids))
            }
            _ => self.links(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        match verb {
            "go" => open(ctx, text(&data, "url"), text(&data, "app")).await,
            "edit" => {
                ui::checked(sdk::open(ctx, &self.file.to_string_lossy()).await?, "Tezbar could not open the configuration file")?;
                let _ = ctx.pop_to_root(true).await;
                Ok(After::Stay)
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let app = Jump { file: files::expand(text(preferences, "jsonFilePath")), flat: preferences["showAllGroupUrls"] == true };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_web_pages_open_without_a_question() {
        assert_eq!(target(" https://a.example/x?y=1 "), Ok(Target::Web("https://a.example/x?y=1".into())));
        assert_eq!(target("http://10.0.0.1:80/"), Ok(Target::Web("http://10.0.0.1/".into())));
        for other in ["vscode://file/srv/x", "https://user:secret@a.example/", "mailto:a@example.com", "FILE:///etc/hosts", "ms-settings:about", "ssh://host"] {
            assert_eq!(target(other), Ok(Target::Other(other.into())), "{other}");
        }
        assert!(matches!(target("~/notes"), Ok(Target::Other(path)) if !path.contains('~')));
        assert!(matches!(target(if cfg!(windows) { r"C:\Windows\x.exe" } else { "/srv/x" }), Ok(Target::Other(_))));
        for bad in ["", "JavaScript:alert(1)", "data:text/html,x", "vbscript:x", "https://a.example/${id}", "https://a.example/\u{202e}gpj", "vscode://a\nb", "x://a\" --flag", "www.example.com", "a/b", "../x", &format!("https://a.example/{}", "x".repeat(5000))] {
            assert!(target(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn apps_are_matched_exactly() {
        let apps = json!([{"name": "Google Chrome", "bundleId": "com.google.Chrome", "path": "/Applications/Google Chrome.app"}, {"name": "Broken"}]);
        for wanted in ["Google Chrome", "com.google.Chrome", "/Applications/Google Chrome.app"] {
            assert_eq!(installed(&apps, wanted).unwrap().0, "Google Chrome");
        }
        assert!(installed(&apps, "Chrome").is_none() && installed(&apps, "Broken").is_none() && installed(&json!(null), "x").is_none());
        assert!(is_browser("Google Chrome") && is_browser("Firefox") && !is_browser("Windows PowerShell") && !is_browser("Search"));
    }

    #[test]
    fn pictures_come_from_secure_addresses_only() {
        let source = |raw: &str| icon(&json!({"icon": raw}), "raycast-link")["source"].clone();
        assert_eq!((source("https://a.example/i.png"), source("🚀")), (json!("https://a.example/i.png"), json!("🚀")));
        for other in ["", "gitlab.png", "http://a.example/i.png", "/srv/icon.png", "file:///x"] {
            assert_eq!(source(other), "raycast-link", "{other}");
        }
    }
}
