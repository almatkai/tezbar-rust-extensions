//! Requests to TickTick. Everything the documented API offers is done through it. A few things (smart
//! lists, account details) exist only for TickTick's own apps; they are asked for once and left out
//! when TickTick refuses.
use crate::kit::{self, array, text, Fault};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tezbar_extension_sdk::encode_component;
use tezbar_port_kit::web::{Reply, Request};
use tokio::{sync::Mutex, task::JoinSet};

const SERVICE: &str = "TickTick";
const API: &str = "https://api.ticktick.com";
pub const WEB: &str = "https://ticktick.com/webapp";

/// How long the tasks are good enough for a screen above the list they came from.
const FRESH: Duration = Duration::from_secs(30);

struct Kept {
    token: String,
    at: Instant,
    data: Value,
}

static SYNC: Mutex<Option<Kept>> = Mutex::const_new(None);
/// The token that has no access to the undocumented part, and since when that is known.
static REFUSED: Mutex<Option<(String, Instant)>> = Mutex::const_new(None);

#[derive(Clone)]
pub struct Client {
    token: String,
}

fn judge(reply: Reply, change: bool) -> Result<Value, Fault> {
    if reply.ok() && reply.body.trim_ascii().is_empty() {
        return Ok(Value::Null);
    }
    let error = if reply.ok() { Value::Null } else { reply.json().unwrap_or_default() };
    let fault = match kit::judge(reply, SERVICE) {
        Ok(answer) => return Ok(answer),
        Err(fault) => fault,
    };
    if fault.code == 401 {
        let hint = "TickTick did not accept the API token. Create a new one in the TickTick web app under Settings › Account › API Token, and enter it in the extension settings.";
        return Err(Fault { code: 401, ..Fault::setup("API Token Not Accepted", hint) });
    }
    if text(&error, "errorCode").contains("limit") {
        return Err(Fault { code: 429, ..Fault::titled("Too Many Requests", "TickTick limits how often it can be asked. Wait a minute, then try again.") });
    }
    let said = kit::short(text(&error, "errorMessage"), 200);
    let message = if said.is_empty() { fault.message } else { format!("TickTick says: {said}") };
    // An unreadable answer to a change leaves open whether it happened.
    Err(Fault { message, unsure: change && (fault.unsure || fault.code == 0), ..fault })
}

/// `projects/a/tasks/b` with ids that cannot leave their place in the address.
fn path(parts: &[&str]) -> String {
    parts.iter().map(|part| format!("/{}", encode_component(part))).collect()
}

/// The dates of TickTick, always with an offset.
fn stamp(at: chrono::DateTime<chrono::Local>) -> String {
    at.format("%Y-%m-%dT%H:%M:%S%z").to_string()
}

impl Client {
    pub fn new(preferences: &Value) -> Self {
        Self { token: text(preferences, "apiToken").trim().to_owned() }
    }

    pub fn check(&self) -> Result<(), Fault> {
        if !self.token.is_empty() {
            return Ok(());
        }
        let hint = "Open the TickTick web app, go to Settings › Account › API Token, create a token and enter it in the extension settings.";
        Err(Fault::setup("API Token Missing", hint).link("Open TickTick Web", WEB))
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.check()?;
        judge(kit::read(|| Request::get(format!("{API}{path}")).bearer(&self.token)).await?, false)
    }

    /// A question that has to be sent as a POST.
    async fn ask(&self, path: &str, body: Value) -> Result<Value, Fault> {
        self.check()?;
        judge(kit::read(|| Request::post(format!("{API}{path}"), body.clone()).bearer(&self.token)).await?, false)
    }

