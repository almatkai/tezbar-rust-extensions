use crate::{
    array, confirm, http, open, required, text, ui, with_notice, Command, Port, REFRESH, RUN,
    SEARCH,
};
use chrono::{DateTime, Datelike, Duration, Local, Utc};
use reqwest::{Client, Method};
use serde_json::{json, Value};
use std::{sync::Arc, time::Instant};
use tezbar_extension_sdk::{self as sdk, CoreResult};
use tokio::sync::Mutex;
use url::Url;

#[derive(Clone, Default)]
pub struct Tokens(Arc<Mutex<Option<CachedToken>>>);

struct CachedToken {
    account: String,
    client: String,
    secret: String,
    token: String,
    expiry: Instant,
}

impl Tokens {
    async fn access(&self, client: &Client, prefs: &Value) -> Result<String, String> {
        let account = required(
            prefs,
            "zoomAccountId",
            "Zoom OAuth account ID in extension preferences",
        )?;
        let client_id = required(
            prefs,
            "zoomClientId",
            "Zoom OAuth client ID in extension preferences",
        )?;
        let secret = required(
            prefs,
            "zoomClientSecret",
            "Zoom OAuth client secret in extension preferences",
        )?;
        let mut cache = self.0.lock().await;
        if let Some(saved) = cache.as_ref().filter(|saved| {
            saved.account == account
                && saved.client == client_id
                && saved.secret == secret
                && saved.expiry > Instant::now()
        }) {
            return Ok(saved.token.clone());
        }

        let url = http::api("https://zoom.us/oauth/token", "/zoom/oauth/token")?;
        let body: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "account_credentials")
            .append_pair("account_id", account)
            .finish();
        let response = http::send(
            client
                .post(url)
                .basic_auth(client_id, Some(secret))
                .header("content-type", "application/x-www-form-urlencoded")
                .body(body),
        )
        .await?;
        let token = required(
            &response,
            "access_token",
            "Zoom OAuth access token in the response",
        )?;
        let ttl = response["expires_in"]
            .as_u64()
            .unwrap_or(3600)
            .clamp(1, 3600);
        *cache = Some(CachedToken {
            account: account.into(),
            client: client_id.into(),
            secret: secret.into(),
            token: token.into(),
            expiry: Instant::now() + std::time::Duration::from_secs(ttl.saturating_sub(30)),
        });
        Ok(token.into())
    }
}

pub struct Zoom<'a> {
    client: &'a Client,
    tokens: &'a Tokens,
    prefs: &'a Value,
    base: Url,
    user: &'a str,
}

impl<'a> Zoom<'a> {
    pub fn new(client: &'a Client, tokens: &'a Tokens, prefs: &'a Value) -> Result<Self, String> {
        let user = required(
            prefs,
            "zoomUserId",
            "Zoom host user ID or email in extension preferences",
        )?;
        if user == "me" || user == "." || user == ".." {
            return Err("Enter an explicit Zoom host user ID or email.".into());
        }
        Ok(Self {
            client,
            tokens,
            prefs,
            base: http::api("https://api.zoom.us/v2/", "/zoom/v2/")?,
            user,
        })
    }

