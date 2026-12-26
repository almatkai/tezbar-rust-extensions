//! Requests to awork in the name of the signed-in user, and what is kept of the answers.
use crate::{
    kit::{self, text, Fault},
    signin::Provider,
};
use chrono::{DateTime, Days, Local, NaiveTime, SecondsFormat, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{
    ui,
    web::{self, Body, Reply, Request},
};
use tokio::sync::Mutex;

pub const SERVICE: &str = "awork";
const API: &str = "https://api.awork.com/api/v1";
/// Rows of a list, and of a menu that holds everything.
const PAGE: u64 = 100;
const ALL: &str = "1000";
const LARGE: usize = 24 * 1024 * 1024;

pub const SIGN_IN: Provider = Provider {
    service: SERVICE,
    authorize: "https://api.awork.com/api/v1/accounts/authorize",
    token: "https://api.awork.com/api/v1/accounts/token",
    scope: "offline_access",
    id: "clientId",
    secret: "clientSecret",
    redirect: "redirectUrl",
    register: ("How to Make an Application", "https://developers.awork.com/"),
};

/// Value, title, and whether the view shows only what is assigned to the user.
pub const VIEWS: [(&str, &str); 3] = [("new", "New Tasks"), ("my-tasks", "My Tasks"), ("private", "Private Tasks")];

/// An id of awork, which may become part of an address.
pub fn id(value: &Value) -> Option<String> {
    let id = value.as_str()?.trim();
    let fits = id.len() == 36 && id.bytes().enumerate().all(|(at, b)| if matches!(at, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() });
    fits.then(|| id.to_lowercase())
}

/// An id of awork or an empty string.
pub fn known(value: &Value) -> String {
    id(value).unwrap_or_default()
}

/// The part of a page's address that names a project or a task: its short key, or else its id.
fn name_of(key: &Value, id: &str) -> String {
    let key = kit::show(key);
    if key.is_empty() { id.to_owned() } else { key }
}

pub fn project(raw: &Value) -> Option<Value> {
    let id = id(&raw["id"])?;
    Some(json!({
        "page": name_of(&raw["projectKey"], &id), "id": id, "name": kit::show(&raw["name"]), "key": kit::show(&raw["projectKey"]),
        "company": kit::show(&raw["company"]["name"]), "status": kit::show(&raw["projectStatus"]["type"]), "billable": raw["isBillableByDefault"].as_bool(),
    }))
}

pub fn task(raw: &Value) -> Option<Value> {
    let id = id(&raw["id"])?;
    let project = known(&raw["projectId"]);
    let blank = raw["taskStatus"]["icon"] == "circle_without_color";
    // Private tasks are never billable. Without the project its default is not known yet.
    let billable = if project.is_empty() { Some(false) } else { raw["project"]["isBillableByDefault"].as_bool() };
    Some(json!({
        "page": name_of(&raw["taskIdentifier"], &id), "id": id, "name": kit::show(&raw["name"]), "key": kit::show(&raw["taskIdentifier"]),
        "project": project, "project_name": kit::show(&raw["project"]["name"]), "type": known(&raw["typeOfWorkId"]),
        "parent": known(&raw["parentId"]), "status": if blank { "blank".into() } else { kit::show(&raw["taskStatus"]["type"]) }, "billable": billable,
    }))
}

/// Adds an entry to a menu made of ids and names. Two people with one name must stay apart,
/// because the form knows them only by it.
pub fn add(options: &mut Vec<Value>, id: &str, name: &str) {
    let name = if name.is_empty() { "Unnamed" } else { name };
    let mut title = name.to_owned();
    let mut number = 2;
    while options.iter().any(|taken| taken[1] == title.as_str()) {
        title = format!("{name} ({number})");
        number += 1;
    }
    options.push(json!([id, title]));
}

fn options(rows: &[Value], id_of: &str, name: impl Fn(&Value) -> String) -> Vec<Value> {
    let mut out = vec![];
    for row in rows {
        if let Some(id) = id(&row[id_of]) {
            add(&mut out, &id, &name(row));
        }
    }
    out
}

fn ordered(mut rows: Vec<Value>) -> Vec<Value> {
    rows.sort_by(|a, b| a["order"].as_f64().unwrap_or_default().total_cmp(&b["order"].as_f64().unwrap_or_default()));
    rows
}

pub fn person(raw: &Value) -> String {
    format!("{} {}", kit::show(&raw["firstName"]), kit::show(&raw["lastName"])).trim().to_owned()
}

/// Text inside a filter of awork.
fn quoted(raw: &str) -> String {
    raw.replace('\'', "''")
}

fn joined(parts: &[String]) -> String {
    parts.iter().filter(|part| !part.is_empty()).cloned().collect::<Vec<_>>().join(" and ")
}

fn project_filter(search: &str, closed: bool) -> String {
    let words = quoted(search);
    let search = if search.is_empty() {
        String::new()
    } else if let Some(id) = id(&json!(search)) {
        format!("id eq guid'{id}'")
    } else {
        format!("(substringof('{words}',name) or projectKey eq '{words}')")
    };
    joined(&[if closed { String::new() } else { "projectStatus/type ne 'closed'".into() }, search])
}

/// Path and query of a list of tasks. `filter` is empty, one of `VIEWS` or the id of a project.
fn task_query(filter: &str, search: &str, done: bool, now: DateTime<Local>) -> (String, Vec<(&'static str, String)>) {
    let view = VIEWS.iter().any(|(name, _)| *name == filter);
    let path = match filter {
        "" => "me/allavailabletasks".to_owned(),
        "private" => "me/privatetasks".into(),
        _ if view => "me/assignedtasks".into(),
        project => format!("projects/{project}/projecttasks"),
    };
    let words = quoted(search);
    let search = if search.is_empty() {
        String::new()
    } else if let Some(id) = id(&json!(search)) {
        format!("id eq guid'{id}'")
    } else if filter == "private" {
        format!("substringof('{words}',name)")
    } else {
        format!("(substringof('{words}',name) or substringof('{words}',project/name) or substringof('{words}', taskIdentifier))")
    };
    // A named view shows only open tasks, whatever the settings say.
    let open = if done && !view { String::new() } else { "taskStatus/type ne 'done'".into() };
    let running = if view && filter != "private" { "project/projectStatus/type ne 'closed'".into() } else { String::new() };
    let mut query = vec![("filterby", joined(&[open, running, search]))];
    if filter == "new" {
        // Today and the six days before it, in the time of this computer.
        let first = now.date_naive().checked_sub_days(Days::new(6)).and_then(|day| day.and_time(NaiveTime::MIN).and_local_timezone(Local).earliest()).unwrap_or(now);
        let stamp = |at: DateTime<Local>| at.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true);
        query.extend([("assignedOnFrom", stamp(first)), ("assignedOnTo", stamp(now))]);
    }
    query.retain(|(_, value)| !value.is_empty());
    (path, query)
}

/// What awork says about a refused change.
fn reason(reply: &Reply) -> Fault {
    let answer = reply.json().unwrap_or_default();
    let said = ["description", "message", "title"].iter().map(|name| ui::clean_line(&kit::show(&answer[*name]), 400)).find(|said| !said.is_empty());
    match said {
        Some(said) if reply.status < 500 => Fault { status: reply.status, ..Fault::titled("awork Refused This", said) },
        _ => kit::refused(reply.status, SERVICE),
    }
}

pub struct Awork<'a> {
    ctx: &'a ExtensionContext,
    pub preferences: &'a Value,
    token: Mutex<String>,
}