    /// A change, sent once.
    async fn change(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        self.check()?;
        let request = match body {
            Some(body) => Request::post(format!("{API}{path}"), body),
            None => Request::new(method, format!("{API}{path}")),
        };
        judge(kit::write(request.bearer(&self.token)).await?, true)
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value, Fault> {
        self.change(Method::POST, path, Some(body)).await
    }

    async fn private(&self, path: &str) -> Option<Value> {
        let known = |refused: &(String, Instant)| refused.0 == self.token && refused.1.elapsed() < Duration::from_secs(3600);
        if REFUSED.lock().await.as_ref().is_some_and(known) {
            return None;
        }
        match self.get(path).await {
            Ok(answer) => Some(answer),
            Err(fault) => {
                if matches!(fault.code, 401 | 403 | 404) {
                    *REFUSED.lock().await = Some((self.token.clone(), Instant::now()));
                }
                None
            }
        }
    }

    /// All open tasks with projects, folders, tags and smart lists.
    pub async fn sync(&self, fresh: bool) -> Result<Value, Fault> {
        self.check()?;
        let mut kept = SYNC.lock().await;
        if let Some(kept) = kept.as_ref().filter(|kept| !fresh && kept.token == self.token && kept.at.elapsed() < FRESH) {
            return Ok(kept.data.clone());
        }
        let inbox = async { self.get("/open/v1/project/inbox/data").await.ok() };
        let (all, inbox) = tokio::join!(self.private("/api/v2/batch/check/0"), inbox);
        let data = match all.filter(|all| all["syncTaskBean"].is_object()) {
            Some(all) => tidy(&all["projectProfiles"], array(&all["syncTaskBean"]["update"]).to_vec(), inbox.as_ref(), &all),
            None => self.projects(inbox).await?,
        };
        *kept = Some(Kept { token: self.token.clone(), at: Instant::now(), data: data.clone() });
        Ok(data)
    }

    /// Project by project, which is how the documented API hands out tasks.
    async fn projects(&self, inbox: Option<Value>) -> Result<Value, Fault> {
        let projects = self.get("/open/v1/project").await?;
        let ids: Vec<String> = array(&projects).iter().filter(|project| project["closed"] != true).map(|project| kit::id(&project["id"])).filter(|id| !id.is_empty()).collect();
        let (mut tasks, mut missing, mut trouble) = (vec![], 0, None);
        for some in ids.chunks(6) {
            let mut jobs = JoinSet::new();
            for id in some {
                let (client, path) = (self.clone(), path(&["open", "v1", "project", id, "data"]));
                jobs.spawn(async move { client.get(&path).await });
            }
            while let Some(done) = jobs.join_next().await {
                match done.unwrap_or_else(|_| Err("Reading a project was interrupted".into())) {
                    Ok(data) => tasks.extend(kit::objects(&data["tasks"])),
                    Err(fault) => {
                        missing += 1;
                        trouble = Some(fault);
                    }
                }
            }
        }
        if let Some(fault) = trouble.filter(|_| missing == ids.len()) {
            return Err(fault);
        }
        let (tags, groups) = tokio::join!(self.get("/open/v1/tag"), self.get("/open/v1/project/group"));
        let rest = json!({"tags": tags.unwrap_or_default(), "projectGroups": groups.unwrap_or_default(), "missing": missing});
        Ok(tidy(&projects, tasks, inbox.as_ref(), &rest))
    }

    pub async fn task(&self, project: &str, task: &str) -> Result<Value, Fault> {
        self.get(&path(&["open", "v1", "project", project, "task", task])).await
    }

    pub async fn create(&self, task: Value) -> Result<Value, Fault> {
        self.post("/open/v1/task", task).await
    }

    /// Changes only the fields in `changes`.
    pub async fn update(&self, project: &str, task: &str, mut changes: Value) -> Result<Value, Fault> {
        changes["id"] = json!(task);
        changes["projectId"] = json!(project);
        self.post(&path(&["open", "v1", "task", task]), changes).await
    }

    pub async fn complete(&self, project: &str, task: &str) -> Result<Value, Fault> {
        self.change(Method::POST, &path(&["open", "v1", "project", project, "task", task, "complete"]), None).await
    }

    pub async fn delete(&self, project: &str, task: &str) -> Result<Value, Fault> {
        self.change(Method::DELETE, &path(&["open", "v1", "project", project, "task", task]), None).await
    }

    pub async fn move_to(&self, from: &str, to: &str, task: &str) -> Result<Value, Fault> {
        self.post("/open/v1/task/move", json!([{"fromProjectId": from, "toProjectId": to, "taskId": task}])).await
    }

    /// Tasks done in the last 30 days.
    pub async fn completed(&self) -> Result<Vec<Value>, Fault> {
        let to = chrono::Local::now();
        let from = to.checked_sub_signed(chrono::TimeDelta::days(30)).unwrap_or(to);
        let answer = self.ask("/open/v1/task/completed", json!({"startDate": stamp(from), "endDate": stamp(to)})).await?;
        Ok(tasks_in(&answer))
    }

    pub async fn filter(&self, rule: &str) -> Result<Vec<Value>, Fault> {
        Ok(tasks_in(&self.ask("/open/v1/task/filter", json!({"rule": rule})).await?))
    }

    pub async fn comments(&self, project: &str, task: &str) -> Result<Value, Fault> {
        self.get(&path(&["open", "v1", "project", project, "task", task, "comments"])).await
    }

    pub async fn comment(&self, project: &str, task: &str, words: &str) -> Result<Value, Fault> {
        self.post(&path(&["open", "v1", "project", project, "task", task, "comment"]), json!({"title": words})).await
    }

    pub async fn uncomment(&self, project: &str, task: &str, comment: &str) -> Result<Value, Fault> {
        self.change(Method::DELETE, &path(&["open", "v1", "project", project, "task", task, "comment", comment]), None).await
    }

    pub async fn create_project(&self, name: &str, color: &str) -> Result<Value, Fault> {
        self.post("/open/v1/project", json!({"name": name, "color": color})).await
    }

    pub async fn update_project(&self, id: &str, changes: Value) -> Result<Value, Fault> {
        self.post(&path(&["open", "v1", "project", id]), changes).await
    }

    pub async fn delete_project(&self, id: &str) -> Result<Value, Fault> {
        self.change(Method::DELETE, &path(&["open", "v1", "project", id]), None).await
    }

    /// The habits in use, each with the days of the last week on which it was done.
    pub async fn habits(&self, days: &[i64]) -> Result<Vec<Value>, Fault> {
        let answer = self.get("/open/v1/habit").await?;
        let mut habits: Vec<Value> = kit::objects(&answer).into_iter().filter(|habit| habit["status"].as_i64().unwrap_or(0) == 0 && !text(habit, "id").is_empty()).collect();
        if habits.is_empty() {
            return Ok(habits);
        }
        let ids: Vec<&str> = habits.iter().map(|habit| text(habit, "id")).collect();
        let (from, to) = (days.iter().min().copied().unwrap_or(0).to_string(), days.iter().max().copied().unwrap_or(0).to_string());
        let checks = self.get(&kit::address("/open/v1/habit/checkins", &[("habitIds", &ids.join(",")), ("from", &from), ("to", &to)])).await?;
        for habit in &mut habits {
            let own = array(&checks).iter().filter(|check| check["habitId"] == habit["id"]).flat_map(|check| array(&check["checkins"]));
            let done: Vec<Value> = own.filter(|check| check["value"].as_f64().is_some_and(|value| value > 0.0)).map(|check| check["stamp"].clone()).collect();
            habit["done"] = json!(done);
        }
        Ok(habits)
    }

    pub async fn check_habit(&self, habit: &str, day: i64, goal: f64, done: bool) -> Result<Value, Fault> {
        let now = stamp(chrono::Local::now());
        let (value, status) = if done { (goal, 2) } else { (0.0, 0) };
        let check = json!({"stamp": day, "value": value, "goal": goal, "time": now, "opTime": now, "status": status});
        self.post(&path(&["open", "v1", "habit", habit, "checkin"]), check).await
    }

    /// The number of focus sessions of this day.
    pub async fn sessions(&self, from: chrono::DateTime<chrono::Local>) -> Result<usize, Fault> {
        let to = chrono::Local::now();
        let answer = self.get(&kit::address("/open/v1/focus", &[("from", &stamp(from)), ("to", &stamp(to)), ("type", "0")])).await?;
        Ok(array(&answer).len())
    }

    pub async fn focus(&self, session: Value) -> Result<Value, Fault> {
        self.post("/open/v1/focus", session).await
    }

    pub async fn account(&self) -> (Value, Value) {
        (self.private("/api/v2/user/profile").await.unwrap_or_default(), self.private("/api/v2/statistics/general").await.unwrap_or_default())
    }

    /// Forgets what is kept in memory.
    pub async fn forget() {
        *SYNC.lock().await = None;
        *REFUSED.lock().await = None;
    }
}

fn tasks_in(answer: &Value) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    let mut tasks = kit::objects(if answer.is_array() { answer } else { &answer["tasks"] });
    tasks.retain(|task| !text(task, "id").is_empty() && seen.insert(text(task, "id").to_owned()));
    tasks
}

