//! Work logs in Jira Cloud and Jira Server: logging time and looking at a month.
use crate::kit::{self, text, After, App, Fault, Page, Row, Service, View};
use crate::time;
use chrono::{Datelike, NaiveDate, NaiveDateTime, Utc, Weekday};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TOKENS: (&str, &str) = ("Create an API Token", "https://id.atlassian.com/manage-profile/security/api-tokens");
const ODD: &str = "Jira sent an answer this extension does not understand";
const LENGTH_HINT: &str = "Enter a time such as 2h 30m or 45m";

struct Tracker<'a> {
    command: &'a str,
    jira: Result<Jira, Fault>,
    filter: String,
    project: String,
    /// Seconds a day should have.
    goal: i64,
}

#[derive(Clone)]
struct Jira {
    service: Service,
    site: String,
    cloud: bool,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let hours = kit::pref(payload, "dailyHoursThreshold").replace(',', ".").parse::<f64>().ok().filter(|h| (0.0..=24.0).contains(h)).unwrap_or(7.0);
    let app = Tracker {
        command,
        jira: Jira::from(payload),
        filter: kit::pref(payload, "customJQL"),
        project: kit::pref(payload, "defaultProject"),
        goal: (hours * 3600.0) as i64,
    };
    kit::serve(&app, ctx, op, payload, state).await
}

impl Jira {
    fn from(payload: &Value) -> Result<Self, Fault> {
        let cloud = kit::pref(payload, "isJiraCloud") != "server";
        let link = cloud.then_some(TOKENS);
        let title = "Jira Is Not Set Up";
        let missing = "Fill in the address of your Jira, your user name and an API token in the extension settings. Jira Server needs a personal access token.";
        let token = kit::secret(payload, "token", title, missing, link)?;
        let (domain, user) = (kit::pref(payload, "domain"), kit::pref(payload, "username"));
        if domain.is_empty() || cloud && user.is_empty() {
            return Err(Fault::setup(title, missing, link));
        }
        let wrong = "The Jira address in the extension settings is not an address such as your-domain.atlassian.net.";
        let site = kit::base_url(&domain).ok_or_else(|| Fault::setup("Check the Address", wrong, None))?;
        let service = if cloud { Service::basic(&user, &token) } else { Service::new("Authorization", format!("Bearer {token}"), &token).allow_http() };
        Ok(Self { service, site, cloud })
    }

    fn api(&self, rest: &str) -> String {
        format!("{}/rest/api/{}{rest}", self.site, if self.cloud { 3 } else { 2 })
    }

    async fn projects(&self) -> Result<Vec<Value>, Fault> {
        let mut all = vec![];
        if !self.cloud {
            all = kit::listed(&self.service.get(&self.api("/project")).await?, "")?;
        }
        for _ in 0..if self.cloud { 20 } else { 0 } {
            let page = self.service.get(&self.api(&format!("/project/search?maxResults=100&startAt={}", all.len()))).await?;
            let rows = kit::listed(&page, "/values")?;
            let last = page["isLast"] != false || rows.is_empty();
            all.extend(rows);
            if last {
                break;
            }
        }
        Ok(all.iter().map(|p| json!({"id": text(p, "key"), "name": kit::short(text(p, "name"))})).filter(|p| p["id"] != "").collect())
    }

    /// One page of issues, and what to ask the next one with, or `null`.
    async fn issues(&self, jql: &str, next: &Value) -> Result<(Vec<Value>, Value), Fault> {
        if self.cloud {
            let mut body = json!({"jql": jql, "fields": ["summary", "project"], "maxResults": 100});
            if next.is_string() {
                body["nextPageToken"] = next.clone();
            }
            let page = self.service.ask(&self.api("/search/jql"), &body).await?;
            let token = &page["nextPageToken"];
            let more = if page["isLast"] == true || token == next { Value::Null } else { token.clone() };
            return Ok((kit::listed(&page, "/issues")?.iter().map(issue).collect(), more));
        }
        let start = next.as_u64().unwrap_or_default();
        let query = kit::query(&[("jql", jql), ("fields", "summary,project"), ("maxResults", "100"), ("startAt", &start.to_string())]);
        let page = self.service.get(&self.api(&format!("/search?{query}"))).await?;
        let rows = kit::listed(&page, "/issues")?;
        let end = start + rows.len() as u64;
        let more = if rows.is_empty() || end >= page["total"].as_u64().unwrap_or_default() { Value::Null } else { json!(end) };
        Ok((rows.iter().map(issue).collect(), more))
    }