impl<'a> Awork<'a> {
    /// `None` when the user has to sign in first.
    pub async fn open(ctx: &'a ExtensionContext, preferences: &'a Value) -> Result<Option<Self>, Fault> {
        Ok(SIGN_IN.token(ctx, preferences, "").await?.map(|token| Self { ctx, preferences, token: Mutex::new(token) }))
    }

    /// For places that cannot show the sign-in.
    pub async fn signed_in(ctx: &'a ExtensionContext, preferences: &'a Value) -> Result<Self, Fault> {
        Self::open(ctx, preferences).await?.ok_or_else(|| Fault::titled("Not Signed In", "Open the command Search Projects to sign in to awork."))
    }

    async fn token(&self) -> String {
        self.token.lock().await.clone()
    }

    /// A new token instead of one that was refused. Several requests may ask for it at once.
    async fn renew(&self, refused: &str) -> Result<(), Fault> {
        let mut token = self.token.lock().await;
        if *token == refused {
            let signed_out = || Fault { status: 401, ..Fault::titled("Signed Out", "awork no longer accepts the saved sign-in. Refresh to sign in again.") };
            *token = SIGN_IN.token(self.ctx, self.preferences, refused).await?.ok_or_else(signed_out)?;
        }
        Ok(())
    }

    /// Paths are made only of fixed text and checked ids.
    async fn read(&self, path: &str, query: &[(&str, &str)]) -> Result<Reply, Fault> {
        let url = if query.is_empty() { format!("{API}/{path}") } else { kit::address(&format!("{API}/{path}"), query) };
        let mut token = self.token().await;
        let mut reply = kit::read(|| Request::get(&url).bearer(&token).limit(LARGE).timeout(20)).await?;
        if reply.status == 401 {
            self.renew(&token).await?;
            token = self.token().await;
            reply = kit::read(|| Request::get(&url).bearer(&token).limit(LARGE).timeout(20)).await?;
        }
        Ok(reply)
    }

