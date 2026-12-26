//! Voicenotes: the recordings of an account with their transcripts, read through the interface that
//! Voicenotes offers for Obsidian. The user makes the token for it in the settings of the service.
use crate::kit::{self, array, text, After, App, Choice, Fault, Page, Row, View};
use crate::net::Service;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};
use url::Url;

const FIRST: &str = "https://api.voicenotes.com/api/integrations/obsidian-sync/recordings";
/// The service decides how large a page is, so there is a limit to how many are asked for.
const PAGES: usize = 60;
const NOTES: usize = 5000;
const ALL: &str = "all";
const KEEP: &str = "tag";

/// Voicenotes writes line breaks as HTML.
fn transcript(raw: &str) -> String {
    let mut out = raw.to_owned();
    for mark in ["<br>", "<br/>", "<br />"] {
        out = out.replace(mark, "\n");
    }
    kit::plain(&out, 400_000)
}

fn tags(raw: &Value) -> Vec<String> {
    let names = array(raw).iter().map(|tag| kit::line(tag["name"].as_str().or(tag.as_str()).unwrap_or_default()));
    names.filter(|name| !name.is_empty()).take(50).collect()
}

/// What the screen keeps of a recording. One without an id cannot be opened, so it is left out.
fn note(raw: &Value) -> Option<Value> {
    let id = [&raw["id"], &raw["recording_id"]].into_iter().map(kit::id).find(|id| !id.is_empty())?;
    let seconds = raw["duration"].as_f64().or_else(|| text(raw, "duration").parse().ok()).filter(|n| n.is_finite() && *n >= 0.0);
    Some(json!({
        "id": id, "title": kit::line(text(raw, "title")), "transcript": transcript(text(raw, "transcript")),
        "created": text(raw, "created_at"), "seconds": seconds.map(f64::round), "tags": tags(&raw["tags"]),
    }))
}

/// The address of the page after this one. The token goes to no other place.
fn next(answer: &Value) -> Result<Option<String>, Fault> {
    let Some(raw) = answer["links"]["next"].as_str().filter(|raw| !raw.is_empty()) else { return Ok(None) };
    let (first, next) = (Url::parse(FIRST).ok(), Url::parse(raw).ok());
    let same = first.zip(next).filter(|(first, next)| {
        next.scheme() == "https" && next.host_str() == first.host_str() && next.port().is_none() && next.path() == first.path() && next.username().is_empty() && next.password().is_none()
    });
    let (_, next) = same.ok_or_else(|| Fault::titled("Unexpected Answer", "Voicenotes named a page at another place, so not all recordings could be loaded."))?;
    Ok(Some(next.into()))
}

async fn recordings(token: &str) -> Result<(Vec<Value>, bool), Fault> {
    let service = Service { name: "Voicenotes", reason: |answer| answer["message"].as_str().or(answer["error"].as_str()).map(str::to_owned), secret: token.into() };
    let (mut notes, mut address, mut pages) = (vec![], Some(FIRST.to_owned()), 0);
    while let Some(url) = address.take() {
        if pages == PAGES || notes.len() >= NOTES {
            return Ok((notes, true));
        }
        pages += 1;
        // This only reads: the lists say that nothing was copied before and nothing was deleted.
        let ask = || Request::post(url.as_str(), json!({"last_synced_note_updated_at": null, "obsidian_deleted_recording_ids": []})).bearer(token).header("X-API-KEY", token).limit(16 * 1024 * 1024).timeout(30);
        let reply = service.ask(ask).await?;
        if matches!(reply.status, 401 | 403) {
            return Err(Fault::setup("Token Not Accepted", "Voicenotes did not accept the token. Copy it again from Settings > Integrations > Obsidian on voicenotes.com."));
        }
        let answer = service.judge(&reply)?;
        let page = answer["data"].as_array().ok_or_else(|| Fault::titled("Unexpected Answer", "Voicenotes sent an answer without a list of recordings."))?;
        notes.extend(page.iter().filter_map(note));
        address = next(&answer)?;
    }
    Ok((notes, false))
}

fn title(note: &Value) -> &str {
    Some(text(note, "title")).filter(|title| !title.is_empty()).unwrap_or("Untitled Note")
}

fn length(note: &Value) -> String {
    note["seconds"].as_f64().map(|seconds| format!("{seconds}s")).unwrap_or_default()
}

fn actions(note: &Value, view: &mut View) -> Vec<String> {
    let page = format!("https://voicenotes.com/notes/{}", crate::net::part(text(note, "id")));
    let mut ids = vec![view.action("Open in Browser", "open", page)];
    if !text(note, "transcript").is_empty() {
        // The words are looked up when they are copied, so that the list stays small.
        ids.push(view.action("Copy Transcript", "copy-transcript", note["id"].clone()));
    }
    ids
}

struct Notes;

