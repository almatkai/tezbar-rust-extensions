//! The Kimai server of the user, and how it writes times.
use crate::kit::{self, array, text, Fault};
use crate::net::{self, Service};
use chrono::{DateTime, Days, Local, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_port_kit::web::{Body, Request};

const PAGE: usize = 100;
const PAGES: usize = 30;
const SENT: &str = "%Y-%m-%dT%H:%M:%S";

pub struct Api {
    base: String,
    /// The credentials. They go to this one server only: redirects are not followed.
    headers: Vec<(&'static str, String)>,
    service: Service,
}

/// What Kimai says about a refusal: the message, and which fields are wrong.
fn reason(answer: &Value) -> Option<String> {
    let mut words: Vec<&str> = answer["message"].as_str().into_iter().collect();
    let fields = answer["errors"]["children"].as_object().into_iter().flat_map(|children| children.values());
    words.extend(array(&answer["errors"]["errors"]).iter().chain(fields.flat_map(|field| array(&field["errors"]))).filter_map(Value::as_str).take(3));
    (!words.is_empty()).then(|| words.join(" "))
}

/// The address of the server. The setting for the protocol decides, also if one was pasted.
fn base(protocol: &str, domain: &str) -> Option<String> {
    let domain = domain.trim().trim_end_matches('/');
    let domain = domain.split_once("://").map_or(domain, |(_, rest)| rest);
    let domain = domain.strip_suffix("/api").unwrap_or(domain);
    if domain.is_empty() || domain.contains(char::is_whitespace) {
        return None;
    }
    net::server(&format!("{}://{domain}", if protocol == "http" { "http" } else { "https" }))
}

impl Api {
    pub fn new(preferences: &Value, access: &Value) -> Result<Self, Fault> {
        let part = |values: &Value, name: &str| text(values, name).trim().to_owned();
        let domain = part(preferences, "domain");
        if domain.is_empty() {
            return Err(Fault::setup("Kimai Domain Needed", "Enter the address of your Kimai in the extension settings, for example your-organization.kimai.cloud."));
        }
        let base = base(text(preferences, "protocol"), &domain).ok_or_else(|| Fault::setup("Check the Kimai Domain", "The domain in the extension settings is not an address. Enter it like your-organization.kimai.cloud."))?;
        let (token, email, password) = (part(access, "token"), part(access, "email"), part(access, "password"));
        let (headers, secret) = if !token.is_empty() {
            (vec![("Authorization", format!("Bearer {token}"))], token)
        } else if !email.is_empty() && !password.is_empty() {
            (vec![("X-AUTH-USER", email), ("X-AUTH-TOKEN", password.clone())], password)
        } else {
            return Err(Fault::setup("API Token Needed", "Enter your API token, or your email and API password, in the extension settings. You find them in your Kimai profile under API access."));
        };
        if headers.iter().any(|(_, value)| value.len() > 4096 || !value.bytes().all(|b| b.is_ascii_graphic() || b == b' ')) {
            return Err(Fault::setup("Check the Credentials", "The token, email or password in the extension settings holds characters that cannot be part of it. Enter it again."));
        }
        Ok(Self { base, headers, service: Service { name: "Kimai", reason, secret } })
    }

    fn request(&self, method: Method, path: &str) -> Request {
        let mut request = Request::new(method, format!("{}/api/{path}", self.base)).timeout(20);
        for (name, value) in &self.headers {
            request = request.header(name, value.clone());
        }
        if self.base.starts_with("http://") { request.allow_http() } else { request }
    }

    /// Every page of a list. A server without pages sends all at once and says nothing about pages.
    async fn list(&self, path: &str, pairs: &[(&str, &str)]) -> Result<Vec<Value>, Fault> {
        let mut found = vec![];
        for page in 1..=PAGES {
            let (size, number) = (PAGE.to_string(), page.to_string());
            let mut pairs = pairs.to_vec();
            pairs.extend([("size", size.as_str()), ("page", number.as_str())]);
            let path = net::address(path, &pairs);
            let reply = self.service.ask(|| self.request(Method::GET, &path)).await?;
            let pages = reply.header("x-total-pages").and_then(|pages| pages.trim().parse::<usize>().ok()).unwrap_or(1);
            let answer = self.service.judge(&reply)?;
            let rows = answer.as_array().ok_or_else(|| Fault::titled("Unexpected Answer", "Kimai sent something other than a list. Check the domain in the extension settings."))?;
            found.extend(rows.iter().cloned());
            if page >= pages || rows.is_empty() {
                break;
            }
        }
        Ok(found)
    }

    /// Projects or activities: number, name and, for an activity, its project.
    pub async fn names(&self, what: &str) -> Result<Vec<Value>, Fault> {
        let rows = self.list(what, &[("visible", "1")]).await?;
        let named = rows.iter().filter(|row| row["id"].is_u64());
        Ok(named.map(|row| json!({"id": row["id"], "name": kit::line(text(row, "name")), "project": row["project"].as_u64()})).collect())
    }

    /// The own entries that began at this day or later, newest first.
    pub async fn since(&self, day: NaiveDate) -> Result<Vec<Entry>, Fault> {
        let begin = day.format("%Y-%m-%dT00:00:00").to_string();
        let rows = self.list("timesheets", &[("begin", &begin), ("order", "DESC"), ("orderBy", "begin")]).await?;
        Ok(rows.iter().filter_map(Entry::read).collect())
    }

    pub async fn running(&self) -> Result<Vec<Entry>, Fault> {
        let rows = self.list("timesheets", &[("active", "1")]).await?;
        Ok(rows.iter().filter_map(Entry::read).filter(Entry::runs).collect())
    }

    async fn change(&self, method: Method, path: &str, body: Option<Value>) -> Result<(), Fault> {
        let mut request = self.request(method, path);
        if let Some(body) = body {
            request = request.body(Body::Json(body));
        }
        self.service.change(request, "Look at your time entries before you try again.").await.map(drop)
    }

    pub async fn save(&self, entry: Value) -> Result<(), Fault> {
        self.change(Method::POST, "timesheets", Some(entry)).await
    }

    pub async fn update(&self, id: u64, entry: Value) -> Result<(), Fault> {
        self.change(Method::PATCH, &format!("timesheets/{id}"), Some(entry)).await
    }

    pub async fn stop(&self, id: u64) -> Result<(), Fault> {
        self.change(Method::PATCH, &format!("timesheets/{id}/stop"), None).await
    }

    pub async fn delete(&self, id: u64) -> Result<(), Fault> {
        self.change(Method::DELETE, &format!("timesheets/{id}"), None).await
    }
}

/// A time entry. Its times stay as Kimai wrote them, in the time zone of the Kimai account.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: u64,
    pub project: u64,
    pub activity: u64,
    pub begin: String,
    pub end: String,
    pub seconds: i64,
    pub about: String,
}

impl Entry {
    /// From an answer of Kimai or from a screen.
    pub fn read(row: &Value) -> Option<Self> {
        let entry = Self {
            id: row["id"].as_u64()?,
            project: row["project"].as_u64()?,
            activity: row["activity"].as_u64()?,
            begin: text(row, "begin").into(),
            end: text(row, "end").into(),
            seconds: row["duration"].as_i64().unwrap_or(0).clamp(0, 1_000_000_000),
            about: kit::plain(text(row, "description"), 20_000),
        };
        written(&entry.begin).is_some().then_some(entry)
    }

    pub fn json(&self) -> Value {
        json!({"id": self.id, "project": self.project, "activity": self.activity, "begin": self.begin, "end": self.end, "duration": self.seconds, "description": self.about})
    }

    pub fn runs(&self) -> bool {
        self.end.is_empty()
    }

    pub fn day(&self) -> NaiveDate {
        written(&self.begin).map(|at| at.date()).unwrap_or_default()
    }

    /// How long it took, or how long it has been running by now.
    pub fn length(&self, now: DateTime<Utc>) -> i64 {
        let begun = instant(&self.begin).filter(|_| self.runs());
        begun.map_or(self.seconds, |begun| now.signed_duration_since(begun).num_seconds().max(0))
    }
}

/// The date and the time in a text of Kimai, which writes the zone as `+0100`.
pub fn written(raw: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(raw.get(..19)?, SENT).ok()
}

fn instant(raw: &str) -> Option<DateTime<Utc>> {
    let zoned = DateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%z").or_else(|_| DateTime::parse_from_rfc3339(raw));
    let local = || written(raw)?.and_local_timezone(Local).earliest();
    zoned.map(|at| at.with_timezone(&Utc)).ok().or_else(|| Some(local()?.with_timezone(&Utc)))
}

/// A time for Kimai, which reads it in the time zone of the account.
pub fn sent(at: NaiveDateTime) -> String {
    at.format(SENT).to_string()
}

pub fn minutes(raw: &str) -> String {
    written(raw).map(|at| at.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

/// A typed day with a time.
pub fn typed(raw: &str) -> Option<NaiveDateTime> {
    let raw = raw.trim().replace('T', " ");
    ["%Y-%m-%d %H:%M", "%Y-%m-%d %H:%M:%S"].iter().find_map(|format| NaiveDateTime::parse_from_str(&raw, format).ok()).filter(|at| sensible(at.date()))
}

/// Only years with four digits can be sent.
pub fn sensible(day: NaiveDate) -> bool {
    use chrono::Datelike;
    (1970..=9998).contains(&day.year())
}

/// `08:30`, also for more than a day.
pub fn hours(seconds: i64) -> String {
    let seconds = seconds.max(0);
    format!("{:02}:{:02}", seconds / 3600, seconds % 3600 / 60)
}

/// The minutes in `8:30`.
pub fn span(raw: &str) -> Option<i64> {
    let (hours, minutes) = raw.trim().split_once(':')?;
    let number = |part: &str, most: usize| part.bytes().all(|b| b.is_ascii_digit()).then_some(part).filter(|part| (1..=most).contains(&part.len()))?.parse::<i64>().ok();
    let (hours, minutes) = (number(hours, 2)?, number(minutes, 2).filter(|_| minutes.len() == 2)?);
    (minutes < 60).then_some(hours * 60 + minutes)
}

/// The first days of this week, which begins on Sunday, and of this month.
pub fn starts(today: NaiveDate) -> (NaiveDate, NaiveDate) {
    use chrono::Datelike;
    let back = u64::from(today.weekday().num_days_from_sunday());
    (today.checked_sub_days(Days::new(back)).unwrap_or(today), today.with_day(1).unwrap_or(today))
}

pub fn midnight(day: NaiveDate) -> NaiveDateTime {
    day.and_time(NaiveTime::MIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_is_the_one_in_the_settings() {
        for (protocol, domain, wanted) in [
            ("https", "a.kimai.cloud", Some("https://a.kimai.cloud")),
            ("", "https://a.kimai.cloud/", Some("https://a.kimai.cloud")),
            ("http", "192.168.1.5:8001", Some("http://192.168.1.5:8001")),
            ("https", "example.com/kimai/api/", Some("https://example.com/kimai")),
            ("https", "http://example.com", Some("https://example.com")),
            ("https", "u:p@example.com", None),
            ("https", "example.com?x=1", None),
            ("https", "exa mple.com", None),
            ("https", "/", None),
        ] {
            assert_eq!(base(protocol, domain).as_deref(), wanted, "{domain}");
        }
    }

    #[test]
    fn a_token_comes_before_a_password() {
        let preferences = json!({"domain": "a.example"});
        let names = |access: Value| Api::new(&preferences, &access).map(|api| api.headers.iter().map(|(name, _)| *name).collect::<Vec<_>>());
        assert_eq!(names(json!({"token": "t", "email": "e", "password": "p"})).unwrap(), ["Authorization"]);
        assert_eq!(names(json!({"token": " ", "email": "e", "password": "p"})).unwrap(), ["X-AUTH-USER", "X-AUTH-TOKEN"]);
        for bad in [json!({}), json!({"email": "e"}), json!({"token": "a\nb"}), json!({"token": "токен"}), Value::Null] {
            assert!(names(bad).unwrap_err().settings);
        }
    }

    #[test]
    fn times_of_kimai_are_read() {
        let row = json!({"id": 1, "project": 2, "activity": 3, "begin": "2026-03-05T09:00:00+0100", "end": null, "duration": 0, "description": null});
        let entry = Entry::read(&row).unwrap();
        assert_eq!((entry.runs(), entry.day().to_string(), minutes(&entry.begin)), (true, "2026-03-05".into(), "2026-03-05 09:00".into()));
        let now = DateTime::parse_from_rfc3339("2026-03-05T10:30:30Z").unwrap().with_timezone(&Utc);
        assert_eq!(hours(entry.length(now)), "02:30");
        assert_eq!(Entry::read(&entry.json()).unwrap(), entry);
        let ended = Entry { end: "2026-03-05T10:00:00+0100".into(), seconds: 3599, ..entry };
        assert_eq!(hours(ended.length(now)), "00:59");
        for bad in [json!(null), json!([1]), json!({"id": 1}), json!({"id": 1, "project": 2, "activity": 3, "begin": "дата"})] {
            assert_eq!(Entry::read(&bad), None);
        }
    }

    #[test]
    fn typed_times_and_lengths() {
        assert_eq!(typed(" 2026-03-05 14:30 ").map(sent).as_deref(), Some("2026-03-05T14:30:00"));
        assert_eq!(typed("2026-03-05T14:30").map(sent).as_deref(), Some("2026-03-05T14:30:00"));
        for bad in ["", "2026-03-05", "2026-13-05 14:30", "2026-03-05 25:00", "99999-01-01 10:00"] {
            assert_eq!(typed(bad), None, "{bad}");
        }
        assert_eq!([span("08:00"), span("1:05"), span("99:59")], [Some(480), Some(65), Some(5999)]);
        for bad in ["", "8", "8:5", "8:60", "-1:00", "100:00", "a:00", ":10", "٣:00"] {
            assert_eq!(span(bad), None, "{bad}");
        }
        assert_eq!([hours(0), hours(3660), hours(360_000), hours(-5)], ["00:00", "01:01", "100:00", "00:00"]);
    }

    #[test]
    fn a_week_begins_on_sunday() {
        let day = |raw: &str| raw.parse::<NaiveDate>().unwrap();
        assert_eq!(starts(day("2026-12-25")), (day("2026-12-20"), day("2026-12-01")));
        assert_eq!(starts(day("2026-11-01")), (day("2026-11-01"), day("2026-11-01")));
    }

    #[test]
    fn a_refusal_names_the_field() {
        let answer = json!({"message": "Validation Failed", "errors": {"children": {"begin": {}, "activity": {"errors": ["Not allowed."]}}}});
        assert_eq!(reason(&answer).as_deref(), Some("Validation Failed Not allowed."));
        assert_eq!(reason(&json!([])), None);
    }
}
