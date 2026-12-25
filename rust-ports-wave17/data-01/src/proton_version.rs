//! The versions of Proton's web apps, and of Proton Mail Bridge.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use chrono::{DateTime, Local, NaiveDate};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const PRODUCTS: [(&str, &str, &str); 4] =
    [("proton-mail", "Proton Mail", "mail"), ("proton-calendar", "Proton Calendar", "calendar"), ("proton-drive", "Proton Drive", "drive"), ("proton-account", "Proton Account", "account")];
const CLIENTS: &str = "https://github.com/ProtonMail/WebClients";
const BRIDGE: &str = "https://github.com/ProtonMail/proton-bridge";
const SYSTEMS: [(&str, &str); 3] = [("Windows", "windows/x86"), ("macOS", "darwin/universal"), ("Linux", "linux/x86")];

fn product(host: &str, beta: bool) -> Request {
    let request = Request::get(format!("https://{host}.proton.me/assets/version.json"));
    if beta { request.header("Cookie", "Tag=beta") } else { request }
}

/// What is shown of one web app: version, commit, branch and time.
fn web_app(answer: &Value) -> Result<Value, Fault> {
    let version = ui::clean_line(text(answer, "version"), 100);
    if version.is_empty() {
        return Err(Fault::titled("No Version", "Proton sent no version number."));
    }
    let raw = text(answer, "date");
    let at = DateTime::parse_from_rfc2822(raw).or_else(|_| DateTime::parse_from_rfc3339(raw)).ok();
    let date = at.map(|at| at.with_timezone(&Local).format("%-d %b %Y, %H:%M").to_string()).unwrap_or_default();
    Ok(json!({"version": version, "commit": ui::clean_line(text(answer, "commit"), 100), "branch": ui::clean_line(text(answer, "branch"), 100), "date": date}))
}

/// The newest release of each channel, stable first.
fn releases(answer: &Value) -> Vec<Value> {
    let number = |release: &Value| -> Vec<u64> { text(release, "Version").split('.').map(|part| part.parse().unwrap_or(0)).collect() };
    let mut found = vec![];
    for (channel, title) in [("Stable", "Stable"), ("EarlyAccess", "Early Access")] {
        let newest = kit::array(&answer["Releases"]).iter().filter(|release| text(release, "CategoryName") == channel && !text(release, "Version").is_empty()).max_by_key(|release| number(release));
        if let Some(release) = newest {
            let date = text(release, "ReleaseDate");
            let date = date.parse::<NaiveDate>().map_or_else(|_| ui::clean_line(date, 40), |day| day.format("%-d %b %Y").to_string());
            found.push(json!({"channel": title, "version": ui::clean_line(text(release, "Version"), 60), "date": date, "notes": ui::clean_line(text(release, "ReleaseNotesPage"), 500)}));
        }
    }
    found
}

struct Versions<'a>(&'a str);