    pub async fn get(&self, path: &str) -> Result<Value, Fault> {
        kit::judge(&self.read(path, &[]).await?, SERVICE)
    }

    async fn list(&self, path: &str, query: &[(&str, &str)]) -> Result<Vec<Value>, Fault> {
        kit::rows(&kit::judge(&self.read(path, query).await?, SERVICE)?, SERVICE)
    }

    /// One page of a list, and whether another follows.
    async fn page(&self, path: &str, mut query: Vec<(&str, String)>, page: u64) -> Result<(Vec<Value>, bool), Fault> {
        query.extend([("page", page.to_string()), ("pageSize", PAGE.to_string())]);
        let query: Vec<(&str, &str)> = query.iter().map(|(name, value)| (*name, value.as_str())).collect();
        let reply = self.read(path, &query).await?;
        let total = reply.header("aw-totalitems").and_then(|total| total.trim().parse::<u64>().ok()).unwrap_or_default();
        Ok((kit::rows(&kit::judge(&reply, SERVICE)?, SERVICE)?, total > PAGE.saturating_mul(page)))
    }

    pub async fn projects(&self, search: &str, page: u64) -> Result<(Vec<Value>, bool), Fault> {
        let filter = project_filter(search, self.preferences["showDoneProjects"] == true);
        let mut query = vec![("orderby", "updatedOn desc".to_owned())];
        if !filter.is_empty() {
            query.push(("filterby", filter));
        }
        let (rows, more) = self.page("projects", query, page).await?;
        Ok((rows.iter().filter_map(project).collect(), more))
    }

    pub async fn tasks(&self, filter: &str, search: &str, page: u64) -> Result<(Vec<Value>, bool), Fault> {
        let (path, query) = task_query(filter, search, self.preferences["showDoneTasks"] == true, Local::now());
        let (rows, more) = self.page(&path, query, page).await?;
        let fits = |task: &Value| match filter {
            "private" => text(task, "project").is_empty(),
            "" | "new" | "my-tasks" => true,
            project => text(task, "project") == project,
        };
        Ok((rows.iter().filter_map(task).filter(fits).collect(), more))
    }

