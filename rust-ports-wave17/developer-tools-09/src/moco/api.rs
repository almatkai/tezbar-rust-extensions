//! Requests to MOCO, what is kept of its answers, and times.
//! Durations are whole seconds everywhere: hours with a fraction would lose some.
use crate::kit::{self, text, Fault};
use chrono::{DateTime, Days, Local, NaiveDate, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use std::sync::Mutex;
use tezbar_port_kit::{ui, web::{Body, Request}};

const PAGES: usize = 20;
/// Days a project's list of activities goes back.
const RECENT: u64 = 7;

pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// "1:05". Whole minutes, like the original: a minute counts when it is full.
pub fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 3600, seconds % 3600 / 60)
}

/// The time booked so far. A running timer counts from the moment it was started, so neither
/// midnight nor a change of the clock matters.
pub fn spent(activity: &Value, now: DateTime<Utc>) -> u64 {
    let running = DateTime::parse_from_rfc3339(text(activity, "started")).map_or(0, |at| now.signed_duration_since(at).num_seconds().max(0));
    activity["seconds"].as_u64().unwrap_or(0).saturating_add(running.unsigned_abs())
}

/// "1:30", "1.5" or "1,5" hours as seconds.
pub fn duration(typed: &str) -> Option<u64> {
    let digits = |part: &str, most: usize| (!part.is_empty() && part.len() <= most && part.bytes().all(|b| b.is_ascii_digit())).then(|| part.parse::<u64>().ok()).flatten();
    if let Some((hours, minutes)) = typed.split_once(':') {
        let minutes = digits(minutes, 2).filter(|n| minutes.len() == 2 && *n < 60)?;
        return Some(digits(hours, 4)? * 3600 + minutes * 60);
    }
    let (hours, part) = typed.split_once(['.', ',']).unwrap_or((typed, "0"));
    let scale = 10u64.pow(u32::try_from(part.len()).ok().filter(|n| *n <= 9)?);
    Some(digits(hours, 4)? * 3600 + (digits(part, 9)? * 3600 + scale / 2) / scale)
}

pub fn running(activity: &Value) -> bool {
    !text(activity, "started").is_empty()
}

/// The running activity, else the one changed last.
pub fn current(activities: &[Value]) -> Option<&Value> {
    let last = || activities.iter().max_by_key(|a| text(a, "updated"));
    activities.iter().find(|a| running(a)).or_else(last)
}

/// "Project / Task"
pub fn path(activity: &Value) -> String {
    format!("{} / {}", text(&activity["project"], "name"), text(&activity["task"], "name"))
}

fn named(raw: &Value) -> Option<Value> {
    Some(json!({"id": raw["id"].as_u64()?, "name": ui::clean_line(text(raw, "name"), 300)}))
}

/// A project that can be booked on. `off` says that the user's part in it has ended.
fn project(raw: &Value) -> Option<Value> {
    let mut kept = named(raw).filter(|kept| !text(kept, "name").is_empty() && raw["active"] != false)?;
    let tasks: Vec<Value> = kit::array(&raw["tasks"]).iter().filter(|task| task["active"] != false).filter_map(named).collect();
    kept["customer"] = named(&raw["customer"]).unwrap_or(Value::Null);
    kept["off"] = json!(raw["contract"]["active"] == false);
    kept["tasks"] = json!(tasks);
    Some(kept)
}

pub fn activity(raw: &Value) -> Option<Value> {
    let line = |name: &str| ui::clean_line(text(raw, name), 100);
    Some(json!({
        "id": raw["id"].as_u64()?, "date": line("date"), "seconds": raw["seconds"].as_u64().unwrap_or(0), "description": ui::bounded(text(raw, "description"), 20_000),
        "project": named(&raw["project"])?, "task": named(&raw["task"])?, "started": line("timer_started_at"), "created": line("created_at"), "updated": line("updated_at"),
    }))
}

/// The host of an account. People also paste the whole address.
fn host(prefix: &str) -> Option<String> {
    let name = prefix.trim().trim_start_matches("https://").split(['/', '.']).next()?.to_ascii_lowercase();
    let good = !name.is_empty() && name.len() <= 63 && !name.starts_with('-') && !name.ends_with('-') && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    good.then(|| format!("{name}.mocoapp.com"))
}

pub struct Moco {
    pub prefix: String,
    pub key: String,
}

impl Moco {
    pub fn new(prefix: &str, key: &str) -> Self {
        Self { prefix: prefix.trim().into(), key: key.trim().into() }
    }

