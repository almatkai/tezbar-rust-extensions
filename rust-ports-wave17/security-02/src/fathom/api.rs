//! The requests to Fathom, and its answers in the shape the pages use.
use crate::kit::{self, array, text, Fault};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.fathom.ai/external/v1";
const NAME: &str = "Fathom";
/// A page of meetings comes with their transcripts.
const PAGE_LIMIT: usize = 32 * 1024 * 1024;
const TEXT: usize = 2 * 1024 * 1024;

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Task {
    pub words: String,
    pub by_user: bool,
    pub done: bool,
    pub at: String,
    pub link: String,
    pub who: String,
    pub team: String,
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Meeting {
    pub id: String,
    pub title: String,
    pub meeting_title: String,
    pub url: String,
    pub share: String,
    pub created: String,
    pub seconds: Option<i64>,
    pub invitees: Vec<String>,
    pub by: String,
    pub team: String,
    pub tasks: Vec<Task>,
    pub summary: String,
    pub transcript: String,
    /// Everything a search looks at, in lower case.
    #[serde(skip)]
    pub hay: String,
}

impl Meeting {
    pub fn index(&mut self) {
        self.hay = [&*self.title, &*self.meeting_title, &*self.summary, &*self.transcript].join("\n").to_lowercase();
    }

    pub fn date(&self) -> Option<DateTime<Local>> {
        date(&self.created)
    }

    /// Whether every word of `words` occurs somewhere.
    pub fn has(&self, words: &[String]) -> bool {
        words.iter().all(|word| self.hay.contains(word))
    }
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Member {
    pub name: String,
    pub email: String,
    pub created: String,
    pub team: String,
}

impl Member {
    pub fn domain(&self) -> &str {
        self.email.split('@').nth(1).unwrap_or_default()
    }

    pub fn since(&self) -> Option<String> {
        date(&self.created).map(|at| at.format("%b %-d, %Y").to_string())
    }
}

pub fn date(raw: &str) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(raw).ok().map(|at| at.with_timezone(&Local))
}

pub fn key(preferences: &Value) -> Result<String, Fault> {
    let key = text(preferences, "fathomApiKey").trim();
    if key.is_empty() {
        return Err(Fault::setup("API Key Missing", "Add your Fathom API key in the extension settings. Fathom makes one under Settings > API Access."));
    }
    if key.len() > 1000 || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Fault::setup("API Key Not Valid", "The key in the extension settings contains characters that a Fathom key cannot have."));
    }
    Ok(key.to_owned())
}

