//! Spanish TV Guide: channels, what is on now, today's schedule and programme details.
use crate::shared::{self, Step};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://spanish-tv-guide-api.vercel.app/api/guide";
const SERVICE: &str = "The TV guide";
/// Channels per step. The feed has about two hundred.
const PAGE: i64 = 60;
/// Programmes shown before the one that is on now.
const EARLIER: usize = 2;

struct Programme {
    name: String,
    url: String,
    start: DateTime<Utc>,
}

/// A channel's programmes in order, and the place of the one that is on now.
fn schedule(channel: &Value, now: DateTime<Utc>) -> (Vec<Programme>, Option<usize>) {
    let mut out: Vec<Programme> = shared::list(&channel["schedule"])
        .iter()
        .filter_map(|p| {
            let start = DateTime::parse_from_rfc3339(ui::text(p, "startTime")).ok()?.with_timezone(&Utc);
            let name = shared::unescape(&shared::show(&p["name"]));
            (!name.is_empty()).then(|| Programme { name, url: shared::show(&p["url"]), start })
        })
        .collect();
    out.sort_by_key(|p| p.start);
    let live = out.iter().rposition(|p| p.start <= now);
    (out, live)
}

fn clock(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local).format("%H:%M").to_string()
}

fn same(channel: &Value, name: &str) -> bool {
    shared::show(&channel["name"]) == name
}

async fn channels(state: &mut Value, fresh: bool) -> CoreResult {
    let data = match shared::get(SERVICE, &format!("{API}/channels"), fresh).await {
        Ok(data) if data.is_array() => data,
        other => {
            let reason = other.err().unwrap_or_else(|| "The guide has changed and cannot be read".into());
            return Ok(shared::failed(state, "Could not load the TV guide", &reason, ""));
        }
    };
    let (now, needle) = (Utc::now(), shared::query(state).to_lowercase());
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let shown = usize::try_from(shared::wanted(state).saturating_mul(PAGE)).unwrap_or(0);
    let (mut rows, mut more) = (vec![], false);
    for channel in shared::list(&data) {
        let name = shared::show(&channel["name"]);
        let (programmes, live) = schedule(channel, now);
        let on = live.and_then(|at| programmes.get(at)).map(|p| p.name.clone()).unwrap_or_default();
        if name.is_empty() || !(name.to_lowercase().contains(&needle) || on.to_lowercase().contains(&needle)) {
            continue;
        }
        if rows.len() >= shown {
            more = true;
            break;
        }
        let from = live.unwrap_or(0).saturating_sub(EARLIER);
        let labels: Vec<(String, String)> = programmes
            .iter()
            .enumerate()
            .skip(from)
            .take(30)
            .map(|(at, p)| (shared::clip(&p.name, 60), if Some(at) == live { format!("{} · On now", clock(p.start)) } else { clock(p.start) }))
            .collect();
        let labels: Vec<(&str, String)> = labels.iter().map(|(name, time)| (name.as_str(), time.clone())).collect();
        let mut panel = ui::node("List.Item.Detail", json!({}), vec![]);
        panel["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), shared::labels("List.Item.Detail", &labels));
        let actions = [view.action("Show Schedule", "push", json!({"channel": name})), refresh.clone()];
        let mut row = shared::row(&format!("channel-{name}"), &name, &on, &shared::picture(&channel["icon"]), &[], &actions);
        row["children"] = json!([panel]);
        rows.push(row);
    }
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "No channels found", "Search for a channel or for a programme that is on now", &[refresh], None));
    }
    let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Channel or programme", "pagination": {"hasMore": more}});
    Ok(shared::finish(state, view, "Spanish TV Guide", ui::node("List", props, rows)))
}

async fn one_channel(state: &mut Value, fresh: bool) -> CoreResult {
    let name = shared::show(&shared::top(state)["channel"]);
    let data = match shared::get(SERVICE, &format!("{API}/channels"), fresh).await {
        Ok(data) => data,
        Err(reason) => return Ok(shared::failed(state, "Could not load the schedule", &reason, "")),
    };
    let channel = shared::list(&data).iter().find(|channel| same(channel, &name)).cloned().unwrap_or_default();
    let (programmes, live) = schedule(&channel, Utc::now());
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let icon = shared::picture(&channel["icon"]);
    let mut rows = vec![];
    for (at, programme) in programmes.iter().enumerate().skip(live.unwrap_or(0).saturating_sub(EARLIER)).take(100) {
        let time = clock(programme.start);
        let screen = json!({"programme": programme.name, "url": programme.url, "time": time, "on": name, "icon": icon});
        let actions = [view.action("Show Programme", "push", screen), refresh.clone()];
        let note = if Some(at) == live { "On now" } else { "" };
        rows.push(shared::row(&format!("programme-{at}"), &format!("{time}  {}", programme.name), "", &icon, &[note.to_owned()], &actions));
    }
    if rows.is_empty() {
        return Ok(shared::notice(state, view, "No schedule for today", &name, &[refresh], None));
    }
    let root = ui::node("List", json!({"navigationTitle": name}), vec![ui::section(&name, rows)]);
    Ok(shared::finish(state, view, &name, root))
}

async fn programme(state: &mut Value, fresh: bool) -> CoreResult {
    let screen = shared::top(state);
    let (name, page) = (shared::show(&screen["programme"]), web::safe_link(ui::text(&screen, "url")).unwrap_or_default());
    if page.is_empty() {
        return Ok(shared::failed(state, &name, "The guide has no details for this programme", ""));
    }
    let url = format!("{API}/program?url={}", sdk::encode_component(&page));
    let data = match shared::get(SERVICE, &url, fresh).await {
        Ok(data) => data,
        Err(reason) => return Ok(shared::failed(state, "Could not load the programme", &reason, &page)),
    };
    let about = shared::unescape(&shared::prose(&data["description"], 4000));
    let about = if about.is_empty() { "The guide has no description of this programme.".into() } else { about };
    let text = format!("# {}\n\n{}{}\n", ui::escape_markdown(&name), shared::figure(&shared::picture(&data["imageUrl"])), ui::escape_markdown(&about));
    let mut view = ui::View::default();
    let actions = [view.action("Open in Browser", "open", page.as_str()), view.action("Refresh", "refresh", Value::Null)];
    let metadata = shared::labels("Detail", &[("Channel", shared::show(&screen["on"])), ("Starts at", shared::show(&screen["time"]))]);
    Ok(shared::finish(state, view, &name, shared::detail(&text, metadata, &actions)))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { fresh } => fresh,
        Step::Verb(..) => false,
    };
    let screen = shared::top(state);
    if screen["programme"].is_string() {
        programme(state, fresh).await
    } else if screen["channel"].is_string() {
        one_channel(state, fresh).await
    } else {
        channels(state, fresh).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_started_programme_is_on_now() {
        let now = "2026-12-24T12:00:00Z".parse().unwrap();
        let at = |hour: u32, name: &str| json!({"name": name, "startTime": format!("2026-12-24T{hour:02}:00:00.000Z"), "url": ""});
        let channel = json!({"schedule": [at(13, "Later"), at(9, "Mañana"), at(12, "Now &amp; here"), json!({"name": "x", "startTime": "soon"}), json!(null)]});
        let (programmes, live) = schedule(&channel, now);
        assert_eq!(programmes.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Mañana", "Now & here", "Later"]);
        assert_eq!(live, Some(1));
        assert_eq!(schedule(&json!({"schedule": [at(13, "Later")]}), now).1, None);
        assert!(schedule(&json!({}), now).0.is_empty());
    }
}
