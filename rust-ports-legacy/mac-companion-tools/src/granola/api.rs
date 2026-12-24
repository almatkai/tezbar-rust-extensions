use super::{plain, Collection, Note, Person, MAX_COLLECTION};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    collections::BTreeSet, process::Stdio, time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    task::JoinSet,
};

#[cfg(not(feature = "protocol-fixtures"))]
const ORIGIN: &str = "https://public-api.granola.ai";
const MAX_RESPONSE: usize = 1024 * 1024;
const NOTE_PAGES: usize = 3;
const NOTES_PER_PAGE: usize = 20;
const TRANSCRIPT_PAGES: usize = 20;
pub(super) const MAX_SELECTION: usize = 6;

// The SDK keeps this state in memory for the lifetime of the command session.
// Keep the original key so a changed setting cannot switch accounts mid-session.
#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Client {
    key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NotePage {
    notes: Vec<Summary>,
    has_more: bool,
    cursor: Option<String>,
}

#[derive(Deserialize)]
struct Summary {
    id: String,
    title: Option<String>,
    created_at: String,
    deleted_at: Option<String>,
}

#[derive(Deserialize)]
struct Detail {
    id: String,
    summary_text: String,
    summary_markdown: Option<String>,
    private_notes_text: Option<String>,
    private_notes_markdown: Option<String>,
    attendees: Vec<Attendee>,
    folder_membership: Vec<Folder>,
}

#[derive(Deserialize)]
struct Attendee {
    name: Option<String>,
    email: String,
}

#[derive(Deserialize)]
struct Folder {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TranscriptPage {
    transcript: Vec<Turn>,
    has_more: bool,
    cursor: Option<String>,
}

#[derive(Deserialize)]
struct Turn {
    speaker: Speaker,
    text: String,
}

#[derive(Deserialize)]
struct Speaker {
    source: String,
    name: Option<String>,
    diarization_label: Option<String>,
}

impl Client {
    pub(super) fn new(key: &str) -> Result<Self, String> {
        if key.is_empty() {
            return Err("Set Granola API Key for Business or Enterprise access, or set Local Collection Path for offline use.".into());
        }
        if key.len() > 1024
            || !key.starts_with("grn_")
            || key.len() <= 4
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err("The Granola API key starts with grn_ and has only letters, digits, - and _.".into());
        }
        Ok(Self { key: key.into() })
    }

    pub(super) async fn import(
        &self,
        summaries: bool,
        directory: bool,
        before: &str,
    ) -> Result<(Collection, bool, bool), String> {
        let date = before.as_bytes();
        if !date.is_empty()
            && (date.len() != 10
                || !date.iter().enumerate().all(|(i, b)| {
                    if matches!(i, 4 | 7) {
                        *b == b'-'
                    } else {
                        b.is_ascii_digit()
                    }
                }))
        {
            return Err("Set Granola Created Before to a date in YYYY-MM-DD format.".into());
        }
        tokio::time::timeout(
            Duration::from_secs(32),
            self.import_inner(summaries, directory, before),
        )
        .await
        .map_err(|_| "Granola import timed out. Reopen the command to try again.")?
    }