pub fn is_id(id: &str) -> bool {
    (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn request(key: &str, method: reqwest::Method, path: &str) -> web::Request {
    // The kit follows no redirect here, so the key stays with Fathom.
    web::Request::new(method, format!("{API}{path}")).header("X-Api-Key", key).timeout(30).limit(PAGE_LIMIT)
}

fn unreachable(message: String) -> Fault {
    Fault::titled("Fathom Not Reached", message)
}

async fn get(key: &str, path: &str) -> Result<Value, Fault> {
    let reply = kit::read(|| request(key, reqwest::Method::GET, path)).await.map_err(unreachable)?;
    if reply.status == 422 {
        return Err(Fault::titled("Nothing to Download", "This recording has no audio or video to download."));
    }
    kit::judge(reply, NAME)
}

/// Asks Fathom to prepare the recording as a file. Not repeated by itself.
pub async fn prepare(key: &str, id: &str) -> Result<Value, Fault> {
    let reply = request(key, reqwest::Method::POST, &format!("/recordings/{id}/download")).send().await.map_err(unreachable)?;
    if reply.status == 422 {
        return Err(Fault::titled("Nothing to Download", "This recording has no audio or video to download."));
    }
    kit::judge(reply, NAME)
}

pub async fn prepared(key: &str, id: &str, job: &str) -> Result<Value, Fault> {
    get(key, &format!("/recordings/{id}/downloads/{job}")).await
}

/// Which meetings to ask for.
#[derive(Clone, Copy)]
pub enum Pick<'a> {
    All,
    RecordedBy(&'a str),
    Invited(&'a str),
}

/// One page of meetings, newest first, and where the next one starts.
pub async fn meetings(key: &str, pick: Pick<'_>, cursor: Option<&str>) -> Result<(Vec<Meeting>, Option<String>), Fault> {
    let (name, value) = match pick {
        Pick::All => ("", ""),
        Pick::RecordedBy(email) => ("recorded_by[]", email),
        Pick::Invited(email) => ("calendar_invitees[]", email),
    };
    let mut pairs = vec![("cursor", cursor.unwrap_or_default()), (name, value)];
    pairs.retain(|(_, value)| !value.is_empty());
    pairs.extend(["include_action_items", "include_summary", "include_transcript"].map(|name| (name, "true")));
    let answer = get(key, &kit::address("/meetings", &pairs)).await?;
    let found = array(&answer["items"]).iter().filter_map(meeting).collect();
    let next = answer["next_cursor"].as_str().filter(|next| !next.is_empty() && next.len() < 4000).map(str::to_owned);
    Ok((found, next.filter(|next| Some(next.as_str()) != cursor)))
}

pub async fn summary(key: &str, id: &str) -> Result<String, Fault> {
    let answer = get(key, &format!("/recordings/{id}/summary")).await?;
    let inner = if answer["summary"].is_object() { &answer["summary"] } else { &answer };
    let words = text(inner, "markdown_formatted");
    Ok(ui::bounded(if words.is_empty() { text(inner, "text") } else { words }, TEXT))
}

pub async fn transcript(key: &str, id: &str) -> Result<String, Fault> {
    let answer = get(key, &format!("/recordings/{id}/transcript")).await?;
    Ok(spoken(&answer["transcript"]))
}

pub async fn teams(key: &str) -> Result<Vec<String>, Fault> {
    let answer = get(key, "/teams").await?;
    let mut names: Vec<String> = array(&answer["items"]).iter().map(|team| line(team, "name")).filter(|name| !name.is_empty()).take(200).collect();
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup();
    Ok(names)
}

pub async fn members(key: &str, team: &str) -> Result<Vec<Member>, Fault> {
    let mut pairs = vec![("team", team)];
    pairs.retain(|(_, value)| !value.is_empty());
    let path = if pairs.is_empty() { "/team_members".into() } else { kit::address("/team_members", &pairs) };
    let answer = get(key, &path).await?;
    let member = |raw: &Value| Member { name: line(raw, "name"), email: line(raw, "email"), created: line(raw, "created_at"), team: line(raw, "team") };
    Ok(array(&answer["items"]).iter().map(member).filter(|m| !m.name.is_empty() && !m.email.is_empty()).collect())
}

fn line(value: &Value, name: &str) -> String {
    ui::clean_line(text(value, name), 1000)
}

fn moment(value: &Value) -> String {
    let at = line(value, "timestamp");
    if at.is_empty() { "00:00:00".into() } else { at }
}

/// The transcript as text: who, when, and what was said.
fn spoken(parts: &Value) -> String {
    let part = |part: &Value| {
        let speaker = part["speaker"].as_str().unwrap_or_else(|| text(&part["speaker"], "display_name"));
        let (speaker, at) = (ui::clean_line(speaker, 200), moment(part));
        let who = if speaker.is_empty() { format!("({at})") } else { format!("**{speaker}** ({at})") };
        format!("{who}:\n{}", text(part, "text"))
    };
    ui::bounded(&array(parts).iter().map(part).collect::<Vec<_>>().join("\n\n"), TEXT)
}

fn meeting(raw: &Value) -> Option<Meeting> {
    let id = raw["recording_id"].as_str().map(str::to_owned).or_else(|| raw["recording_id"].as_u64().map(|id| id.to_string()))?;
    let start = date(text(raw, "recording_start_time"));
    if !is_id(&id) || text(raw, "recording_start_time").is_empty() {
        return None;
    }
    let seconds = date(text(raw, "recording_end_time")).zip(start).map(|(end, start)| (end - start).num_seconds()).filter(|s| *s > 0);
    let task = |raw: &Value| {
        let assignee = &raw["assignee"];
        let who = [line(assignee, "name"), line(assignee, "email"), "Unassigned".into()].into_iter().find(|who| !who.is_empty());
        let at = line(raw, "recording_timestamp");
        Task {
            words: line(raw, "description"),
            by_user: raw["user_generated"] == true,
            done: raw["completed"] == true,
            at: if at.is_empty() { "00:00:00".into() } else { at },
            link: web::safe_link(text(raw, "recording_playback_url")).unwrap_or_default(),
            who: who.unwrap_or_default(),
            team: line(assignee, "team"),
        }
    };
    let title = line(raw, "title");
    let mut made = Meeting {
        id,
        title: if title.is_empty() { "Untitled".into() } else { title },
        meeting_title: line(raw, "meeting_title"),
        url: web::safe_link(text(raw, "url")).unwrap_or_default(),
        share: web::safe_link(text(raw, "share_url")).unwrap_or_default(),
        created: line(raw, "created_at"),
        seconds,
        invitees: array(&raw["calendar_invitees"]).iter().map(|person| line(person, "email")).filter(|email| !email.is_empty()).take(1000).collect(),
        by: line(&raw["recorded_by"], "name"),
        team: line(&raw["recorded_by"], "team"),
        tasks: array(&raw["action_items"]).iter().map(task).filter(|task| !task.words.is_empty()).take(500).collect(),
        summary: ui::bounded(text(&raw["summary"], "markdown_formatted"), TEXT),
        transcript: spoken(&raw["transcript"]),
        hay: String::new(),
    };
    if made.created.is_empty() {
        made.created = line(raw, "recording_start_time");
    }
    made.index();
    Some(made)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    pub fn sample(id: u64, title: &str, created: &str) -> Meeting {
        meeting(&json!({
            "recording_id": id, "title": title, "url": format!("https://fathom.video/calls/{id}"), "share_url": "javascript:alert(1)", "created_at": created,
            "recording_start_time": "2026-03-01T10:00:00Z", "recording_end_time": "2026-03-01T11:05:00Z",
            "calendar_invitees": [{"email": "a@x.example"}, {"name": "no address"}, 3],
            "recorded_by": {"name": "Ann", "team": "Sales"},
            "action_items": [{"description": " Send\u{7} it ", "assignee": {"email": "b@x.example"}}, {"description": ""}],
            "summary": {"markdown_formatted": "## Бюджет\n\nAgreed"},
            "transcript": [{"speaker": {"display_name": "Ann"}, "text": "Hello there", "timestamp": "00:00:05"}, {"text": "Hm"}],
        }))
        .unwrap()
    }

    #[test]
    fn meetings_keep_what_is_shown() {
        let it = sample(7, "Plan", "2026-03-01T10:00:01Z");
        assert_eq!((it.id.as_str(), it.seconds, it.share.as_str()), ("7", Some(3900), ""));
        assert_eq!(it.transcript, "**Ann** (00:00:05):\nHello there\n\n(00:00:00):\nHm");
        assert_eq!((it.tasks.len(), it.tasks[0].words.as_str(), it.tasks[0].who.as_str(), it.invitees.len()), (1, "Send it", "b@x.example", 1));
        assert!(it.has(&["бюджет".into(), "hello".into(), "plan".into()]) && !it.has(&["plan".into(), "missing".into()]));
        for bad in [json!({}), json!(1), json!({"recording_id": "../x", "recording_start_time": "2026-03-01T10:00:00Z"}), json!({"recording_id": 5})] {
            assert_eq!(meeting(&bad), None, "{bad}");
        }
    }

    #[test]
    fn keys_are_checked_without_being_repeated() {
        assert_eq!(key(&json!({"fathomApiKey": " abc "})).as_deref(), Ok("abc"));
        for bad in ["", "a b", "a\nb", "ключ"] {
            let fault = key(&json!({"fathomApiKey": bad})).unwrap_err();
            assert!(fault.settings && (bad.is_empty() || !fault.message.contains(bad)));
        }
    }
}
