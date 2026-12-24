//! A GitHub user's profile, contribution calendar and repositories.
mod chart;

use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use chrono::{Local, NaiveDate};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{self, Request}};

const API: &str = "https://api.github.com";
const SERVICE: &str = "GitHub";
const TOKENS: (&str, &str) = ("Open GitHub Tokens", "https://github.com/settings/tokens");
const CALENDAR: &str = "query($login: String!) { user(login: $login) { contributionsCollection { contributionCalendar { totalContributions weeks { contributionDays { date contributionCount contributionLevel } } } } repositories(first: 100, ownerAffiliations: OWNER, isFork: false, orderBy: {field: PUSHED_AT, direction: DESC}) { nodes { primaryLanguage { name color } } } } }";

#[derive(Clone, Copy, Debug, PartialEq)]
struct Day {
    date: NaiveDate,
    count: u64,
    level: u8,
}

#[derive(Debug, Default, PartialEq)]
struct Stats {
    month: u64,
    active: usize,
    current: usize,
    longest: usize,
}

fn stats(days: &[Day], today: NaiveDate) -> Stats {
    let (mut run, mut stats) = (0, Stats::default());
    for day in days.iter().filter(|day| day.date <= today) {
        if (today - day.date).num_days() < 30 {
            stats.month += day.count;
        }
        if day.count > 0 {
            run += 1;
            stats.active += 1;
            stats.longest = stats.longest.max(run);
        } else if day.date != today {
            // A day that is not over yet does not end a streak.
            run = 0;
        }
    }
    stats.current = run;
    stats
}

fn days(calendar: &Value) -> Vec<Day> {
    let mut found: Vec<Day> = kit::array(&calendar["weeks"])
        .iter()
        .flat_map(|week| kit::array(&week["contributionDays"]))
        .filter_map(|day| {
            let level = match text(day, "contributionLevel") {
                "FIRST_QUARTILE" => 1,
                "SECOND_QUARTILE" => 2,
                "THIRD_QUARTILE" => 3,
                "FOURTH_QUARTILE" => 4,
                _ => 0,
            };
            Some(Day { date: text(day, "date").parse().ok()?, count: day["contributionCount"].as_u64().unwrap_or_default(), level })
        })
        .take(400)
        .collect();
    found.sort_by_key(|day| day.date);
    found
}

/// Languages by number of repositories, with GitHub's colors.
fn languages(nodes: &Value) -> Vec<(String, u64, String)> {
    let mut found: BTreeMap<String, (u64, String)> = BTreeMap::new();
    for language in kit::array(nodes).iter().map(|node| &node["primaryLanguage"]) {
        let name = ui::clean_line(text(language, "name"), 40);
        if !name.is_empty() {
            let color = text(language, "color");
            let valid = color.len() == 7 && color.starts_with('#') && color.bytes().skip(1).all(|b| b.is_ascii_hexdigit());
            found.entry(name).or_insert_with(|| (0, if valid { color } else { "#8b949e" }.to_owned())).0 += 1;
        }
    }
    let mut found: Vec<_> = found.into_iter().map(|(name, (count, color))| (name, count, color)).collect();
    found.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    found.truncate(8);
    found
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 39 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

struct GitHub<'a> {
    user: &'a str,
    token: &'a str,
}

impl GitHub<'_> {
    fn check(reply: web::Reply, user: &str) -> Result<Value, Fault> {
        let spent = reply.header("x-ratelimit-remaining") == Some("0");
        match reply.status {
            401 => Err(Fault::setup("Token Refused", "GitHub did not accept the access token. It may have expired. Check it in the extension settings.", Some(TOKENS))),
            403 if spent => Err(Fault::titled("Too Many Requests", "GitHub limits how often it can be asked. Try again in some minutes.")),
            404 => Err(Fault::setup("User Not Found", format!("GitHub has no user called {user}. Check the username in the extension settings."), None)),
            _ => kit::judge(reply, SERVICE),
        }
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let url = format!("{API}{path}");
        let request = || Request::get(url.as_str()).bearer(self.token).header("Accept", "application/vnd.github+json");
        Self::check(kit::read(request).await?, self.user)
    }

    async fn activity(&self) -> Result<Value, Fault> {
        let body = json!({"query": CALENDAR, "variables": {"login": self.user}});
        let reply = kit::read(|| Request::post(format!("{API}/graphql"), body.clone()).bearer(self.token)).await?;
        let answer = Self::check(reply, self.user)?;
        let user = answer["data"]["user"].clone();
        if user.is_object() {
            return Ok(user);
        }
        let reason = ui::clean_line(text(&answer["errors"][0], "message"), 200);
        Err(Fault::titled("No Contributions", if reason.is_empty() { "GitHub sent no contribution calendar.".into() } else { format!("GitHub says: {reason}") }))
    }
}