    async fn import_inner(
        &self,
        summaries: bool,
        directory: bool,
        before: &str,
    ) -> Result<(Collection, bool, bool), String> {
        let mut data = Collection::default();
        let mut cursor = None;
        let mut cursors = BTreeSet::new();
        let mut ids = BTreeSet::new();
        for _ in 0..NOTE_PAGES {
            let mut path = page_path("/v1/notes", NOTES_PER_PAGE, cursor.as_deref());
            if !before.is_empty() {
                path.push_str("&created_before=");
                path.push_str(before);
            }
            let page: NotePage = self.get(&path).await?;
            if page.notes.len() > NOTES_PER_PAGE {
                return Err("Granola returned too many notes in a page.".into());
            }
            for summary in page.notes {
                if !valid_id(&summary.id) {
                    return Err("Granola returned an invalid note ID.".into());
                }
                if summary.deleted_at.is_none() && ids.insert(summary.id.to_ascii_lowercase()) {
                    data.notes.push(Note {
                        remote_id: Some(summary.id),
                        title: summary
                            .title
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| "Untitled meeting".into())
                            .chars()
                            .take(240)
                            .collect(),
                        date: summary.created_at.chars().take(80).collect(),
                        ..Note::default()
                    });
                }
            }
            cursor = next_cursor(page.has_more, page.cursor, &mut cursors)?;
            if cursor.is_none() {
                break;
            }
        }
        let mut skipped = false;
        if summaries || directory {
            // The list API provides IDs and titles. Details provide summaries and
            // attendee records. Fetch in small batches and preserve listing order.
            for chunk in data.notes.chunks_mut(6) {
                let mut requests = JoinSet::new();
                for (i, note) in chunk.iter().enumerate() {
                    let client = self.clone();
                    let id = note.remote_id.clone().expect("imported note ID");
                    requests.spawn(async move { (i, client.detail(&id).await) });
                }
                while let Some(result) = requests.join_next().await {
                    let (i, detail) = result.map_err(|_| "Granola detail request failed.")?;
                    let Some(detail) = detail? else {
                        chunk[i].remote_id = None;
                        skipped = true;
                        continue;
                    };
                    let note = &mut chunk[i];
                    if summaries {
                        note.markdown = detail.summary_text.chars().take(6500).collect();
                    }
                    note.folders = detail
                        .folder_membership
                        .into_iter()
                        .take(12)
                        .map(|folder| folder.name.chars().take(120).collect())
                        .collect();
                    if directory {
                        note.attendees = detail
                            .attendees
                            .into_iter()
                            .take(40)
                            .map(Attendee::person)
                            .collect();
                    }
                }
            }
            data.notes.retain(|note| note.remote_id.is_some());
        }
        Ok((data, cursor.is_some(), skipped))
    }

    async fn detail(&self, id: &str) -> Result<Option<Detail>, String> {
        if !valid_id(id) {
            return Err("Invalid Granola note ID.".into());
        }
        let (status, bytes) = self.request(&format!("/v1/notes/{id}")).await?;
        if status == 404 {
            return Ok(None);
        }
        let detail: Detail = decode(status, &bytes)?;
        if !detail.id.eq_ignore_ascii_case(id) {
            return Err("Granola returned a different note than requested.".into());
        }
        Ok(Some(detail))
    }

    pub(super) async fn note_markdown(&self, id: &str) -> Result<String, String> {
        let note = self
            .detail(id)
            .await?
            .ok_or("This Granola note is no longer available to this key.")?;
        let mut markdown = note
            .summary_markdown
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(note.summary_text);
        if let Some(private) = note
            .private_notes_markdown
            .filter(|s| !s.trim().is_empty())
            .or(note.private_notes_text.filter(|s| !s.trim().is_empty()))
        {
            markdown.push_str("\n\n## Private notes\n\n");
            markdown.push_str(&private);
        }
        Ok(markdown)
    }

    pub(super) async fn transcript(&self, id: &str) -> Result<String, String> {
        if !valid_id(id) {
            return Err("Invalid Granola note ID.".into());
        }
        let endpoint = format!("/v1/notes/{id}/transcript");
        let mut transcript = String::new();
        let mut cursor = None;
        let mut cursors = BTreeSet::new();
        for _ in 0..TRANSCRIPT_PAGES {
            let path = page_path(&endpoint, 100, cursor.as_deref());
            let page: TranscriptPage = self.get(&path).await?;
            if page.transcript.len() > 100 {
                return Err("Granola returned too many transcript entries in a page.".into());
            }
            for turn in page.transcript {
                if turn.text.trim().is_empty() {
                    continue;
                }
                let speaker = turn
                    .speaker
                    .name
                    .or(turn.speaker.diarization_label)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(turn.speaker.source);
                transcript.push_str(&plain(&speaker, 100));
                transcript.push_str(": ");
                transcript.push_str(turn.text.trim());
                transcript.push_str("\n\n");
                if transcript.len() > MAX_COLLECTION {
                    return Err("The transcript exceeds the 1 MiB clipboard limit.".into());
                }
            }
            cursor = next_cursor(page.has_more, page.cursor, &mut cursors)?;
            if cursor.is_none() {
                return if transcript.is_empty() {
                    Err("This Granola note has no transcript available to this key.".into())
                } else {
                    Ok(transcript)
                };
            }
        }
        Err("The transcript exceeds the Granola export page limit.".into())
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        let (status, bytes) = self.request(path).await?;
        decode(status, &bytes)
    }

    async fn request(&self, path: &str) -> Result<(u16, Vec<u8>), String> {
        #[cfg(not(feature = "protocol-fixtures"))]
        let (origin, protocol) = (ORIGIN, "=https");
        #[cfg(feature = "protocol-fixtures")]
        let (origin, protocol) = {
            // Fixture workers may send only the synthetic key, only to loopback.
            let port = std::env::var("TEZBAR_GRANOLA_FIXTURE_PORT")
                .ok()
                .and_then(|p| p.parse::<u16>().ok());
            if self.key != "grn_SYNTHETIC" || port.is_none() {
                return Err(
                    "The Granola fixture requires its synthetic key and loopback server.".into(),
                );
            }
            (format!("http://127.0.0.1:{}", port.unwrap()), "=http")
        };
        // -q disables curlrc. No proxy, redirect, cookies, URL globbing or
        // inherited environment. Pass the bearer header over stdin, never argv.
        let mut child = Command::new("/usr/bin/curl")
            .args([
                "-q",
                "--silent",
                "--proxy",
                "",
                "--globoff",
                "--no-location",
                "--proto",
                protocol,
                "--tlsv1.2",
                "--connect-timeout",
                "4",
                "--max-time",
                "8",
                "--header",
                "@-",
                "--header",
                "Accept: application/json",
                "--write-out",
                "%{http_code}",
                "--url",
                &format!("{origin}{path}"),
            ])
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "Cannot start the Granola HTTPS client.")?;
        let mut stdin = child.stdin.take().expect("piped curl stdin");
        stdin
            .write_all(format!("Authorization: Bearer {}\n", self.key).as_bytes())
            .await
            .map_err(|_| "Cannot authenticate the Granola request.")?;
        drop(stdin);
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .expect("piped curl stdout")
            .take((MAX_RESPONSE + 4) as u64)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| "Cannot read the Granola API response.")?;
        if bytes.len() > MAX_RESPONSE + 3 {
            let _ = child.kill().await;
            return Err("Granola response exceeds 1 MiB.".into());
        }
        if !child.wait().await.is_ok_and(|status| status.success()) {
            return Err("Granola HTTPS request failed or timed out.".into());
        }
        let body_len = bytes
            .len()
            .checked_sub(3)
            .ok_or("Missing Granola HTTP status.")?;
        let status = std::str::from_utf8(&bytes[body_len..])
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or("Invalid Granola HTTP status.")?;
        bytes.truncate(body_len);
        Ok((status, bytes))
    }
}

