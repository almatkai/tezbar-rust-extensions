//! The three places a status can be set.
use super::ideas::PLAIN;
use crate::kit::{show, text};
use chrono::{DateTime, Days, Duration, NaiveTime, TimeZone, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_port_kit::{ui, web};

pub const NAMES: [(&str, &str); 3] = [("slack", "Slack"), ("gitlab", "GitLab"), ("github", "GitHub")];
pub const DURATIONS: [(&str, &str); 6] =
    [("until_1730", "Until 17:30"), ("1h", "1 Hour"), ("4h", "4 Hours"), ("8h", "8 Hours"), ("eod", "End of the Day"), ("never", "Does Not End")];

/// When a status ends, `None` for never.
pub fn end<Z: TimeZone>(duration: &str, now: &DateTime<Z>) -> Option<DateTime<Utc>> {
    let utc = now.with_timezone(&Utc);
    let clock = |hour: u32, minute: u32| {
        let time = NaiveTime::from_hms_opt(hour, minute, 0)?;
        (0..3).find_map(|days| {
            let day = now.date_naive().checked_add_days(Days::new(days))?;
            now.timezone().from_local_datetime(&day.and_time(time)).earliest().map(|t| t.with_timezone(&Utc)).filter(|t| *t > utc)
        })
    };
    match duration {
        "1h" => Some(utc + Duration::hours(1)),
        "4h" => Some(utc + Duration::hours(4)),
        "8h" => Some(utc + Duration::hours(8)),
        "eod" => clock(23, 59),
        "never" => None,
        _ => clock(17, 30),
    }
}

/// GitLab knows only fixed lengths; the one closest in proportion is used.
fn gitlab_length(hours: f64) -> &'static str {
    let known = [("30_minutes", 0.5), ("3_hours", 3.0), ("8_hours", 8.0), ("1_day", 24.0), ("3_days", 72.0), ("7_days", 168.0), ("30_days", 720.0)];
    let far = |length: f64| (hours.max(0.01) / length).ln().abs();
    known.iter().min_by(|a, b| far(a.1).total_cmp(&far(b.1))).map_or("1_day", |(name, _)| name)
}

#[derive(Clone)]
pub struct Accounts {
    slack: String,
    gitlab: String,
    gitlab_url: String,
    github: String,
    preferred: [bool; 3],
}

#[derive(Clone)]
pub struct Status {
    pub emoji: String,
    pub text: String,
    pub until: Option<DateTime<Utc>>,
}

fn explain(reply: &web::Reply, said: String) -> String {
    match reply.status {
        401 => "the token was refused".into(),
        429 => "too many requests, try again in a minute".into(),
        500..=599 => format!("the service has problems (HTTP {})", reply.status),
        _ if !said.is_empty() => said,
        status => format!("HTTP {status}"),
    }
}

impl Accounts {
    pub fn new(preferences: &Value) -> Self {
        let get = |key: &str| text(preferences, key).trim().to_owned();
        let url = get("gitlabUrl");
        Self {
            slack: get("slackToken"),
            gitlab: get("gitlabToken"),
            gitlab_url: if url.is_empty() { "https://gitlab.com".into() } else { url.trim_end_matches('/').to_owned() },
            github: get("githubToken"),
            preferred: ["defaultSlack", "defaultGitlab", "defaultGithub"].map(|key| preferences[key] != false),
        }
    }