    pub fn site(&self) -> Result<String, Fault> {
        let message = "Enter your API key and the URL prefix in the extension settings. The prefix is the first part of the address you use for MOCO: “firm” for https://firm.mocoapp.com. The key is in your MOCO profile under Integrations.";
        let host = host(&self.prefix).filter(|_| !self.key.is_empty() && !self.key.chars().any(char::is_control));
        host.map(|host| format!("https://{host}")).ok_or_else(|| Fault::setup("MOCO Is Not Set Up", message, None))
    }

    fn request(&self, method: Method, path: &str) -> Result<Request, Fault> {
        Ok(Request::new(method, format!("{}/api/v1{path}", self.site()?)).header("Authorization", format!("Token token={}", self.key)).header("Accept", "application/json"))
    }

    async fn get(&self, path: &str) -> Result<(Value, bool), Fault> {
        let request = self.request(Method::GET, path)?;
        let (address, headers) = (request.url, request.headers);
        let again = || headers.iter().fold(Request::get(&address), |request, (name, value)| request.header(name, value));
        let reply = kit::read(again).await?;
        if (300..400).contains(&reply.status) {
            return Err(Fault::setup("No Such Account", "There is no MOCO account under this URL prefix. Check it in the settings.", None));
        }
        let more = reply.header("link").is_some_and(|links| links.contains("rel=\"next\""));
        Ok((kit::judge_with_reason(reply, "MOCO")?, more))
    }

    async fn all(&self, path: &str) -> Result<Vec<Value>, Fault> {
        let mut found = vec![];
        for page in 1..=PAGES {
            let (answer, more) = self.get(&format!("{path}&per_page=100&page={page}")).await?;
            let rows = answer.as_array().ok_or_else(|| Fault::titled("Unreadable Answer", "MOCO sent no list. Try again later."))?;
            found.extend(rows.iter().cloned());
            if !more || rows.is_empty() {
                break;
            }
        }
        Ok(found)
    }

    pub async fn projects(&self) -> Result<Vec<Value>, Fault> {
        Ok(self.all("/projects/assigned?active=true").await?.iter().filter_map(project).collect())
    }

    /// The user the key belongs to. Asked once for each account while the process lives.
    async fn user(&self) -> Result<u64, Fault> {
        static KNOWN: Mutex<Option<(String, u64)>> = Mutex::new(None);
        let account = format!("{}\n{}", self.prefix, self.key);
        let known = KNOWN.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some((_, user)) = known.filter(|(known, _)| *known == account) {
            return Ok(user);
        }
        let (answer, _) = self.get("/session").await?;
        let user = answer["id"].as_u64().ok_or_else(|| Fault::titled("Unreadable Answer", "MOCO did not say whom the key belongs to. Try again later."))?;
        *KNOWN.lock().unwrap_or_else(|e| e.into_inner()) = Some((account, user));
        Ok(user)
    }

    /// The user's own activities, the newest first: those of today, or those of a project in the
    /// last days. A timer that runs since yesterday is there in both cases.
    pub async fn activities(&self, project: Option<u64>) -> Result<Vec<Value>, Fault> {
        let user = self.user().await?;
        let (today, back) = (today(), if project.is_some() { RECENT } else { 1 });
        let from = today.checked_sub_days(Days::new(back)).unwrap_or(today);
        let of = project.map(|id| format!("&project_id={id}")).unwrap_or_default();
        let raw = self.all(&format!("/activities?from={from}&to={today}&user_id={user}{of}")).await?;
        let mut found: Vec<Value> = raw.iter().filter_map(activity).collect();
        if project.is_none() {
            found.retain(|a| running(a) || text(a, "date") == today.to_string());
        }
        found.sort_by(|a, b| text(b, "created").cmp(text(a, "created")));
        Ok(found)
    }

    pub async fn one(&self, id: u64) -> Result<Value, Fault> {
        activity(&self.get(&format!("/activities/{id}")).await?.0).ok_or_else(|| Fault::titled("Unreadable Answer", "MOCO sent an activity in a form that is not known. Try again later."))
    }

    /// Books time, or starts a timer when `seconds` is not given.
    pub async fn book(&self, project: u64, task: u64, description: &str, date: NaiveDate, seconds: Option<u64>) -> Result<(), Fault> {
        let mut body = json!({"date": date.to_string(), "description": description, "project_id": project, "task_id": task});
        match seconds {
            Some(seconds) => body["seconds"] = json!(seconds),
            // This is how the original starts a timer together with its activity.
            None => body["hours"] = json!(""),
        }
        let made = kit::judge_with_reason(kit::write(self.request(Method::POST, "/activities")?.body(Body::Json(body))).await?, "MOCO")?;
        // MOCO says so when the new activity has no timer yet.
        if let (None, Some(id), Some(Value::Null)) = (seconds, made["id"].as_u64(), made.get("timer_started_at")) {
            self.timer(id, true).await.map_err(|fault| Fault::titled("The Timer Is Not Running", format!("The activity was created, but its timer did not start. Start it in today's activities. {}", fault.message)))?;
        }
        Ok(())
    }