/// `inbox12345`
fn is_inbox(id: &str) -> bool {
    id.get(..5).is_some_and(|start| start.eq_ignore_ascii_case("inbox")) && id.len() > 5 && id.bytes().skip(5).all(|b| b.is_ascii_digit())
}

/// Brings both ways to read the account into one form, without finished and deleted tasks.
fn tidy(projects: &Value, tasks: Vec<Value>, inbox: Option<&Value>, rest: &Value) -> Value {
    let mut projects = kit::objects(projects);
    projects.retain(|project| !text(project, "id").is_empty());
    let mut all: Vec<Value> = vec![];
    let own = inbox.map(|inbox| kit::objects(&inbox["tasks"])).unwrap_or_default();
    let project_of = |task: Option<&Value>| task.map(|task| text(task, "projectId").to_owned()).unwrap_or_default();
    let known = |id: &str| projects.iter().any(|project| project["id"] == id);
    let ways = [
        text(rest, "inboxId").to_owned(),
        inbox.map(|inbox| text(&inbox["project"], "id").to_owned()).unwrap_or_default(),
        project_of(own.first()),
        projects.iter().find(|p| text(p, "kind").eq_ignore_ascii_case("inbox") || is_inbox(text(p, "id"))).map(|p| text(p, "id").to_owned()).unwrap_or_default(),
        projects.iter().find(|p| text(p, "name").eq_ignore_ascii_case("inbox")).map(|p| text(p, "id").to_owned()).unwrap_or_default(),
        project_of(tasks.iter().find(|task| is_inbox(text(task, "projectId")) && !known(text(task, "projectId")))),
    ];
    let inbox_id = ways.into_iter().find(|id| !id.is_empty()).unwrap_or_default();
    // The later one of two copies of a task counts.
    let mut seen = std::collections::HashSet::new();
    for task in tasks.into_iter().chain(own).rev() {
        let id = text(&task, "id").to_owned();
        let closed = projects.iter().any(|project| project["id"] == task["projectId"] && project["closed"] == true);
        if !id.is_empty() && seen.insert(id) && task["deleted"].as_i64().unwrap_or(0) != 1 && task["status"].as_i64().unwrap_or(0) == 0 && !closed {
            all.push(task);
        }
    }
    all.reverse();
    let names = |list: &Value| array(list).iter().map(|tag| kit::short(text(tag, "name"), 100)).filter(|name| !name.is_empty()).collect::<Vec<_>>();
    json!({
        "tasks": all, "projects": projects, "inbox": inbox_id, "tags": names(&rest["tags"]),
        "groups": kit::objects(&rest["projectGroups"]), "missing": rest["missing"].as_u64().unwrap_or(0),
        // Null when TickTick did not hand them out.
        "filters": rest["filters"].is_array().then(|| kit::objects(&rest["filters"])),
        // Whether the inbox could be read, even if it is empty.
        "inboxKnown": inbox.is_some(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_judged() {
        let reply = |status, body: &str| Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(judge(reply(200, " "), true).unwrap(), Value::Null);
        assert!(judge(reply(200, "<html>"), true).unwrap_err().unsure && !judge(reply(200, "<html>"), false).unwrap_err().unsure);
        assert!(judge(reply(401, "{}"), false).unwrap_err().settings);
        let limit = judge(reply(500, "{\"errorCode\":\"exceed_query_limit\",\"errorMessage\":\"x\"}"), true).unwrap_err();
        assert!(limit.code == 429 && !limit.unsure);
        assert!(judge(reply(500, "{\"errorMessage\":\"task\\nnot found\"}"), true).unwrap_err().message.ends_with("says: task not found"));
    }

    #[test]
    fn both_ways_to_read_give_the_same_form() {
        let projects = json!([{"id": "p1", "name": "Work"}, {"id": "p2", "name": "Old", "closed": true}, 7]);
        let tasks = vec![json!({"id": "a", "projectId": "p1", "title": "old copy"}), json!({"id": "b", "projectId": "p2"}), json!({"id": "c", "projectId": "p1", "status": 2}),
            json!({"id": "d", "deleted": 1}), json!({"id": "a", "projectId": "p1", "title": "new copy"})];
        let inbox = json!({"tasks": [{"id": "i", "projectId": "inbox42"}]});
        let data = tidy(&projects, tasks, Some(&inbox), &json!({"tags": [{"name": "x"}, {}], "missing": 2}));
        assert_eq!(array(&data["tasks"]).iter().map(|task| text(task, "id")).collect::<Vec<_>>(), ["a", "i"]);
        assert_eq!((&data["tasks"][0]["title"], &data["inbox"], &data["tags"], &data["missing"]), (&json!("new copy"), &json!("inbox42"), &json!(["x"]), &json!(2)));
        assert_eq!(array(&data["projects"]).len(), 2);
        let odd = tidy(&json!("junk"), vec![json!({"id": "a", "projectId": "inbox7"})], None, &Value::Null);
        assert_eq!((&odd["inbox"], &odd["inboxKnown"]), (&json!("inbox7"), &json!(false)));
        assert!(is_inbox("Inbox12") && !is_inbox("inbox") && !is_inbox("inboxes") && !is_inbox("при"));
        assert_eq!(path(&["project", "a/../b", "task"]), "/project/a%2F..%2Fb/task");
    }
}