    pub fn configured(&self) -> Vec<&'static str> {
        let tokens = [&self.slack, &self.gitlab, &self.github];
        NAMES.iter().zip(tokens).filter(|(_, token)| !token.is_empty()).map(|((id, _), _)| *id).collect()
    }

    /// Chosen in the settings and with a token.
    pub fn usual(&self) -> Vec<&'static str> {
        let ready = self.configured();
        NAMES.iter().zip(self.preferred).filter(|((id, _), wanted)| *wanted && ready.contains(id)).map(|((id, _), _)| *id).collect()
    }

    async fn slack(&self, emoji: &str, status: Option<&Status>) -> Result<Option<String>, String> {
        let until = status.and_then(|s| s.until).map_or(0, |t| t.timestamp());
        let body = json!({"profile": {"status_text": status.map_or("", |s| s.text.as_str()), "status_emoji": emoji, "status_expiration": until}});
        let reply = web::Request::post("https://slack.com/api/users.profile.set", body).bearer(&self.slack).send().await?;
        if !reply.ok() {
            return Err(explain(&reply, String::new()));
        }
        let answer = reply.json()?;
        Ok((answer["ok"] != true).then(|| text(&answer, "error").to_owned()))
    }

    async fn set_slack(&self, status: Option<&Status>) -> Result<(), String> {
        let emoji = status.map_or("", |s| s.emoji.as_str());
        let mut error = self.slack(emoji, status).await?;
        // This team does not have the emoji. The refused call has changed nothing.
        if error.as_deref() == Some("profile_status_set_failed_not_valid_emoji") && emoji != PLAIN {
            error = self.slack(PLAIN, status).await?;
        }
        match error.as_deref() {
            None => Ok(()),
            Some("invalid_auth" | "not_authed" | "token_revoked" | "token_expired" | "account_inactive") => Err("the token was refused".into()),
            Some("missing_scope" | "not_allowed_token_type") => Err("the token needs to be a user token with the scope users.profile:write".into()),
            Some("ratelimited") => Err("too many requests, try again in a minute".into()),
            Some(other) => Err(ui::clean_line(&other.replace('_', " "), 200)),
        }
    }

    async fn set_gitlab(&self, status: Option<&Status>) -> Result<(), String> {
        let mut body = json!({"emoji": "", "message": ""});
        if let Some(status) = status {
            body = json!({"emoji": status.emoji.trim_matches(':'), "message": status.text});
            if let Some(until) = status.until {
                let hours = (until - Utc::now()).num_seconds() as f64 / 3600.0;
                body["clear_status_after"] = json!(gitlab_length(hours));
            }
        }
        let request = web::Request::new(Method::PUT, format!("{}/api/v4/user/status", self.gitlab_url)).allow_http();
        let reply = request.body(web::Body::Json(body)).header("PRIVATE-TOKEN", self.gitlab.clone()).send().await?;
        if reply.ok() {
            return Ok(());
        }
        let answer = reply.json().unwrap_or_default();
        let said = [show(&answer["message"]), show(&answer["error_description"]), show(&answer["error"])].into_iter().find(|s| !s.is_empty());
        Err(explain(&reply, said.unwrap_or_default()))
    }

    async fn set_github(&self, status: Option<&Status>) -> Result<(), String> {
        let query = "mutation ($input: ChangeUserStatusInput!) { changeUserStatus(input: $input) { status { message } } }";
        let mut input = json!({});
        if let Some(status) = status {
            input = json!({"emoji": status.emoji, "message": status.text});
            if let Some(until) = status.until {
                input["expiresAt"] = json!(until.format("%Y-%m-%dT%H:%M:%SZ").to_string());
            }
        }
        let body = json!({"query": query, "variables": {"input": input}});
        let reply = web::Request::post("https://api.github.com/graphql", body).bearer(&self.github).send().await?;
        let answer = reply.json().unwrap_or_default();
        if !reply.ok() {
            return Err(explain(&reply, show(&answer["message"])));
        }
        match answer["errors"].get(0) {
            Some(error) if error["type"] == "INSUFFICIENT_SCOPES" => Err("the token needs the scope user".into()),
            Some(error) => Err(show(&error["message"])),
            None if answer["data"]["changeUserStatus"].is_object() => Ok(()),
            None => Err("the answer was not understood".into()),
        }
    }

    /// Sets the status, or clears it without one.
    pub async fn apply(&self, service: &str, status: Option<&Status>) -> Result<(), String> {
        match service {
            "slack" => self.set_slack(status).await,
            "gitlab" => self.set_gitlab(status).await,
            _ => self.set_github(status).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    #[test]
    fn a_status_ends_at_the_next_such_time() {
        let zone = FixedOffset::east_opt(5 * 3600).unwrap();
        let ends = |duration: &str, hour: u32, minute: u32| {
            let now = zone.with_ymd_and_hms(2026, 3, 31, hour, minute, 0).unwrap();
            end(duration, &now).map(|t| t.with_timezone(&zone).format("%d %H:%M").to_string())
        };
        assert_eq!(ends("until_1730", 9, 0).as_deref(), Some("31 17:30"));
        assert_eq!(ends("until_1730", 17, 30).as_deref(), Some("01 17:30"));
        assert_eq!(ends("eod", 23, 59).as_deref(), Some("01 23:59"));
        assert_eq!(ends("4h", 22, 0).as_deref(), Some("01 02:00"));
        assert_eq!(ends("never", 9, 0), None);
    }

    #[test]
    fn gitlab_gets_the_closest_length() {
        let made: Vec<&str> = [0.0, 1.0, 1.5, 4.0, 5.5, 14.0, 9999.0].into_iter().map(gitlab_length).collect();
        assert_eq!(made, ["30_minutes", "30_minutes", "3_hours", "3_hours", "8_hours", "1_day", "30_days"]);
    }

    #[test]
    fn only_services_with_a_token_are_used() {
        let accounts = Accounts::new(&json!({"slackToken": " x ", "githubToken": "y", "defaultGithub": false, "gitlabUrl": "https://git.example.com/"}));
        assert_eq!((accounts.configured(), accounts.usual()), (vec!["slack", "github"], vec!["slack"]));
        assert_eq!(accounts.gitlab_url, "https://git.example.com");
        assert!(Accounts::new(&Value::Null).configured().is_empty());
    }
}