    /// Every work log of one issue.
    async fn logs(&self, issue: &Value) -> Result<Vec<Value>, Fault> {
        let mut all: Vec<Value> = vec![];
        for _ in 0..50 {
            let page = self.service.get(&self.api(&format!("/issue/{}/worklog?maxResults=100&startAt={}", kit::part(text(issue, "key")), all.len()))).await?;
            let rows = kit::listed(&page, "/worklogs")?;
            let empty = rows.is_empty();
            all.extend(rows);
            if empty || all.len() as u64 >= page["total"].as_u64().unwrap_or_default() {
                break;
            }
        }
        Ok(all)
    }

    /// The user's own work logs of a month, the latest first.
    async fn month(&self, first: NaiveDate) -> Result<Vec<Value>, Fault> {
        let me = self.service.get(&self.api("/myself")).await?;
        let name = if self.cloud { "accountId" } else { "name" };
        let me = me[name].as_str().filter(|id| !id.is_empty()).ok_or(ODD)?.to_owned();
        let last = month_end(first);
        // Jira has its own time zone: ask for a day more on both sides, and filter below.
        let jql = format!(
            "worklogDate >= \"{}\" AND worklogDate <= \"{}\" AND worklogAuthor = currentUser()",
            time::plus(first, -1),
            time::plus(last, 1)
        );
        let (mut issues, mut next) = (vec![], Value::Null);
        for _ in 0..20 {
            let (rows, more) = self.issues(&jql, &next).await?;
            issues.extend(rows);
            next = more;
            if next.is_null() {
                break;
            }
        }
        let jobs = issues.iter().cloned().map(|issue| {
            let jira = self.clone();
            async move { jira.logs(&issue).await }
        });
        let mut entries = vec![];
        for (issue, logs) in issues.iter().zip(kit::all(jobs.collect()).await) {
            for log in logs?.iter().filter(|log| log["author"][name] == me.as_str()) {
                let entry = entry(issue, log);
                if day_of(&entry).is_some_and(|day| (first..=last).contains(&day)) {
                    entries.push(entry);
                }
            }
        }
        entries.sort_by_key(|entry| std::cmp::Reverse(time::parse_moment(text(entry, "started"))));
        Ok(entries)
    }
}

fn issue(raw: &Value) -> Value {
    let project = &raw["fields"]["project"];
    json!({"key": raw["key"], "summary": kit::short(text(&raw["fields"], "summary")), "project": text(project, "name"), "projectKey": text(project, "key")})
}

fn entry(issue: &Value, log: &Value) -> Value {
    json!({
        "id": kit::id(&log["id"]), "issue": issue, "seconds": log["timeSpentSeconds"].as_i64().unwrap_or_default(),
        "started": log["started"], "comment": ui::bounded(words(&log["comment"]).trim(), 20_000), "author": text(&log["author"], "displayName"),
    })
}

/// The day of a work log on this computer's calendar.
fn day_of(entry: &Value) -> Option<NaiveDate> {
    time::parse_moment(text(entry, "started")).map(|moment| time::at(moment).date())
}

/// The text of a comment, which Jira Cloud sends as a tree of blocks.
fn words(comment: &Value) -> String {
    match comment {
        Value::String(plain) => plain.clone(),
        Value::Object(node) => {
            let kind = text(comment, "type");
            if kind == "hardBreak" {
                return "\n".into();
            }
            let mut said = text(comment, "text").to_owned();
            said.extend(kit::array(node.get("content").unwrap_or(&Value::Null)).iter().map(words));
            if matches!(kind, "paragraph" | "heading" | "codeBlock") {
                said.push('\n');
            }
            said
        }
        _ => String::new(),
    }
}

/// A comment the way this Jira wants it.
fn comment(typed: &str, cloud: bool) -> Value {
    if !cloud {
        return json!(typed);
    }
    let block = |line: &str| json!({"type": "paragraph", "content": if line.is_empty() { json!([]) } else { json!([{"type": "text", "text": line}]) }});
    let blocks: Vec<Value> = if typed.is_empty() { vec![] } else { typed.lines().map(block).collect() };
    json!({"type": "doc", "version": 1, "content": blocks})
}