impl App for Notes {
    fn home(&self, _: &Value) -> Value {
        json!({"local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["note"].is_object() {
            return Ok(());
        }
        let token = kit::token(payload, "token", "Voicenotes API Token", "Copy your token from Settings > Integrations > Obsidian on voicenotes.com into the extension settings.")?;
        let (notes, cut) = recordings(&token).await?;
        screen["rows"] = json!(notes);
        screen["cut"] = json!(cut);
        if screen["tag"].is_null() {
            screen["tag"] = json!(kit::remembered(ctx, KEEP).await.unwrap_or_else(|| ALL.into()));
        }
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let rows = array(&screen["rows"]);
        if screen["note"].is_object() || rows.is_empty() {
            return None;
        }
        let names: BTreeSet<&str> = rows.iter().flat_map(|note| array(&note["tags"])).filter_map(Value::as_str).collect();
        let mut options = kit::options(&[(ALL, "All Tags")]);
        options.extend(names.into_iter().take(500).map(|name| (format!("#{name}"), name.to_owned())));
        Some(Choice { tooltip: "Filter by Tag", key: "tag", selected: chosen(screen), reload: false, keep: Some(KEEP) }.build(view, &options))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["note"].is_object() {
            return draw_note(&screen["note"], view);
        }
        let (query, tag) = (text(screen, "query"), chosen(screen).strip_prefix('#'));
        let (found, more) = kit::chosen(screen, |note| {
            let tags = array(&note["tags"]);
            tag.is_none_or(|tag| tags.iter().any(|one| one == tag)) && {
                let names: Vec<&str> = tags.iter().filter_map(Value::as_str).collect();
                kit::fits(query, &format!("{} {} {}", title(note), names.join(" "), text(note, "transcript")))
            }
        });
        let mut rows = vec![];
        for note in found {
            let mut actions = actions(note, view);
            actions.push(view.action("Show Details", "show", note["id"].clone()));
            actions.push(kit::refresh(view));
            let mut accessories: Vec<Value> = array(&note["tags"]).iter().filter_map(Value::as_str).take(3).map(|name| kit::tag(name, "blue")).collect();
            accessories.push(kit::note(length(note)));
            rows.push(Row { id: text(note, "id"), title: title(note), subtitle: &kit::day(text(note, "created")), icon: kit::glyph("🎙️"), accessories, actions }.build());
        }
        let refresh = kit::refresh(view);
        let (name, about) = if array(&screen["rows"]).is_empty() { ("No Recordings", "Your Voicenotes account has no recordings yet.") } else { ("No Results", "No recording fits this search and tag.") };
        if screen["cut"] == true && !rows.is_empty() {
            rows = vec![ui::section(&format!("{} recordings loaded; there are more", array(&screen["rows"]).len()), rows)];
        }
        let rows = kit::rows_or(rows, name, about, &[refresh]);
        Page::new("Voicenotes", kit::list(rows, kit::searched("Search your Voicenotes", screen, more)))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, screen: &mut Value) -> Result<After, Fault> {
        let one = if screen["note"].is_object() { Some(&screen["note"]) } else { array(&screen["rows"]).iter().find(|note| note["id"] == data) };
        let note = one.ok_or_else(Fault::unknown)?;
        match verb {
            "show" => Ok(After::Push(json!({"note": note}))),
            "copy-transcript" => {
                ui::copy_text(ctx, text(note, "transcript"), "").await?;
                Ok(After::Said("Copied the transcript".into()))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

/// The chosen tag, or all of them when no recording has it any more.
fn chosen(screen: &Value) -> &str {
    let tag = text(screen, "tag");
    let known = tag.strip_prefix('#').is_some_and(|name| array(&screen["rows"]).iter().any(|note| array(&note["tags"]).iter().any(|one| one == name)));
    if known { tag } else { ALL }
}

fn draw_note(note: &Value, view: &mut View) -> Page {
    let tags: Vec<&str> = array(&note["tags"]).iter().filter_map(Value::as_str).collect();
    let facts = [kit::fact("Created", kit::day_and_time(text(note, "created"))), kit::fact("Duration", length(note)), kit::fact("Tags", tags.join(", "))];
    let words = kit::prose(text(note, "transcript"));
    let words = if words.is_empty() { "*This recording has no transcript.*" } else { &words };
    let actions = actions(note, view);
    Page::new(title(note), kit::detail(words, &facts, actions))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Notes, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pages_of_the_same_place_are_followed() {
        let follow = |raw: &str| next(&json!({"links": {"next": raw}}));
        assert_eq!(follow(&format!("{FIRST}?page=2")).unwrap().unwrap(), format!("{FIRST}?page=2"));
        assert_eq!(next(&json!({"links": null})).unwrap(), None);
        assert_eq!(next(&json!([])).unwrap(), None);
        for bad in ["http://api.voicenotes.com/api/integrations/obsidian-sync/recordings", "https://evil.example/api/integrations/obsidian-sync/recordings", "https://api.voicenotes.com/other", "https://a@api.voicenotes.com/api/integrations/obsidian-sync/recordings", "x"] {
            assert!(follow(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn recordings_of_any_shape_are_read() {
        let full = note(&json!({"id": 7, "title": "Идея\n🙂", "duration": 61.6, "transcript": "a<br>b<br />c", "tags": [{"name": "x"}, null, 5]})).unwrap();
        assert_eq!((text(&full, "id"), title(&full), text(&full, "transcript"), length(&full)), ("7", "Идея 🙂", "a\nb\nc", "62s".into()));
        assert_eq!(full["tags"], json!(["x"]));
        let bare = note(&json!({"recording_id": "r", "duration": "x"})).unwrap();
        assert_eq!((title(&bare), length(&bare)), ("Untitled Note", String::new()));
        for bad in [json!(null), json!([]), json!("x"), json!({"id": null})] {
            assert_eq!(note(&bad), None);
        }
    }

    #[test]
    fn a_tag_that_is_gone_shows_everything() {
        let mut screen = json!({"tag": "#x", "rows": [{"tags": ["x"]}]});
        assert_eq!(chosen(&screen), "#x");
        screen["tag"] = json!("#y");
        assert_eq!(chosen(&screen), ALL);
    }
}