fn repository(raw: &Value) -> Option<Value> {
    let url = web::safe_link(text(raw, "html_url"))?;
    Some(json!({
        "name": ui::clean_line(text(raw, "name"), 150), "url": url, "about": ui::clean_line(text(raw, "description"), 300),
        "language": ui::clean_line(text(raw, "language"), 40), "stars": raw["stargazers_count"].as_u64(), "forks": raw["forks_count"].as_u64(),
        "changed": text(raw, "updated_at"), "fork": raw["fork"] == true, "archived": raw["archived"] == true,
    }))
}

impl App for GitHub<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "profile"})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") != "profile" {
            return Ok(());
        }
        if !valid_name(self.user) {
            return Err(Fault::setup("Check the GitHub Username", "Enter a GitHub username in the extension settings: letters, digits and hyphens, without @.", None));
        }
        if self.token.is_empty() {
            return Err(Fault::setup("Add a GitHub Token", "GitHub shows the contribution calendar only with an access token. Create one without any scopes and paste it in the extension settings.", Some(TOKENS)));
        }
        let (user, repositories) = (format!("/users/{}", self.user), format!("/users/{}/repos?sort=updated&per_page=10", self.user));
        let (profile, repositories, activity) = tokio::join!(self.get(&user), self.get(&repositories), self.activity());
        screen["user"] = profile?;
        // The other two parts can be missing without hiding the profile.
        let part = |answer: Result<Value, Fault>, name: &str, screen: &mut Value| match answer {
            Ok(value) => {
                screen[name] = value;
                screen[format!("{name}Fault")] = Value::Null;
            }
            Err(fault) => {
                screen[name] = Value::Null;
                screen[format!("{name}Fault")] = json!(fault.message);
            }
        };
        part(repositories.map(|list| kit::array(&list).iter().filter_map(repository).collect()), "repositories", screen);
        part(activity, "activity", screen);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "repositories" => repositories(screen, self.user, view),
            "charts" => charts(screen, view),
            _ => profile(screen, self.user, view),
        }
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