impl Versions<'_> {
    async fn fetch(&self) -> Vec<Result<Value, Fault>> {
        let beta = self.0 == "proton-version-beta";
        if self.0 == "proton-version-bridge" {
            return kit::fan_out(SYSTEMS.to_vec(), 3, |(system, path)| async move {
                let url = format!("https://proton.me/download/bridge/{path}/v1/version.json");
                let answer = kit::judge(kit::read(|| Request::get(url.as_str())).await?, "Proton")?;
                Ok(json!({"title": system, "releases": releases(&answer)}))
            })
            .await;
        }
        kit::fan_out(PRODUCTS.to_vec(), 4, move |(id, title, host)| async move {
            let mut found = web_app(&kit::judge(kit::read(|| product(host, beta)).await?, "Proton")?)?;
            (found["id"], found["title"], found["host"]) = (json!(id), json!(title), json!(host));
            Ok(found)
        })
        .await
    }

    fn web_app(&self, app: &Value, view: &mut View) -> Value {
        let (id, version) = (text(app, "id"), text(app, "version"));
        // A version may contain a plus sign.
        let label = format!("{id}%40{}", sdk::encode_component(version));
        let release = format!("{CLIENTS}/releases/tag/{label}");
        let actions = vec![
            view.action("Open Release on GitHub", "open", release.as_str()),
            view.action("Compare with Main Branch", "open", format!("{CLIENTS}/compare/{label}...main")),
            view.action("Open Repository", "open", CLIENTS),
            view.action(&format!("Open {}", text(app, "title")), "open", format!("https://{}.proton.me", text(app, "host"))),
            kit::copy(view, "Copy Version", version, "Version Copied"),
            view.action("Paste Version", "paste", version),
            kit::copy(view, "Copy Commit", text(app, "commit"), "Commit Copied"),
            kit::refresh(view),
        ];
        let commit: String = text(app, "commit").chars().take(8).collect();
        let accessories = vec![kit::note(commit), kit::note(text(app, "date"))];
        Row { id, title: text(app, "title"), subtitle: version, icon: kit::icon("globe", "purple"), accessories, actions, ..Row::default() }.build()
    }

    fn bridge(&self, system: &Value, release: &Value, view: &mut View) -> Value {
        let version = text(release, "version");
        let label = sdk::encode_component(version);
        let mut actions = vec![
            view.action("Open Release on GitHub", "open", format!("{BRIDGE}/releases/tag/v{label}")),
            view.action("Compare with Master Branch", "open", format!("{BRIDGE}/compare/v{label}...master")),
            view.action("Open Repository", "open", BRIDGE),
            view.action("Open Download Page", "open", "https://proton.me/mail/bridge"),
        ];
        if !text(release, "notes").is_empty() {
            actions.push(view.action("Open Release Notes", "open", text(release, "notes")));
        }
        actions.extend([kit::copy(view, "Copy Version", version, "Version Copied"), view.action("Paste Version", "paste", version), kit::refresh(view)]);
        let title = format!("{} {}", text(system, "title"), text(release, "channel"));
        let color = if text(release, "channel") == "Stable" { "green" } else { "orange" };
        Row { id: &title, title: &title, subtitle: version, icon: kit::icon("circle", color), accessories: vec![kit::note(text(release, "date"))], actions, ..Row::default() }.build()
    }
}

impl App for Versions<'_> {
    fn home(&self, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let results = self.fetch().await;
        let missing = results.iter().filter(|result| result.is_err()).count();
        let mut reason = None;
        let mut found = vec![];
        for result in results {
            match result {
                Ok(value) => found.push(value),
                Err(fault) => reason = Some(fault),
            }
        }
        match reason {
            Some(fault) if found.is_empty() => return Err(fault),
            Some(fault) => screen["note"] = json!(format!("{missing} not loaded: {}", fault.message)),
            None => screen["note"] = Value::Null,
        }
        screen["found"] = Value::Array(found);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let bridge = self.0 == "proton-version-bridge";
        let mut rows = vec![];
        for one in kit::array(&screen["found"]) {
            if bridge {
                rows.extend(kit::array(&one["releases"]).iter().map(|release| self.bridge(one, release, view)));
            } else {
                rows.push(self.web_app(one, view));
            }
        }
        let refresh = kit::refresh(view);
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No Versions", "Proton lists no release at the moment.", &[refresh]));
        } else if !text(screen, "note").is_empty() {
            rows.push(Row { id: "note", title: text(screen, "note"), icon: kit::icon("warning", "orange"), actions: vec![refresh], ..Row::default() }.build());
        }
        let title = match self.0 {
            "proton-version-beta" => "Proton Beta Versions",
            "proton-version-bridge" => "Proton Bridge Versions",
            _ => "Proton Versions",
        };
        Page::new(title, kit::list(rows, json!({"searchBarPlaceholder": "Search versions"})))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Versions(command), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_release_of_each_channel_wins() {
        let release = |channel: &str, version: &str| json!({"CategoryName": channel, "Version": version, "ReleaseDate": "2026-12-05"});
        let found = releases(&json!({"Releases": [release("Stable", "3.9.1"), release("Stable", "3.27.3"), release("EarlyAccess", "3.28.0"), release("Other", "9.0"), {}, 5]}));
        assert_eq!(found.iter().map(|one| text(one, "version")).collect::<Vec<_>>(), ["3.27.3", "3.28.0"]);
        assert_eq!(found[0]["date"], "5 Dec 2026");
        assert!(releases(&json!(null)).is_empty());
    }

    #[test]
    fn versions_are_read() {
        assert_eq!(web_app(&json!({"version": "5.2.0+5b", "date": "Thu, 24 Dec 2026 10:00:00 GMT"})).unwrap()["version"], "5.2.0+5b");
        assert_eq!(web_app(&json!({"version": "1", "date": "later"})).unwrap()["date"], "");
        assert!(web_app(&json!([])).is_err());
    }
}