    /// The projects for a menu.
    pub async fn all_projects(&self) -> Result<Vec<Value>, Fault> {
        let filter = project_filter("", self.preferences["showDoneProjects"] == true);
        let mut query = vec![("page", "1"), ("pageSize", ALL), ("orderby", "updatedOn desc")];
        if !filter.is_empty() {
            query.push(("filterby", &filter));
        }
        Ok(self.list("projects", &query).await?.iter().filter_map(project).collect())
    }

    /// The tasks for a menu. `filter` as in `task_query`.
    pub async fn all_tasks(&self, filter: &str, done: bool) -> Result<Vec<Value>, Fault> {
        // "private" stands here for the list itself and not for the view, which differs only in done tasks.
        let done = done || self.preferences["showDoneTasks"] == true;
        let (path, query) = task_query(filter, "", done, Local::now());
        let mut query: Vec<(&str, &str)> = query.iter().map(|(name, value)| (*name, value.as_str())).filter(|_| !done).collect();
        query.extend([("page", "1"), ("pageSize", ALL)]);
        Ok(self.list(&path, &query).await?.iter().filter_map(task).collect())
    }

    /// Ids and names of the types of work.
    pub async fn types(&self) -> Result<Vec<Value>, Fault> {
        let rows = self.list("typeofwork", &[("OrderBy", "name")]).await?;
        Ok(options(&rows, "id", |row| kit::show(&row["name"])))
    }

    /// The states a task of the project can have, or those of private tasks.
    pub async fn statuses(&self, project: &str) -> Result<Vec<Value>, Fault> {
        let rows = if project.is_empty() {
            self.list("me/privatetasks/taskstatuses", &[("pageSize", ALL), ("orderby", "order asc")]).await?
        } else {
            self.list(&format!("projects/{project}/taskstatuses"), &[]).await?
        };
        Ok(options(&ordered(rows), "id", |row| kit::show(&row["name"])))
    }

    pub async fn lists(&self, project: &str) -> Result<Vec<Value>, Fault> {
        let rows = self.list(&format!("projects/{project}/tasklists"), &[("pageSize", ALL), ("orderby", "order asc")]).await?;
        let rows: Vec<Value> = rows.into_iter().filter(|list| list["isArchived"] != true).collect();
        Ok(options(&rows, "id", |row| kit::show(&row["name"])))
    }

    pub async fn members(&self, project: &str) -> Result<Vec<Value>, Fault> {
        let mut rows = self.list(&format!("projects/{project}/members"), &[("pageSize", ALL)]).await?;
        rows.retain(|member| member["isDeactivated"] != true);
        rows.sort_by_key(|member| person(member).to_lowercase());
        Ok(options(&rows, "userId", person))
    }

    /// Id of the user and address of the workspace. They are kept, because they hardly change.
    pub async fn account(&self) -> Result<Value, Fault> {
        let saved = saved_account(self.ctx, self.preferences).await;
        if saved.is_object() {
            return Ok(saved);
        }
        let me = self.get("users/me").await?;
        let site = web::safe_link(text(&me["workspace"], "url")).filter(|url| url.starts_with("https://"));
        let (Some(user), Some(site)) = (id(&me["id"]), site) else { return Err(kit::unreadable(SERVICE)) };
        let account = json!({"client": self.preferences["clientId"], "user": user, "site": site.trim_end_matches('/')});
        kit::save(self.ctx, "account", account.clone()).await?;
        Ok(account)
    }