    /// Starts or stops the timer of an activity. MOCO runs one timer at a time and books the time
    /// of the one it stops.
    pub async fn timer(&self, id: u64, on: bool) -> Result<(), Fault> {
        let path = format!("/activities/{id}/{}", if on { "start_timer" } else { "stop_timer" });
        kit::judge_with_reason(kit::write(self.request(Method::PATCH, &path)?.body(Body::Json(json!({})))).await?, "MOCO").map(drop)
    }

    pub async fn edit(&self, id: u64, body: Value) -> Result<(), Fault> {
        kit::judge_with_reason(kit::write(self.request(Method::PUT, &format!("/activities/{id}"))?.body(Body::Json(body))).await?, "MOCO").map(drop)
    }

    pub async fn delete(&self, id: u64) -> Result<(), Fault> {
        kit::judge_with_reason(kit::write(self.request(Method::DELETE, &format!("/activities/{id}"))?).await?, "MOCO").map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_times_are_exact() {
        for (typed, seconds) in [("1:30", 5400), ("0:01", 60), ("1.5", 5400), ("1,25", 4500), ("2", 7200), ("0,1", 360), ("0.333333333", 1200), ("0.0001", 0), ("10:59", 39540)] {
            assert_eq!(duration(typed), Some(seconds), "{typed}");
        }
        for typed in ["", "1:5", "1:60", "1:300", ":30", "1:", "-1", "1.", ".5", "1.5.5", "1e3", "٣", "99999", "1.0000000001"] {
            assert_eq!(duration(typed), None, "{typed}");
        }
        assert_eq!([clock(0), clock(59), clock(3660), clock(90_000)], ["0:00", "0:00", "1:01", "25:00"]);
    }

    #[test]
    fn a_timer_counts_across_midnight_and_a_changed_clock() {
        let at = |raw: &str| DateTime::parse_from_rfc3339(raw).unwrap().to_utc();
        let of = |started: &str, now: &str| spent(&json!({"seconds": 600, "started": started}), at(now));
        assert_eq!(of("2026-03-28T23:30:00+01:00", "2026-03-29T00:30:00+01:00"), 600 + 3600);
        // Clocks went from 02:00 to 03:00 in between: one hour passed, not two.
        assert_eq!(of("2026-03-29T01:30:00+01:00", "2026-03-29T03:30:00+02:00"), 600 + 3600);
        assert_eq!(of("2026-10-25T02:30:00+02:00", "2026-10-25T02:30:00+01:00"), 600 + 3600);
        assert_eq!([of("", "2026-03-29T00:00:00Z"), of("2027-01-01T00:00:00Z", "2026-01-01T00:00:00Z")], [600, 600]);
    }

    #[test]
    fn answers_are_reduced_to_what_is_shown() {
        let raw = json!({"id": 5, "name": "Сайт\u{7}", "active": true, "customer": {"id": 1, "name": "К"}, "contract": {"active": false}, "tasks": [{"id": 9, "name": "a", "active": true}, {"id": 8, "name": "b", "active": false}, {"id": "x"}]});
        assert_eq!(project(&raw), Some(json!({"id": 5, "name": "Сайт", "customer": {"id": 1, "name": "К"}, "off": true, "tasks": [{"id": 9, "name": "a"}]})));
        assert_eq!((project(&json!({"id": 5, "name": " "})), project(&json!({"id": 5, "name": "a", "active": false})), activity(&json!({"id": 1}))), (None, None, None));
        let of = |id: u64, started: &str, updated: &str| json!({"id": id, "started": started, "updated": updated});
        let all = [of(1, "", "2026-01-02"), of(2, "", "2026-01-03"), of(3, "2026", "2026-01-01")];
        assert_eq!((current(&all).unwrap()["id"].as_u64(), current(&all[..2]).unwrap()["id"].as_u64(), current(&[])), (Some(3), Some(2), None));
    }

    #[test]
    fn only_a_name_becomes_a_host() {
        assert_eq!([host(" Firm-1 "), host("https://firm.mocoapp.com/activities"), host("firm.mocoapp.com")], [Some("firm-1.mocoapp.com".into()), Some("firm.mocoapp.com".into()), Some("firm.mocoapp.com".into())]);
        for bad in ["", "a b", "a@evil", "evil:80", "-a", "фирма", "a\nb"] {
            assert_eq!(host(bad), None, "{bad}");
        }
        assert!(Moco::new("firm", " ").site().is_err() && Moco::new("firm", "k").site().is_ok());
    }
}