fn profile(screen: &Value, name: &str, view: &mut View) -> Page {
    let (user, activity) = (&screen["user"], &screen["activity"]);
    let page = format!("https://github.com/{name}");
    let shown = [text(user, "name"), text(user, "login"), name].into_iter().find(|part| !part.trim().is_empty()).unwrap_or_default();
    let mut markdown = String::new();
    if let Some(picture) = web::safe_link(text(user, "avatar_url")).filter(|link| !link.contains([')', ' '])) {
        let sign = if picture.contains('?') { '&' } else { '?' };
        markdown.push_str(&format!("![Avatar]({picture}{sign}s=96)\n\n"));
    }
    markdown.push_str(&format!("# {}\n\n", ui::escape_markdown(&ui::clean_line(shown, 200))));
    let bio = ui::clean_line(text(user, "bio"), 500);
    if !bio.is_empty() {
        markdown.push_str(&format!("{}\n\n", ui::escape_markdown(&bio)));
    }
    let calendar = &activity["contributionsCollection"]["contributionCalendar"];
    let days = days(calendar);
    let found = stats(&days, Local::now().date_naive());
    markdown.push_str("## Contributions\n\n");
    if days.is_empty() {
        let reason = text(screen, "activityFault");
        markdown.push_str(&ui::escape_markdown(if reason.is_empty() { "GitHub sent no contribution calendar." } else { reason }));
        markdown.push_str("\n\n");
    } else {
        markdown.push_str(&format!("![Contributions]({})\n\n", chart::calendar(&days)));
    }
    markdown.push_str("## Repositories Changed Last\n\n");
    let list = kit::array(&screen["repositories"]);
    if list.is_empty() {
        let reason = text(screen, "repositoriesFault");
        markdown.push_str(&ui::escape_markdown(if reason.is_empty() { "No public repositories yet." } else { reason }));
    }
    for repository in list.iter().take(5) {
        let link = text(repository, "url");
        let about = text(repository, "about");
        let about = if about.is_empty() { String::new() } else { format!(": {}", ui::escape_markdown(about)) };
        markdown.push_str(&format!("- [{}]({link}){about}\n", ui::escape_markdown(text(repository, "name"))));
    }
    let count = |name: &str| user[name].as_u64().map(|n| kit::grouped(n as f64)).unwrap_or_default();
    let total = calendar["totalContributions"].as_u64().map(|n| kit::grouped(n as f64)).unwrap_or_default();
    let of_days = |value: String| if days.is_empty() { String::new() } else { value };
    let streak = |n: usize| format!("{n} day{}", if n == 1 { "" } else { "s" });
    let rows = [
        ("Username", text(user, "login").to_owned()),
        ("Followers", count("followers")),
        ("Following", count("following")),
        ("Public Repositories", count("public_repos")),
        ("Contributions in a Year", total),
        ("Last 30 Days", of_days(kit::grouped(found.month as f64))),
        ("Active Days", of_days(found.active.to_string())),
        ("Current Streak", of_days(streak(found.current))),
        ("Longest Streak", of_days(streak(found.longest))),
        ("Company", text(user, "company").to_owned()),
        ("Location", text(user, "location").to_owned()),
        ("Joined", kit::moment(text(user, "created_at"), "%-d %b %Y")),
    ];
    let mut actions = vec![view.action("Open Profile in Browser", "open", page.as_str())];
    if !list.is_empty() {
        actions.push(view.action("Browse Repositories", "push", json!({"kind": "repositories", "repositories": list})));
    }
    if !days.is_empty() {
        actions.push(view.action("Show Activity Charts", "push", json!({"kind": "charts", "activity": activity})));
    }
    for (title, path) in [("Open Stars", format!("{page}?tab=stars")), ("Open Pull Requests", format!("https://github.com/pulls?q=is%3Apr+author%3A{name}")), ("Open Issues", format!("https://github.com/issues?q=is%3Aissue+author%3A{name}"))] {
        actions.push(view.action(title, "open", path));
    }
    if let Some(site) = website(text(user, "blog")) {
        actions.push(view.action("Open Website", "open", site));
    }
    actions.push(kit::copy(view, "Copy Profile Address", &page, "Copied the address"));
    actions.push(view.action("Change User", "settings", Value::Null));
    actions.push(kit::refresh(view));
    Page::new(shown, kit::detail(&markdown, &rows, actions))
}

fn website(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let full = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    if raw.is_empty() { None } else { web::safe_link(&full).filter(|link| link.contains('.')) }
}

fn repositories(screen: &Value, name: &str, view: &mut View) -> Page {
    let more = view.action("Open All Repositories", "open", format!("https://github.com/{name}?tab=repositories"));
    let rows = kit::array(&screen["repositories"])
        .iter()
        .map(|repository| {
            let (title, url) = (text(repository, "name"), text(repository, "url"));
            let copied = format!("{url}.git");
            let actions = vec![
                view.action("Open Repository", "open", url),
                view.action("Open Issues", "open", format!("{url}/issues")),
                view.action("Open Pull Requests", "open", format!("{url}/pulls")),
                kit::copy(view, "Copy Address", url, "Copied the address"),
                kit::copy(view, "Copy Clone Address", &copied, "Copied the clone address"),
                more.clone(),
            ];
            let number = |field: &str| repository[field].as_u64().filter(|n| *n > 0).map(|n| kit::grouped(n as f64));
            let mut accessories = vec![kit::note(number("stars").map(|n| format!("★ {n}")).unwrap_or_default()), kit::note(number("forks").map(|n| format!("{n} forks")).unwrap_or_default())];
            for (yes, label, color) in [(&repository["fork"], "Fork", "secondary"), (&repository["archived"], "Archived", "orange")] {
                if *yes == true {
                    accessories.push(kit::tag(label, color));
                }
            }
            accessories.push(kit::tag(text(repository, "language"), "blue"));
            accessories.push(kit::note(kit::moment(text(repository, "changed"), "%-d %b %Y")));
            Row { id: url, title, subtitle: text(repository, "about"), icon: kit::icon("folder", "blue"), accessories, actions, ..Row::default() }.build()
        })
        .collect();
    Page::new("Repositories Changed Last", kit::list(rows, json!({"searchBarPlaceholder": "Search repositories"})))
}