    /// A change. It is sent again only when awork turned the first one away because of the token.
    pub async fn change(&self, method: Method, path: &str, body: &Value) -> Result<Value, Fault> {
        let mut renewed = false;
        let reply = loop {
            let token = self.token().await;
            let request = Request::new(method.clone(), format!("{API}/{path}")).bearer(&token).body(Body::Json(body.clone())).timeout(20);
            let unsure = |error: String| Fault::titled("No Answer", format!("{}. Look in awork whether the change was made before you try again.", error.trim_end_matches('.')));
            let reply = request.send().await.map_err(unsure)?;
            if reply.status != 401 || renewed {
                break reply;
            }
            self.renew(&token).await?;
            renewed = true;
        };
        if !reply.ok() {
            return Err(reason(&reply));
        }
        // Several changes are answered with nothing.
        Ok(reply.json().unwrap_or_default())
    }
}

/// What is known about the account of this application, or `null`.
pub async fn saved_account(ctx: &ExtensionContext, preferences: &Value) -> Value {
    let saved = kit::saved(ctx, "account").await;
    if saved["client"] == preferences["clientId"] && saved["site"].is_string() && saved["user"].is_string() { saved } else { Value::Null }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    const ID: &str = "0A1b2c3d-0000-4000-8000-00000000000f";

    #[test]
    fn only_ids_of_awork_get_into_an_address() {
        assert_eq!(id(&json!(ID)), Some(ID.to_lowercase()));
        for bad in [json!(""), json!(5), Value::Null, json!("../users"), json!(ID.replace('-', "/")), json!(format!("{ID}0")), json!("я".repeat(18))] {
            assert_eq!(id(&bad), None, "{bad}");
        }
    }

    #[test]
    fn searches_become_filters() {
        assert_eq!(project_filter("", true), "");
        assert_eq!(project_filter("L'été 👋", false), "projectStatus/type ne 'closed' and (substringof('L''été 👋',name) or projectKey eq 'L''été 👋')");
        assert_eq!(project_filter(ID, true), format!("id eq guid'{}'", ID.to_lowercase()));
        let query = |filter: &str, search: &str, done| task_query(filter, search, done, Local::now());
        assert_eq!(query("", "", true), ("me/allavailabletasks".into(), vec![]));
        assert_eq!(query("private", "a", true), ("me/privatetasks".into(), vec![("filterby", "taskStatus/type ne 'done' and substringof('a',name)".into())]));
        assert_eq!(query("my-tasks", "", true).1[0].1, "taskStatus/type ne 'done' and project/projectStatus/type ne 'closed'");
        assert!(query("", "б", true).1[0].1.contains("project/name"));
    }

    #[test]
    fn new_tasks_are_those_of_seven_days() {
        let now = Local.with_ymd_and_hms(2026, 3, 3, 15, 30, 0).unwrap();
        let (path, query) = task_query("new", "", false, now);
        assert_eq!((path.as_str(), query.len()), ("me/assignedtasks", 3));
        let at = |n: usize| DateTime::parse_from_rfc3339(&query[n].1).unwrap().with_timezone(&Local);
        assert_eq!(at(1).naive_local().to_string(), "2026-02-25 00:00:00");
        assert_eq!(at(2), now);
    }

    #[test]
    fn answers_are_cut_down_and_damaged_ones_left_out() {
        let task = task(&json!({"id": ID, "name": "Мост", "projectId": null, "taskStatus": {"type": "todo", "icon": "circle_without_color"}})).unwrap();
        assert_eq!([&task["billable"], &task["status"], &task["project"]], [&json!(false), &json!("blank"), &json!("")]);
        assert_eq!(task["page"], ID.to_lowercase());
        for bad in [json!(1), Value::Null, json!([]), json!({"id": "x"})] {
            assert!(super::task(&bad).is_none() && project(&bad).is_none());
        }
        let people = [json!({"userId": ID, "firstName": "A", "lastName": null}), json!({"userId": ID, "firstName": "A"}), json!({"userId": ID}), json!(7)];
        assert_eq!(json!(options(&people, "userId", person)), json!([[ID.to_lowercase(), "A"], [ID.to_lowercase(), "A (2)"], [ID.to_lowercase(), "Unnamed"]]));
    }
}