    async fn request(
        &self,
        method: Method,
        parts: &[&str],
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> CoreResult {
        let url = http::endpoint(&self.base, parts);
        let token = self.tokens.access(self.client, self.prefs).await?;
        let mut request = self
            .client
            .request(method, url)
            .query(query)
            .bearer_auth(token);
        if let Some(body) = body {
            request = request.json(body);
        }
        http::send(request).await
    }

    pub async fn meetings(&self, cursor: &str) -> CoreResult {
        self.request(
            Method::GET,
            &["users", self.user, "meetings"],
            &[
                ("type", "upcoming"),
                ("page_size", "100"),
                ("next_page_token", cursor),
            ],
            None,
        )
        .await
    }

    async fn create(&self, body: &Value) -> CoreResult {
        self.request(
            Method::POST,
            &["users", self.user, "meetings"],
            &[],
            Some(body),
        )
        .await
    }
}

fn digits(value: &str) -> Option<String> {
    let mut digits = String::new();
    for ch in value.trim().chars() {
        match ch {
            '0'..='9' => digits.push(ch),
            ' ' | '-' => {}
            _ => return None,
        }
    }
    (9..=11).contains(&digits.len()).then_some(digits)
}

fn meeting_id(meeting: &Value) -> Option<String> {
    meeting["id"]
        .as_u64()
        .map(|id| id.to_string())
        .or_else(|| digits(text(meeting, "id")))
}

fn zoom_link(raw: &str, host_link: bool) -> Option<Url> {
    let link = http::link(raw)?;
    let host = link.host_str()?;
    if host != "zoom.us" && !host.ends_with(".zoom.us") {
        return None;
    }
    let allowed = if host_link {
        link.path().starts_with("/s/")
    } else {
        link.path().starts_with("/j/") || link.path().starts_with("/w/")
    };
    (allowed && link.port().is_none()).then_some(link)
}

pub fn join_link(meeting: &Value) -> Option<Url> {
    zoom_link(text(meeting, "join_url"), false)
}

pub fn label(meeting: &Value) -> &str {
    let topic = text(meeting, "topic");
    if topic.is_empty() {
        "Zoom Meeting"
    } else {
        topic
    }
}

pub fn this_week(meeting: &Value) -> bool {
    let Some(date) = DateTime::parse_from_rfc3339(text(meeting, "start_time"))
        .ok()
        .map(|date| date.with_timezone(&Local).date_naive())
    else {
        return false;
    };
    let today = Local::now().date_naive();
    let until = today + Duration::days(7 - i64::from(today.weekday().num_days_from_monday()));
    date >= today && date < until
}

fn meeting_form(state: &mut Value, meeting: &Value) -> Value {
    let mut view = ui::View::default();
    let editing = meeting_id(meeting).is_some();
    if editing {
        view.global("Back", "back", Value::Null);
    }
    state["editing"] = json!({"id":meeting_id(meeting)});
    let start = if editing {
        text(meeting, "start_time").to_owned()
    } else {
        (Utc::now() + Duration::minutes(15)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    };
    let duration = meeting["duration"].as_u64().unwrap_or(30).to_string();
    let fields = vec![
        ui::input("topic", "Topic", text(meeting, "topic"), true),
        ui::input("start", "Start (ISO 8601 with offset)", &start, true),
        ui::input("duration", "Duration (minutes)", &duration, true),
        ui::area("agenda", "Agenda", text(meeting, "agenda"), false),
    ];
    view.form(
        state,
        if editing {
            "Edit Meeting"
        } else {
            "Schedule Meeting"
        },
        fields,
        if editing {
            "Save Changes"
        } else {
            "Schedule Meeting"
        },
        "submitMeeting",
    )
}

fn schedule_body(form: &Value) -> Result<Value, String> {
    let topic = required(form, "topic", "meeting topic")?;
    if topic.chars().count() > 200 {
        return Err("Meeting topics can contain up to 200 characters.".into());
    }
    let start = DateTime::parse_from_rfc3339(text(form, "start"))
        .map_err(|_| "Enter an ISO 8601 start with timezone offset.")?
        .with_timezone(&Utc);
    if start <= Utc::now() {
        return Err("Choose a start time in the future.".into());
    }
    let duration = text(form, "duration")
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|duration| (1..=1440).contains(duration))
        .ok_or("Enter a duration between 1 and 1440 minutes.")?;
    Ok(
        json!({"topic":topic,"type":2,"start_time":start.to_rfc3339_opts(chrono::SecondsFormat::Secs,true),
        "duration":duration,"timezone":"UTC","agenda":text(form,"agenda").chars().take(2000).collect::<String>()}),
    )
}

pub async fn handle(port: &Port, command: &str, input: &mut Command<'_>) -> CoreResult {
    if command == "join-meeting" {
        if input.operation != RUN {
            return Ok(sdk::unchanged());
        }
        let id = digits(text(&input.payload["argumentValues"], "meetingId"))
            .ok_or("Enter a Zoom meeting ID with 9 to 11 digits.")?;
        let url = http::link(&format!("https://zoom.us/j/{id}")).ok_or("Invalid Zoom link.")?;
        return open(input.ctx, &url).await;
    }
    let prefs = input.prefs();
    if matches!(input.operation, SEARCH | REFRESH) && input.state["editing"].is_object() {
        return Ok(sdk::unchanged());
    }
    if command == "schedule-meeting" && input.verb().is_empty() {
        return Ok(meeting_form(input.state, &Value::Null));
    }
    let zoom = Zoom::new(&port.client, &port.zoom_tokens, &prefs)?;
    if command == "start-meeting" {
        if input.operation != RUN {
            return Ok(sdk::unchanged());
        }
        let meeting = zoom.create(&json!({"type":1})).await?;
        let url = zoom_link(text(&meeting, "start_url"), true)
            .ok_or("Meeting was created, but Zoom did not return a valid host link.")?;
        return open(input.ctx, &url)
            .await
            .map_err(|_| "Meeting was created, but Tezbar could not open its host link.".into());
    }
    let mut notice = None;
    match input.verb() {
        "editMeeting" => {
            let id = input.data().as_str().ok_or("Meeting ID is unavailable.")?;
            let meeting = zoom
                .request(Method::GET, &["meetings", id], &[], None)
                .await?;
            return Ok(meeting_form(input.state, &meeting));
        }
        "submitMeeting" => {
            let body = schedule_body(input.form())?;
            if let Some(id) = input.state["editing"]["id"].as_str() {
                zoom.request(Method::PATCH, &["meetings", id], &[], Some(&body))
                    .await?;
                input.state["actions"] = Value::Null;
                notice = Some("Meeting Updated");
            } else {
                let meeting = zoom.create(&body).await?;
                input.state["actions"] = Value::Null;
                input.state["editing"] = Value::Null;
                let mut view = ui::View::default();
                if let Some(link) = join_link(&meeting) {
                    view.global("Open Meeting", "open", json!(link.as_str()));
                    view.global("Copy Join Link", "copy", json!(link.as_str()));
                }
                view.global("Schedule Another Meeting", "new", Value::Null);
                return Ok(with_notice(
                    view.detail(input.state, "Meeting Scheduled", text(&body, "topic")),
                    "Meeting Scheduled",
                ));
            }
        }
        "deleteMeeting" => {
            if !confirm(
                input.ctx,
                "Delete Zoom Meeting?",
                "This removes the meeting from Zoom.",
            )
            .await?
            {
                return Ok(sdk::unchanged());
            }
            let id = input.data().as_str().ok_or("Meeting ID is unavailable.")?;
            zoom.request(Method::DELETE, &["meetings", id], &[], None)
                .await?;
            input.state["actions"] = Value::Null;
            notice = Some("Meeting Deleted");
        }
        "new" => return Ok(meeting_form(input.state, &Value::Null)),
        _ => {}
    }
    input.state["editing"] = Value::Null;
    let cursor = match input.verb() {
        "next" => input.data().as_str().unwrap_or_default(),
        "first" => "",
        _ => text(input.state, "cursor"),
    }
    .to_owned();
    let response = zoom.meetings(&cursor).await?;
    let mut view = ui::View::default();
    let mut rows = Vec::new();
    for meeting in array(&response["meetings"])? {
        let mut actions = join_link(meeting)
            .map(|link| ui::links(&mut view, "Join Meeting", &link))
            .unwrap_or_default();
        if let Some(id) = meeting_id(meeting) {
            actions.push(view.action("Edit Meeting", "editMeeting", json!(id)));
            actions.push(view.action("Delete Meeting", "deleteMeeting", json!(id)));
        }
        let when = DateTime::parse_from_rfc3339(text(meeting, "start_time"))
            .map(|date| {
                date.with_timezone(&Local)
                    .format("%a, %b %e · %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        rows.push(view.row(label(meeting), &when, actions));
    }
    if let Some(next) = response["next_page_token"]
        .as_str()
        .filter(|next| !next.is_empty() && *next != cursor && next.len() <= 4096)
    {
        view.global("Next Page", "next", json!(next));
    }
    if !cursor.is_empty() {
        view.global("First Page", "first", Value::Null);
    }
    input.state["cursor"] = json!(cursor);
    let result = view.list(
        input.state,
        "Upcoming Meetings",
        None,
        rows,
        "No Upcoming Meetings",
    );
    Ok(match notice {
        Some(title) => with_notice(result, title),
        None => result,
    })
}