fn charts(screen: &Value, view: &mut View) -> Page {
    let activity = &screen["activity"];
    let days = days(&activity["contributionsCollection"]["contributionCalendar"]);
    let mut markdown = format!(
        "# Activity\n\n## Contributions by Month\n\n![Months]({})\n\n## Contributions by Weekday\n\n![Weekdays]({})\n\n",
        chart::columns(&chart::months(&days)), chart::columns(&chart::weekdays(&days))
    );
    let languages = languages(&activity["repositories"]["nodes"]);
    if !languages.is_empty() {
        markdown.push_str(&format!("## Repositories by Language\n\n![Languages]({})\n", chart::lines(&languages)));
    }
    let best = days.iter().max_by_key(|day| (day.count, day.date)).filter(|day| day.count > 0);
    let rows = [
        ("Busiest Day", best.map(|day| format!("{}, {}", day.date.format("%-d %b %Y"), day.count)).unwrap_or_default()),
        ("Most Used Language", languages.first().map(|(name, ..)| name.clone()).unwrap_or_default()),
    ];
    let actions = vec![view.action("Back to Profile", "back", Value::Null)];
    Page::new("Activity Charts", kit::detail(&markdown, &rows, actions))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let user = text(preferences, "username").trim().trim_start_matches('@');
    let app = GitHub { user, token: text(preferences, "githubToken").trim() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(date: &str, count: u64) -> Day {
        Day { date: date.parse().unwrap(), count, level: u8::from(count > 0) }
    }

    #[test]
    fn streaks_and_sums() {
        let today = "2026-03-10".parse().unwrap();
        let days = [day("2026-01-01", 50), day("2026-03-04", 1), day("2026-03-05", 2), day("2026-03-06", 3), day("2026-03-07", 0), day("2026-03-08", 1), day("2026-03-09", 1), day("2026-03-10", 0), day("2026-03-11", 9)];
        assert_eq!(stats(&days, today), Stats { month: 8, active: 6, current: 2, longest: 4 });
        assert_eq!(stats(&[], today), Stats::default());
        assert_eq!(stats(&[day("2026-03-09", 0), day("2026-03-10", 4)], today).current, 1);
    }

    #[test]
    fn the_calendar_is_read_and_drawn() {
        let calendar = json!({"weeks": [{"contributionDays": [{"date": "2026-03-02", "contributionCount": 5, "contributionLevel": "FOURTH_QUARTILE"}, {"date": "bad"}, {"date": "2026-03-01"}]}]});
        let days = days(&calendar);
        assert_eq!((days.len(), days[1].level, days[0].count), (2, 4, 0));
        assert!(chart::calendar(&days).starts_with("data:image/svg+xml;base64,") && chart::calendar(&[]).is_empty());
        assert!(chart::columns(&[]).starts_with("data:") && chart::lines(&[("C<&".into(), 0, "#fff".into())]).starts_with("data:"));
    }

    #[test]
    fn months_and_weekdays_are_summed() {
        let days: Vec<Day> = ("2025-03-05".parse::<NaiveDate>().unwrap()).iter_days().take(371).map(|date| Day { date, count: 1, level: 1 }).collect();
        let months = chart::months(&days);
        assert_eq!((months.len(), months[0].clone(), months[11].clone()), (12, ("Apr".into(), 30), ("Mar".into(), 10)));
        assert_eq!(chart::weekdays(&days).iter().map(|(_, n)| n).sum::<u64>(), 371);
    }

    #[test]
    fn languages_are_counted() {
        let nodes = json!([{"primaryLanguage": {"name": "Rust", "color": "#dea584"}}, {"primaryLanguage": null}, {"primaryLanguage": {"name": "Go", "color": "\"/><x"}}, {"primaryLanguage": {"name": "Rust", "color": "#dea584"}}]);
        assert_eq!(languages(&nodes), [("Rust".into(), 2, "#dea584".into()), ("Go".into(), 1, "#8b949e".into())]);
        assert!(valid_name("a-b") && !valid_name("") && !valid_name("a/b") && !valid_name("имя") && !valid_name(&"a".repeat(40)));
        assert_eq!(website("example.com").as_deref(), Some("https://example.com/"));
    }
}