fn decode<T: DeserializeOwned>(status: u16, bytes: &[u8]) -> Result<T, String> {
    let message = match status {
        200 => return serde_json::from_slice(bytes).map_err(|_| "Granola returned an invalid API response.".into()),
        300..=399 => "Granola returned an unexpected redirect.",
        400 => "Granola rejected the request. Reopen the command to start a fresh session.",
        401 => "Granola rejected the API key. Check that the key is active.",
        403 => "Granola denied access. Check the key's note scopes and workspace transcript permissions.",
        404 => "The Granola note or transcript is unavailable to this key.",
        413 => "Granola could not return this meeting content within its response limit.",
        429 => "Granola is rate limiting requests. Wait before trying again.",
        500..=599 => "Granola is temporarily unavailable.",
        _ => "Granola returned an unexpected HTTP status.",
    };
    Err(message.into())
}

fn valid_id(id: &str) -> bool {
    id.get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("not_"))
        && id.len() == 18
        && id.as_bytes()[4..].iter().all(u8::is_ascii_alphanumeric)
}

fn page_path(endpoint: &str, limit: usize, cursor: Option<&str>) -> String {
    use std::fmt::Write;
    let mut path = format!("{endpoint}?page_size={limit}");
    if let Some(cursor) = cursor {
        path.push_str("&cursor=");
        for byte in cursor.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                path.push(char::from(byte));
            } else {
                let _ = write!(path, "%{byte:02X}");
            }
        }
    }
    path
}

fn next_cursor(
    has_more: bool,
    cursor: Option<String>,
    seen: &mut BTreeSet<String>,
) -> Result<Option<String>, String> {
    if !has_more {
        return Ok(None);
    }
    let cursor = cursor
        .filter(|s| !s.is_empty() && s.len() <= 2048)
        .ok_or("Granola returned a missing or oversized pagination cursor.")?;
    if !seen.insert(cursor.clone()) {
        return Err("Granola returned a repeated pagination cursor.".into());
    }
    Ok(Some(cursor))
}

impl Attendee {
    fn person(self) -> Person {
        let company = self
            .email
            .split_once('@')
            .map(|(_, domain)| domain.to_ascii_lowercase())
            .filter(|domain| {
                domain.contains('.')
                    && domain
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
                    && !matches!(
                        domain.as_str(),
                        "gmail.com"
                            | "googlemail.com"
                            | "outlook.com"
                            | "hotmail.com"
                            | "live.com"
                            | "yahoo.com"
                            | "icloud.com"
                            | "me.com"
                            | "aol.com"
                            | "proton.me"
                            | "protonmail.com"
                    )
            })
            .unwrap_or_default();
        Person {
            name: self
                .name
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| self.email.clone())
                .chars()
                .take(160)
                .collect(),
            company: company.chars().take(120).collect(),
            identity: Some(self.email.to_lowercase().chars().take(254).collect()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_documented_note_ids() {
        assert!(valid_id("Not_1a3tmYTlCICgjy"));
        for id in [
            "not_1a3tmYTlCICgj/",
            "not_1a3tmYTlCICgj?",
            "not_1a3tmYTlCICgj",
            "https://example.test",
        ] {
            assert!(!valid_id(id));
        }
    }

    #[test]
    fn opaque_cursors_cannot_change_request_parameters() {
        assert_eq!(
            page_path("/v1/notes", 20, Some("+/?&= #é")),
            "/v1/notes?page_size=20&cursor=%2B%2F%3F%26%3D%20%23%C3%A9"
        );
        let mut seen = BTreeSet::new();
        assert!(next_cursor(true, Some("once".into()), &mut seen).is_ok());
        assert!(next_cursor(true, Some("once".into()), &mut seen).is_err());
        assert!(next_cursor(true, None, &mut seen).is_err());
    }

    #[test]
    fn errors_never_echo_granola_payloads() {
        for status in [200, 302, 400, 401, 403, 404, 413, 429, 500] {
            let error = decode::<NotePage>(status, b"synthetic private content")
                .err()
                .unwrap();
            assert!(!error.contains("synthetic private content"));
        }
    }
}