/// `2h 30m 10s` in seconds.
fn seconds(typed: &str) -> Option<i64> {
    let typed: String = typed.to_lowercase().split_whitespace().collect();
    let (mut total, mut rest) = (0i64, typed.as_str());
    for (unit, worth) in [('h', 3600i64), ('m', 60), ('s', 1)] {
        if let Some((number, after)) = rest.split_once(unit) {
            if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            total = total.checked_add(number.parse::<i64>().ok()?.checked_mul(worth)?)?;
            rest = after;
        }
    }
    (rest.is_empty() && total > 0 && total < 10_000 * 3600).then_some(total)
}

fn length(seconds: i64) -> String {
    let parts = [(seconds / 3600, 'h'), (seconds / 60 % 60, 'm'), (seconds % 60, 's')];
    let parts: Vec<String> = parts.iter().filter(|(n, _)| *n > 0).map(|(n, unit)| format!("{n}{unit}")).collect();
    if parts.is_empty() { "0m".into() } else { parts.join(" ") }
}

fn quoted(raw: &str) -> String {
    format!("\"{}\"", raw.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The filter and the order of a query. An `ORDER BY` inside quotes is text.
fn split_order(jql: &str) -> (&str, &str) {
    let (mut quote, mut escaped) = (None, false);
    for (index, sign) in jql.char_indices() {
        match (quote, sign) {
            _ if escaped => escaped = false,
            (Some(_), '\\') => escaped = true,
            (Some(open), sign) if sign == open => quote = None,
            (None, '"' | '\'') => quote = Some(sign),
            (None, 'o' | 'O') => {
                let before = jql[..index].chars().next_back().is_none_or(|c| c.is_whitespace() || c == ')');
                let mut next = jql[index..].split_whitespace();
                let order = next.next().is_some_and(|w| w.eq_ignore_ascii_case("order")) && next.next().is_some_and(|w| w.eq_ignore_ascii_case("by"));
                if before && order {
                    return (jql[..index].trim(), jql[index..].trim());
                }
            }
            _ => {}
        }
    }
    (jql.trim(), "")
}

/// The issues of a project that pass the user's filter and contain the typed words.
fn issue_query(project: &str, filter: &str, typed: &str) -> String {
    let (filter, order) = split_order(filter);
    let mut parts = vec![format!("project = {}", quoted(project))];
    if !filter.is_empty() {
        parts.push(format!("({filter})"));
    }
    // Only words: the search language of Jira gives other signs a meaning.
    let typed: Vec<String> = typed.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| format!("{w}*")).collect();
    if !typed.is_empty() {
        parts.push(format!("summary ~ {}", quoted(&typed.join(" "))));
    }
    format!("{} {}", parts.join(" AND "), if order.is_empty() { "ORDER BY key ASC" } else { order })
}

/// A complete issue key such as `AB-12`.
fn issue_key(typed: &str) -> Option<String> {
    let typed = typed.trim().to_uppercase();
    let (project, number) = typed.rsplit_once('-')?;
    let named = project.starts_with(|c: char| c.is_ascii_uppercase()) && project.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    (named && !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then_some(typed)
}

fn this_month() -> NaiveDate {
    let today = time::now().date();
    today.with_day(1).unwrap_or(today)
}

fn month_end(first: NaiveDate) -> NaiveDate {
    time::plus(moved(first, 1), -1)
}

/// The first day of the month before or after.
fn moved(first: NaiveDate, by: i32) -> NaiveDate {
    let index = first.year() * 12 + first.month0() as i32 + by;
    NaiveDate::from_ymd_opt(index.div_euclid(12), index.rem_euclid(12) as u32 + 1, 1).unwrap_or(first)
}

fn month_of(screen: &Value) -> NaiveDate {
    text(screen, "month").parse().unwrap_or_else(|_| this_month())
}

/// What was typed into the search of the month: hours of a day, or words.
enum Search {
    Hours(char, f64),
    Words(Vec<String>),
}

fn search(typed: &str) -> Search {
    let typed = typed.trim().to_lowercase();
    let sign = typed.chars().next().filter(|c| "<>=".contains(*c));
    let number = typed.trim_start_matches(['<', '>', '=']).trim().trim_end_matches('h').replace(',', ".");
    match number.parse::<f64>() {
        Ok(hours) if hours.is_finite() => Search::Hours(sign.unwrap_or('='), hours),
        _ => Search::Words(typed.split_whitespace().map(str::to_owned).collect()),
    }
}

impl Search {
    fn day(&self, seconds: i64) -> bool {
        let hours = seconds as f64 / 3600.0;
        match self {
            Self::Hours('<', limit) => hours < *limit,
            Self::Hours('>', limit) => hours > *limit,
            Self::Hours(_, limit) => (hours - limit).abs() < 0.05,
            Self::Words(_) => true,
        }
    }

    fn entry(&self, entry: &Value) -> bool {
        let Self::Words(words) = self else { return true };
        let issue = &entry["issue"];
        let place = format!("{} {} {} {}", text(issue, "key"), text(issue, "summary"), text(issue, "project"), text(entry, "comment")).to_lowercase();
        words.iter().all(|word| place.contains(word))
    }

    fn plain(&self) -> bool {
        matches!(self, Self::Words(words) if words.is_empty())
    }
}

impl App for Tracker<'_> {
    fn home(&self, _: &Value) -> Value {
        match self.command {
            "viewLoggedTime" => json!({"kind": "month", "local": true, "month": this_month().to_string()}),
            _ => json!({"kind": "issues", "server": true}),
        }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let jira = self.jira.as_ref().map_err(Clone::clone)?;
        match text(screen, "kind") {
            "month" => screen["rows"] = json!(jira.month(month_of(screen)).await?),
            "issues" => {
                if screen["projects"].is_null() {
                    let projects = jira.projects().await?;
                    let wanted = projects.iter().find(|p| text(p, "id").eq_ignore_ascii_case(&self.project)).or(projects.first());
                    screen["project"] = wanted.map(|p| p["id"].clone()).unwrap_or_default();
                    screen["projects"] = json!(projects);
                }
                let typed = text(screen, "query").to_owned();
                if let Some(key) = issue_key(&typed) {
                    screen["more"] = Value::Null;
                    let found = jira.service.get(&jira.api(&format!("/issue/{key}?fields=summary,project"))).await;
                    screen["rows"] = match found {
                        Ok(found) if found["key"].is_string() => json!([issue(&found)]),
                        Err(fault) if fault.status == 404 => json!([]),
                        other => return Err(other.err().unwrap_or_else(|| ODD.into())),
                    };
                    return Ok(());
                }
                if text(screen, "project").is_empty() {
                    screen["rows"] = json!([]);
                    return Ok(());
                }
                let appending = screen["appending"] == true;
                let next = if appending { screen["more"].clone() } else { Value::Null };
                let (found, more) = jira.issues(&issue_query(text(screen, "project"), &self.filter, &typed), &next).await?;
                let mut rows = if appending { kit::array(&screen["rows"]).to_vec() } else { vec![] };
                let fresh: Vec<Value> = found.into_iter().filter(|issue| !rows.iter().any(|row| row["key"] == issue["key"])).collect();
                rows.extend(fresh);
                screen["rows"] = json!(rows);
                screen["more"] = more;
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "month" => self.month(screen, view),
            "log" => form(screen, view),
            _ => self.issues(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let jira = self.jira.as_ref().map_err(Clone::clone)?;
        match verb {
            "month" => {
                let first = match data.as_i64() {
                    Some(by) => moved(month_of(screen), by as i32),
                    None => this_month(),
                };
                screen["month"] = json!(first.to_string());
                screen["shown"] = Value::Null;
                Ok(After::Reload)
            }
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                Ok(After::Redraw)
            }
            "save" => save(jira, payload, screen).await,
            "delete" => {
                let (key, id) = (text(&data["issue"], "key"), text(&data, "id"));
                let what = format!("{} on {key} will be removed from Jira.", length(data["seconds"].as_i64().unwrap_or_default()));
                if !kit::confirm(ctx, "Delete this work log?", &what, "Delete").await? {
                    return Ok(After::Stay);
                }
                let url = jira.api(&format!("/issue/{}/worklog/{}?notifyUsers=false", kit::part(key), kit::part(id)));
                jira.service.send(Method::DELETE, &url, None).await?;
                Ok(After::Changed("Work Log Deleted".into(), key.to_owned()))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

/// The moment typed into the date field. A day alone gets the present time of day.
fn moment(typed: &str, now: NaiveDateTime) -> Option<String> {
    let (day, clock) = if typed.is_empty() { (now.date(), None) } else { time::typed_day(typed)? };
    let moment = time::moment(day.and_time(clock.unwrap_or(now.time())));
    Some(moment.format("%Y-%m-%dT%H:%M:%S.000+0000").to_string())
}

async fn save(jira: &Jira, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let old = &screen["entry"];
    let typed = kit::entry(payload, "startedAt");
    // Seconds are not in the field: an untouched date stays as it is.
    let started = if old.is_object() && typed == time::field_date(text(old, "started")) {
        Some(text(old, "started").to_owned())
    } else {
        moment(typed, time::now())
    };
    let spent = seconds(kit::entry(payload, "timeSpent"));
    let mut wrong = vec![];
    if started.is_none() {
        wrong.push(("startedAt", format!("Enter {}", time::DAY_HINT)));
    }
    if spent.is_none() {
        wrong.push(("timeSpent", LENGTH_HINT.into()));
    }
    let (Some(started), Some(spent)) = (started, spent) else {
        return Err(kit::invalid(screen, payload, &wrong));
    };
    let mut body = json!({"timeSpentSeconds": spent, "started": started});
    let said = kit::entry(payload, "description");
    // An unchanged comment keeps the formatting it has in Jira.
    if said != text(old, "comment") {
        body["comment"] = comment(said, jira.cloud);
    }
    let key = text(&screen["issue"], "key").to_owned();
    let url = jira.api(&format!("/issue/{}/worklog", kit::part(&key)));
    if old.is_object() {
        let url = format!("{url}/{}?notifyUsers=false", kit::part(text(old, "id")));
        jira.service.send(Method::PUT, &url, Some(body)).await?;
        return Ok(After::Done("Work Log Changed".into(), format!("{} on {key}", length(spent))));
    }
    jira.service.send(Method::POST, &format!("{url}?notifyUsers=false"), Some(body)).await?;
    Ok(After::Done("Time Logged".into(), format!("{} on {key}", length(spent))))
}

fn form(screen: &Value, view: &mut View) -> Page {
    let (issue, old) = (&screen["issue"], &screen["entry"]);
    let edit = old.is_object();
    let send = view.submit(if edit { "Save Work Log" } else { "Log Time" }, "save", Value::Null);
    let day = match (edit, screen["day"].as_str()) {
        (true, _) => time::field_date(text(old, "started")),
        (_, Some(day)) => day.to_owned(),
        _ => time::field_date(&time::iso(Utc::now())),
    };
    let spent = if edit { length(old["seconds"].as_i64().unwrap_or_default()) } else { String::new() };
    let fields = vec![
        kit::describe("Issue", &format!("{}: {}", text(issue, "key"), text(issue, "summary"))),
        kit::field("TextField", "timeSpent", "Time", screen, json!(spent), json!({"required": true, "placeholder": "2h 30m"})),
        kit::date_field("startedAt", "Started", screen, &day),
        kit::field("TextArea", "description", "Description", screen, json!(text(old, "comment")), json!({"placeholder": "What was done"})),
    ];
    Page::new(if edit { "Edit Work Log" } else { "Log Time" }, kit::form(fields, vec![send]))
}

impl Tracker<'_> {
    fn browse(&self, key: &str) -> String {
        format!("{}/browse/{}", self.jira.as_ref().map(|j| j.site.as_str()).unwrap_or_default(), kit::part(key))
    }

    fn issues(&self, screen: &Value, view: &mut View) -> Page {
        let refresh = kit::refresh(view);
        let mut rows = vec![];
        for issue in kit::array(&screen["rows"]) {
            let key = text(issue, "key");
            let actions = vec![
                view.action("Log Time", "push", json!({"kind": "log", "issue": issue, "day": screen["day"]})),
                view.action("Open in Jira", "open", self.browse(key)),
                kit::copy(view, "Copy Issue Key", key, "Issue key copied"),
                refresh.clone(),
            ];
            let accessories = vec![kit::note(kit::short(text(issue, "project")))];
            rows.push(Row { id: key, title: text(issue, "summary"), subtitle: key, icon: kit::icon("check-list", "secondarytext"), accessories, actions, ..Row::default() }.build());
        }
        let projects = kit::pairs(&screen["projects"], "name");
        let (title, message) = if projects.is_empty() { ("No Projects", "Your Jira account cannot see any project.") } else { ("No Issues Found", "Try other words, another project or a complete key such as AB-12.") };
        let mut root = kit::list(kit::rows_or(rows, title, message, &[refresh]), kit::searched("Search summaries, or type a key such as AB-12", screen));
        if !projects.is_empty() {
            let options: Vec<(&str, &str)> = projects.iter().map(|(id, name)| (id.as_str(), name.as_str())).collect();
            root["props"]["searchBarAccessory"] = kit::choice(view, "Project", "project", text(screen, "project"), true, &options);
        }
        Page::new(screen["day"].as_str().map_or_else(|| "Log Time".to_owned(), |day| format!("Log Time for {day}")), root)
    }

    fn month(&self, screen: &Value, view: &mut View) -> Page {
        let (first, today) = (month_of(screen), time::now().date());
        let mut common = vec![view.action("Previous Month", "month", json!(-1))];
        if first < this_month() {
            common.push(view.action("Next Month", "month", json!(1)));
            common.push(view.action("Current Month", "month", Value::Null));
        }
        common.push(kit::refresh(view));
        let detailed = screen["details"] == true;
        let details = view.action(if detailed { "Hide Details" } else { "Show Details" }, "details", Value::Null);
        kit::key(view, "d");
        let entries = kit::array(&screen["rows"]);
        let search = search(text(screen, "query"));
        let (mut sections, mut count, mut total, mut more) = (vec![], 0, 0, false);
        let mut day = month_end(first).min(today);
        while day >= first {
            let of_day: Vec<&Value> = entries.iter().filter(|entry| day_of(entry) == Some(day)).collect();
            let spent: i64 = of_day.iter().map(|entry| entry["seconds"].as_i64().unwrap_or_default()).sum();
            let (this, idle) = (day, matches!(day.weekday(), Weekday::Sat | Weekday::Sun) && of_day.is_empty());
            day = time::plus(day, -1);
            if idle || !search.day(spent) {
                continue;
            }
            let found: Vec<&Value> = of_day.into_iter().filter(|entry| search.entry(entry)).collect();
            if found.is_empty() && matches!(search, Search::Words(_)) && !search.plain() {
                continue;
            }
            if count >= kit::shown(screen) {
                more = true;
                break;
            }
            total += found.iter().map(|entry| entry["seconds"].as_i64().unwrap_or_default()).sum::<i64>();
            let mut rows: Vec<Value> = found.into_iter().map(|entry| self.entry(view, entry, &details, &common)).collect();
            if spent < self.goal && matches!(search, Search::Hours(..)) | search.plain() {
                let mut actions = vec![view.action("Log Time for This Day", "push", json!({"kind": "issues", "server": true, "day": this.to_string()}))];
                actions.extend(common.iter().cloned());
                let subtitle = format!("{} logged, {} to go", length(spent), length(self.goal - spent));
                rows.push(Row { id: &format!("day-{this}"), title: "Log Time for This Day", subtitle: &subtitle, icon: kit::icon("plus", "orange"), actions, ..Row::default() }.build());
            }
            count += rows.len();
            let mut section = ui::section(&time::day_title(this, today), rows);
            section["props"]["subtitle"] = json!(length(spent));
            sections.push(section);
        }
        if !sections.is_empty() && !more {
            let row = Row { id: "total", title: "Total for Month", subtitle: &length(total), icon: kit::icon("clock", "secondarytext"), actions: common.clone(), ..Row::default() };
            sections.push(ui::section("Summary", vec![row.build()]));
        }
        let mut props = kit::local("Search, or filter days by hours: <5, >7, =8", more);
        props["isShowingDetail"] = json!(detailed);
        let rows = kit::rows_or(sections, "No Work Logs Found", "Try another month or search.", &common);
        Page::new(format!("Logged Time, {}", first.format("%B %Y")), kit::list(rows, props))
    }

    fn entry(&self, view: &mut View, entry: &Value, details: &str, common: &[String]) -> Value {
        let issue = &entry["issue"];
        let day = day_of(entry).map(|day| day.to_string());
        let (key, spent) = (text(issue, "key"), length(entry["seconds"].as_i64().unwrap_or_default()));
        let mut actions = vec![
            view.action("Open in Jira", "open", self.browse(key)),
            view.action("Edit Work Log", "push", json!({"kind": "log", "issue": issue, "entry": entry})),
        ];
        kit::key(view, "e");
        actions.push(view.action("Log More Time on This Issue", "push", json!({"kind": "log", "issue": issue, "day": day})));
        actions.push(view.action("Log Time on Another Issue", "push", json!({"kind": "issues", "server": true, "day": day})));
        actions.push(details.to_owned());
        actions.push(kit::copy(view, "Copy Issue Key", key, "Issue key copied"));
        actions.push(kit::danger(view, "Delete Work Log", "delete", entry.clone()));
        actions.extend(common.iter().cloned());
        let mut item = Row {
            id: &format!("{key}-{}", text(entry, "id")),
            title: key,
            subtitle: text(issue, "summary"),
            icon: kit::icon("clock", "secondarytext"),
            accessories: vec![kit::note(spent.clone())],
            actions,
            ..Row::default()
        }
        .build();
        let facts = [
            ("Issue", key.to_owned()),
            ("Summary", text(issue, "summary").to_owned()),
            ("Project", text(issue, "project").to_owned()),
            ("Project Key", text(issue, "projectKey").to_owned()),
            ("Time", spent),
            ("Started", time::parse_moment(text(entry, "started")).map_or_else(String::new, |t| kit::stamp(&time::iso(t)))),
            ("Logged By", text(entry, "author").to_owned()),
        ];
        kit::aside(&mut item, &kit::prose(&ui::bounded(text(entry, "comment"), 4000)), &facts);
        item
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_are_read_and_written() {
        assert_eq!((seconds("2h 30m"), seconds(" 45M "), seconds("1h30m10s"), seconds("90m")), (Some(9000), Some(2700), Some(5410), Some(5400)));
        for bad in ["", "0m", "2", "m", "30m 2h", "1.5h", "2ч", "99999999999999999999h", "-1h", "1h1h"] {
            assert_eq!(seconds(bad), None, "{bad}");
        }
        assert_eq!((length(5410), length(0), length(86400)), ("1h 30m 10s".into(), "0m".into(), "24h".into()));
    }

    #[test]
    fn the_own_filter_and_order_are_kept() {
        assert_eq!(issue_query("A\"B", "", ""), "project = \"A\\\"B\" ORDER BY key ASC");
        assert_eq!(issue_query("AB", "status = Open OR a = b order  by created DESC", ""), "project = \"AB\" AND (status = Open OR a = b) order  by created DESC");
        assert_eq!(issue_query("AB", "summary ~ \"x \\\" order by y\"", ""), "project = \"AB\" AND (summary ~ \"x \\\" order by y\") ORDER BY key ASC");
        assert_eq!(issue_query("AB", "ORDER BY rank", "вход, \"x\""), "project = \"AB\" AND summary ~ \"вход* x*\" ORDER BY rank");
        assert_eq!(split_order("border by = 1"), ("border by = 1", ""));
    }

    #[test]
    fn keys_are_told_from_words() {
        assert_eq!(issue_key(" ab_2-12 ").as_deref(), Some("AB_2-12"));
        for bad in ["ab", "ab-", "-1", "a b-1", "ж-1", "1a-2"] {
            assert_eq!(issue_key(bad), None, "{bad}");
        }
    }

    #[test]
    fn comments_go_there_and_back() {
        let typed = "Первая 😀\n\nвторая";
        assert_eq!(words(&comment(typed, true)).trim_end(), typed);
        assert_eq!((comment(typed, false), words(&json!("x"))), (json!(typed), "x".into()));
        assert_eq!(words(&json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "a"}, {"type": "hardBreak"}, {"type": "text", "text": "b"}]}]})), "a\nb\n");
        assert_eq!(words(&json!(7)), "");
    }

    #[test]
    fn months_and_days() {
        let day = |raw: &str| raw.parse::<NaiveDate>().unwrap();
        assert_eq!((moved(day("2026-01-01"), -1), moved(day("2026-12-01"), 1), month_end(day("2028-02-01"))), (day("2025-12-01"), day("2027-01-01"), day("2028-02-29")));
        let now = day("2026-05-24").and_hms_opt(9, 30, 5).unwrap();
        assert!(moment("2026-05-20", now).unwrap().ends_with(":05.000+0000"));
        assert_eq!(moment("нет", now), None);
    }

    #[test]
    fn a_search_is_hours_or_words() {
        assert!(search("<5").day(4 * 3600) && !search("<5").day(5 * 3600));
        assert!(search("> 7,5").day(8 * 3600) && search("=8").day(8 * 3600 + 60) && search("8h").day(8 * 3600));
        let entry = json!({"issue": {"key": "AB-1", "summary": "Вход"}, "comment": "Fix"});
        assert!(search("вход fix").entry(&entry) && !search("выход").entry(&entry) && search(" ").plain());
    }
}
