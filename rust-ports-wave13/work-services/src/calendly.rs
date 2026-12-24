//! Calendly: share links, see and cancel meetings, and book an invitee into a free slot.
use crate::shared::{self, list, ACTION, RUN};
use chrono::{DateTime, Duration, Local, SecondsFormat, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::task::JoinSet;
use url::Url;

const API: &str = "https://api.calendly.com";
const TOKENS: &str = "https://calendly.com/integrations/api_webhooks";
const DASHBOARD: &str = "https://calendly.com/dashboard";
const PAGES: usize = 50;
/// Meetings shown at once; each needs its own request for the invitee.
const MEETINGS: usize = 100;

// ---------------------------------------------------------------- service

fn failure(reply: web::Reply, token: &str) -> String {
    let body = reply.json().unwrap_or_default();
    let details: Vec<&str> = list(&body["details"])
        .iter()
        .map(|d| ui::text(d, "message"))
        .filter(|m| !m.is_empty())
        .collect();
    let base = match (details.is_empty(), ui::text(&body, "message"), ui::text(&body, "title")) {
        (false, ..) => details.join(" "),
        (true, message, _) if !message.is_empty() => message.to_owned(),
        (true, _, title) => title.to_owned(),
    };
    let scopes: Vec<&str> = list(&body["required_scopes"]).iter().filter_map(Value::as_str).collect();
    match reply.status {
        401 => "Calendly rejected the access token. Check it in the extension settings.".into(),
        _ if !scopes.is_empty() => shared::scrub(
            &format!("The access token lacks a permission this needs: {}", scopes.join(", ")),
            token,
        ),
        429 | 500.. => reply.success().err().unwrap_or_default(),
        _ if !base.is_empty() => shared::scrub(&base, token),
        _ => reply.success().err().unwrap_or_default(),
    }
}

async fn call(token: &str, method: Method, address: &str, body: Option<Value>) -> Result<Value, String> {
    let mut request = web::Request::new(method, address).bearer(token);
    if let Some(body) = body {
        request.body = web::Body::Json(body);
    }
    let reply = request.send().await?;
    if !reply.ok() {
        return Err(failure(reply, token));
    }
    if reply.body.is_empty() {
        return Ok(Value::Null);
    }
    reply.json()
}

fn address(path: &str, query: &[(&str, &str)]) -> Result<String, String> {
    let mut url = Url::parse(API).map_err(|_| "Invalid address")?;
    url.set_path(path);
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    Ok(url.into())
}

/// The next page must stay with Calendly: it is requested with the token.
fn next_page(first: &str, page: &Value) -> Result<Option<String>, String> {
    if let Some(next) = page["next_page"].as_str().filter(|n| !n.is_empty()) {
        let url = Url::parse(next).map_err(|_| "Calendly sent an invalid page address")?;
        if url.scheme() != "https" || url.host_str() != Some("api.calendly.com") || url.port().is_some() {
            return Err("Calendly sent a page address outside its own service".into());
        }
        return Ok(Some(next.to_owned()));
    }
    let Some(next) = page["next_page_token"].as_str().filter(|n| !n.is_empty()) else {
        return Ok(None);
    };
    let mut url = Url::parse(first).map_err(|_| "Invalid address")?;
    url.query_pairs_mut().append_pair("page_token", next);
    Ok(Some(url.into()))
}

async fn collect(token: &str, first: String) -> Result<Vec<Value>, String> {
    let mut all = vec![];
    let mut next = Some(first.clone());
    for _ in 0..PAGES {
        let Some(address) = next else { return Ok(all) };
        let page = call(token, Method::GET, &address, None).await?;
        let rows = page["collection"].as_array().ok_or("Calendly sent an unexpected answer")?;
        all.extend(rows.iter().cloned());
        next = next_page(&first, &page["pagination"])?;
    }
    if next.is_some() {
        return Err("Calendly returned too many results to show".into());
    }
    Ok(all)
}

async fn me(token: &str) -> Result<Value, String> {
    let user = call(token, Method::GET, &format!("{API}/users/me"), None).await?["resource"].clone();
    if ui::text(&user, "uri").is_empty() {
        return Err("Calendly sent an unexpected answer".into());
    }
    Ok(user)
}

async fn event_types(token: &str, user: &Value) -> Result<Vec<Value>, String> {
    let query = [
        ("user", ui::text(user, "uri")),
        ("active", "true"),
        ("count", "100"),
        ("sort", "name:asc"),
    ];
    collect(token, address("/event_types", &query)?).await
}

/// `https://api.calendly.com/<resource>/<id>` to the id, ready for a path.
fn id_of(uri: &str) -> String {
    let id = uri.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
    shared::segment(id.split(['?', '#']).next().unwrap_or_default())
}

fn stamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Free start times. Calendly accepts at most seven days, starting in the future.
async fn free_times(
    token: &str,
    event_type: &str,
    from: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Result<Vec<String>, String> {
    let from = from.max(Utc::now() + Duration::seconds(60));
    if until <= from {
        return Err("That time is too close or has passed. Choose another one.".into());
    }
    let (from, until) = (stamp(from), stamp(until));
    let query = [
        ("event_type", event_type),
        ("start_time", from.as_str()),
        ("end_time", until.as_str()),
    ];
    let times = collect(token, address("/event_type_available_times", &query)?).await?;
    Ok(times
        .iter()
        .filter(|t| t["status"] == "available" && shared::local(ui::text(t, "start_time")).is_some())
        .map(|t| ui::text(t, "start_time").to_owned())
        .collect())
}

async fn single_use_link(token: &str, event_type: &str) -> Result<String, String> {
    let body = json!({"max_event_count": 1, "owner": event_type, "owner_type": "EventType"});
    let reply = call(token, Method::POST, &format!("{API}/scheduling_links"), Some(body)).await?;
    web::safe_link(ui::text(&reply["resource"], "booking_url"))
        .ok_or_else(|| "Calendly created no usable link".into())
}

// ---------------------------------------------------------------- lists

fn minutes(event_type: &Value) -> String {
    event_type["duration"].as_i64().map_or_else(String::new, |n| format!("{n} min"))
}

fn show_share(user: &Value, types: &[Value], one_time_first: bool, state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let slug = ui::text(user, "slug");
    let own = ui::text(user, "scheduling_url");
    let mine = vec![
        view.action("Copy My Link", "copy", own),
        view.action("Open My Page", "open", own),
        refresh.clone(),
    ];
    let mut general = vec![ui::list_item("me", "Copy My Link", &format!("/{slug}"), None, mine)];
    let dashboard = vec![view.action("Open Dashboard", "open", DASHBOARD), refresh.clone()];
    general.push(ui::list_item("dashboard", "Open Calendly Dashboard", "", None, dashboard));
    let rows = types
        .iter()
        .enumerate()
        .map(|(index, event)| {
            let mut ids = vec![
                view.action("Copy Meeting URL", "copy", ui::text(event, "scheduling_url")),
                view.action("Copy Single Use Link", "single", ui::text(event, "uri")),
            ];
            if one_time_first {
                ids.reverse();
            }
            ids.push(refresh.clone());
            let slug = ui::text(event, "slug");
            let subtitle = if slug.is_empty() { String::new() } else { format!("/{slug}") };
            let name = ui::clean_line(ui::text(event, "name"), 200);
            ui::list_item(&format!("t-{index}"), &name, &subtitle, Some(&minutes(event)), ids)
        })
        .collect::<Vec<_>>();
    let mut children = vec![ui::section("Calendly", general)];
    if !rows.is_empty() {
        children.push(ui::section("Event Types", rows));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search event types"}), children);
    shared::finish(view, state, "Share Meeting Link", root)
}

fn show_types(types: &[Value], state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows: Vec<Value> = types
        .iter()
        .enumerate()
        .map(|(index, event)| {
            let link = ui::text(event, "scheduling_url");
            let uri = ui::text(event, "uri");
            let ids = vec![
                view.action("Copy Scheduling Link", "copy", link),
                view.action("Open Scheduling Page", "open", link),
                view.action("Copy Next Available Times", "times", json!({"uri": uri, "link": link})),
                view.action("Create Single-Use Link", "single", uri),
                view.action("Book Meeting", "book", uri),
                refresh.clone(),
            ];
            let short = link.trim_start_matches("https://").trim_start_matches("http://");
            let name = ui::clean_line(ui::text(event, "name"), 200);
            let mut item = ui::list_item(&format!("t-{index}"), &name, short, None, ids);
            let kind = ui::text(event, "kind").replace('_', " ");
            item["props"]["accessories"] = json!([{"text": minutes(event)}, {"tag": kind}]);
            item["props"]["keywords"] = json!([
                ui::text(event, "slug"),
                shared::shorten(ui::text(event, "description_plain"), 300),
            ]);
            item
        })
        .collect();
    if rows.is_empty() {
        let ids = [refresh, view.action("Open Dashboard", "open", DASHBOARD)];
        rows.push(ui::empty(
            "List.EmptyView",
            "No active event types",
            "Create or turn on an event type in Calendly, then refresh.",
            &ids,
        ));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search event types"}), rows);
    shared::finish(view, state, "Event Types", root)
}

fn join_link(meeting: &Value) -> Option<String> {
    let place = &meeting["location"];
    web::safe_link(ui::text(place, "join_url")).or_else(|| web::safe_link(ui::text(place, "location")))
}

/// The next 90 days, each meeting with its first invitee under `invitee`.
async fn meetings(token: &str) -> Result<Vec<Value>, String> {
    let user = me(token).await?;
    let now = Utc::now();
    let (from, until) = (stamp(now), stamp(now + Duration::days(90)));
    let query = [
        ("user", ui::text(&user, "uri")),
        ("status", "active"),
        ("min_start_time", from.as_str()),
        ("max_start_time", until.as_str()),
        ("sort", "start_time:asc"),
        ("count", "100"),
    ];
    let mut all = collect(token, address("/scheduled_events", &query)?).await?;
    all.truncate(MEETINGS);
    let mut waiting = all.iter().enumerate().map(|(i, m)| (i, id_of(ui::text(m, "uri")))).collect::<Vec<_>>();
    waiting.reverse();
    let mut running = JoinSet::new();
    let mut found = vec![];
    loop {
        while running.len() < 5 {
            let Some((index, id)) = waiting.pop() else { break };
            let token = token.to_owned();
            running.spawn(async move {
                let page = address(
                    &format!("/scheduled_events/{id}/invitees"),
                    &[("count", "100"), ("status", "active")],
                );
                let page = match page {
                    Ok(page) => call(&token, Method::GET, &page, None).await,
                    Err(error) => Err(error),
                };
                (index, page.map(|p| p["collection"][0].clone()).unwrap_or_default())
            });
        }
        match running.join_next().await {
            Some(Ok(pair)) => found.push(pair),
            Some(Err(_)) => {}
            None => break,
        }
    }
    for (index, invitee) in found {
        all[index]["invitee"] = invitee;
    }
    Ok(all)
}

fn show_meetings(all: &[Value], state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let today = Local::now().date_naive();
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for (index, meeting) in all.iter().enumerate() {
        let start = shared::local(ui::text(meeting, "start_time"));
        let day = start.map_or_else(|| "Date unknown".into(), |s| shared::day_name(s.date_naive(), today));
        let invitee = &meeting["invitee"];
        let name = ui::clean_line(ui::text(meeting, "name"), 200);
        let mut ids = vec![];
        if let Some(link) = join_link(meeting) {
            ids.push(view.action("Join Meeting", "open", link.as_str()));
            ids.push(view.action("Copy Meeting Link", "copy", link));
        }
        let email = ui::text(invitee, "email");
        if !email.is_empty() {
            ids.push(view.action("Copy Invitee Email", "copy", email));
        }
        if let Some(link) = web::safe_link(ui::text(invitee, "reschedule_url")) {
            ids.push(view.action("Reschedule Meeting", "open", link));
        }
        let who = ui::clean_line(ui::text(invitee, "name"), 200);
        let cancel = view.action(
            "Cancel Meeting",
            "cancel",
            json!({"uri": ui::text(meeting, "uri"), "name": name, "who": who,
                   "when": shared::moment(ui::text(meeting, "start_time"))}),
        );
        shared::destructive(&mut view, &cancel);
        ids.extend([cancel, refresh.clone()]);
        let mut item = ui::list_item(&format!("m-{index}"), &name, &who, None, ids);
        let mut accessories = vec![];
        let place = ui::text(&meeting["location"], "type").replace('_', " ");
        if !place.is_empty() {
            accessories.push(json!({"text": place}));
        }
        let clock = |at: DateTime<Local>| at.format("%H:%M").to_string();
        let end = shared::local(ui::text(meeting, "end_time")).map(clock);
        accessories.push(json!({"text": match (start.map(clock), end) {
            (Some(start), Some(end)) => format!("{start} to {end}"),
            (Some(start), None) => start,
            _ => "Time unknown".into(),
        }}));
        item["props"]["accessories"] = json!(accessories);
        item["props"]["keywords"] = json!([who, email, place]);
        match sections.last_mut() {
            Some((title, rows)) if *title == day => rows.push(item),
            _ => sections.push((day, vec![item])),
        }
    }
    let children = if sections.is_empty() {
        vec![ui::empty(
            "List.EmptyView",
            "No upcoming meetings",
            "Meetings booked through Calendly for the next 90 days appear here.",
            &[refresh],
        )]
    } else {
        sections.into_iter().map(|(title, rows)| ui::section(&title, rows)).collect()
    };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search upcoming meetings"}), children);
    shared::finish(view, state, "Upcoming Meetings", root)
}

// ---------------------------------------------------------------- booking

/// Places an invitee can choose. Round-robin hosts bring their own.
fn places(event_type: &Value) -> &[Value] {
    if event_type["pooling_type"] == "round_robin" {
        return &[];
    }
    list(&event_type["locations"])
}

fn place(event_type: &Value, index: &str, details: &str) -> Result<Option<Value>, String> {
    let options = places(event_type);
    if options.is_empty() {
        return Ok(None);
    }
    let chosen = index
        .parse::<usize>()
        .ok()
        .and_then(|i| options.get(i))
        .ok_or("Choose where the meeting takes place")?;
    let kind = ui::text(chosen, "kind");
    let details = details.trim();
    let given = match kind {
        "outbound_call" => {
            let digits: String = details
                .chars()
                .filter(|c| !c.is_whitespace() && !matches!(c, '(' | ')' | '.' | '-'))
                .collect();
            let number = digits.strip_prefix('+').unwrap_or(&digits);
            if !(7..=15).contains(&number.len()) || !number.bytes().all(|b| b.is_ascii_digit()) {
                return Err("Enter the invitee's phone number, with the country code".into());
            }
            details
        }
        "ask_invitee" if details.is_empty() => return Err("Enter where the meeting takes place".into()),
        "ask_invitee" => details,
        _ => ui::text(chosen, "location"),
    };
    let mut result = json!({"kind": kind});
    if !given.is_empty() {
        result["location"] = json!(given);
    }
    Ok(Some(result))
}

fn valid_email(text: &str) -> bool {
    let Some((name, domain)) = text.split_once('@') else { return false };
    !name.is_empty()
        && !text.chars().any(|c| c.is_whitespace() || c.is_control())
        && !domain.contains('@')
        && domain.split('.').count() > 1
        && domain.split('.').all(|part| !part.is_empty())
}

async fn show_form(token: &str, state: &mut Value) -> Result<Value, String> {
    if state["types"].as_array().is_none() {
        let user = me(token).await?;
        state["types"] = Value::Array(event_types(token, &user).await?);
        state["zone"] = user["timezone"].clone();
    }
    let types = state["types"].clone();
    let types = list(&types);
    let form = state["form"].clone();
    let text = |key: &str| ui::text(&form, key);
    let Some(chosen) = types.iter().find(|t| t["uri"] == form["eventTypeUri"]).or(types.first()) else {
        return Ok(show_types(&[], state));
    };
    let uri = ui::text(chosen, "uri");
    state["form"]["eventTypeUri"] = json!(uri);
    let week = state["week"].as_i64().unwrap_or(0).clamp(0, 51);
    let from = Utc::now() + Duration::days(week * 7);
    let times = free_times(token, uri, from, from + Duration::days(7)).await;

    let mut view = ui::View::default();
    let pick_type = view.callback("type", Value::Null);
    let pick_place = view.callback("place", Value::Null);
    let mut ids = vec![view.submit("Book Meeting", "save", Value::Null)];
    ids.push(view.action("Show Later Times", "week", week + 1));
    if week > 0 {
        ids.push(view.action("Show Earlier Times", "week", week - 1));
    }
    ids.push(view.action("Reload Times", "refresh", Value::Null));

    let mut fields = vec![
        shared::choice(
            "eventTypeUri",
            "Event Type",
            uri,
            Some(&pick_type),
            types.iter().map(|t| {
                let name = ui::clean_line(ui::text(t, "name"), 200);
                (ui::text(t, "uri").to_owned(), format!("{name} · {}", minutes(t)))
            }),
        ),
        shared::required(shared::input("Form.TextField", "name", "Invitee Name", text("name"), "Full name")),
        shared::required(shared::input("Form.TextField", "email", "Email", text("email"), "name@example.com")),
    ];
    let range = format!(
        "{} to {}",
        from.with_timezone(&Local).format("%b %-d"),
        (from + Duration::days(7)).with_timezone(&Local).format("%b %-d"),
    );
    let note = match &times {
        Ok(times) if times.is_empty() => format!("Nothing is free from {range}. Try Show Later Times."),
        Ok(_) => format!("Free times from {range}, in your time zone."),
        Err(error) => format!("The free times could not be loaded. {error}"),
    };
    let options = std::iter::once((String::new(), "Choose a time".to_owned()))
        .chain(times.unwrap_or_default().into_iter().map(|t| {
            let title = shared::moment(&t);
            (t, title)
        }));
    fields.push(shared::choice("startTime", "Time", text("startTime"), None, options));
    fields.push(ui::node("Form.Description", json!({"title": "", "text": note}), vec![]));

    let options = places(chosen);
    if !options.is_empty() {
        let index = text("locationIndex").parse::<usize>().ok().filter(|i| *i < options.len()).unwrap_or(0);
        fields.push(shared::choice(
            "locationIndex",
            "Location",
            &index.to_string(),
            Some(&pick_place),
            options.iter().enumerate().map(|(i, option)| {
                let kind = ui::text(option, "kind");
                let title = match (ui::text(option, "location"), kind) {
                    ("", "ask_invitee") => "Ask the invitee".into(),
                    ("", "outbound_call") => "I call the invitee".into(),
                    ("", kind) => kind.replace('_', " "),
                    (place, _) => ui::clean_line(place, 200),
                };
                (i.to_string(), title)
            }),
        ));
        let details = match ui::text(&options[index], "kind") {
            "outbound_call" => Some(("Invitee's Phone", "+1 415 555 1234")),
            "ask_invitee" => Some(("Meeting Place", "Where the invitee wants to meet")),
            _ => None,
        };
        if let Some((title, hint)) = details {
            let value = text("locationDetails");
            fields.push(shared::required(shared::input("Form.TextField", "locationDetails", title, value, hint)));
        }
    }
    let mut props = json!({"actionIds": ids});
    if state["from"] == "types" {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let root = ui::node("Form", props, fields);
    Ok(shared::finish(view, state, "Book Meeting", root))
}

/// `Ok(None)` when the user declined.
async fn book(ctx: &ExtensionContext, token: &str, state: &Value) -> Result<Option<Value>, String> {
    let form = &state["form"];
    let name = ui::clean_line(ui::text(form, "name"), 300);
    let email = ui::text(form, "email").trim();
    if name.is_empty() {
        return Err("Enter the invitee's name".into());
    }
    if !valid_email(email) {
        return Err("Enter a valid email address".into());
    }
    let start_text = ui::text(form, "startTime");
    let start = shared::local(start_text).ok_or("Choose a time")?.with_timezone(&Utc);
    let uri = ui::text(form, "eventTypeUri");
    let event_type = call(token, Method::GET, &format!("{API}/event_types/{}", id_of(uri)), None)
        .await?["resource"]
        .clone();
    let uri = ui::text(&event_type, "uri");
    let location = place(&event_type, ui::text(form, "locationIndex"), ui::text(form, "locationDetails"))?;
    let length = event_type["duration"].as_i64().unwrap_or(1).clamp(1, 1440);
    let free = free_times(token, uri, start - Duration::seconds(60), start + Duration::minutes(length)).await?;
    if !free.iter().any(|t| shared::local(t).is_some_and(|t| t == start)) {
        return Err("That time is no longer free. Choose another one.".into());
    }
    let when = shared::moment(start_text);
    let title = format!("Book {}?", ui::clean_line(ui::text(&event_type, "name"), 200));
    let message = format!("{name} ({email}) on {when}. Calendly sends the invitation.");
    if !shared::confirm(ctx, &title, &message, "Book Meeting", false).await? {
        return Ok(None);
    }
    let (first, last) = name.split_once(' ').unwrap_or((&name, ""));
    let zone = Some(ui::text(state, "zone")).filter(|z| !z.is_empty()).unwrap_or("UTC");
    let mut invitee = json!({"name": name, "first_name": first, "email": email, "timezone": zone});
    if !last.is_empty() {
        invitee["last_name"] = json!(last);
    }
    let mut body = json!({"event_type": uri, "start_time": start_text, "invitee": invitee});
    if let Some(location) = location {
        body["location"] = location;
    }
    let created = call(token, Method::POST, &format!("{API}/invitees"), Some(body)).await?;
    Ok(Some(json!({
        "name": name, "email": email, "when": when,
        "reschedule": created["resource"]["reschedule_url"],
        "cancel": created["resource"]["cancel_url"],
    })))
}

fn show_booked(booked: &Value, state: &mut Value) -> Value {
    state["form"] = json!({});
    state["week"] = json!(0);
    let mut view = ui::View::default();
    let mut ids = vec![view.action("Book Another Meeting", "again", Value::Null)];
    ids.push(view.action("Copy Invitee Email", "copy", ui::text(booked, "email")));
    for (title, key) in [("Open Reschedule Page", "reschedule"), ("Open Cancellation Page", "cancel")] {
        if let Some(link) = web::safe_link(ui::text(booked, key)) {
            ids.push(view.action(title, "open", link));
        }
    }
    let markdown = format!(
        "# Meeting booked\n\n**{}**\n\n{}",
        ui::escape_markdown(ui::text(booked, "name")),
        ui::escape_markdown(ui::text(booked, "when")),
    );
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]);
    let reply = shared::finish(view, state, "Book Meeting", root);
    shared::with_toast(reply, true, "Meeting booked", "")
}

// ---------------------------------------------------------------- commands

fn heading(command: &str) -> &'static str {
    match command {
        "upcoming-meetings" => "Upcoming Meetings",
        "event-types" => "Event Types",
        "book-meeting" => "Book Meeting",
        _ => "Share Meeting Link",
    }
}

async fn show(command: &str, payload: &Value, state: &mut Value) -> Value {
    let token = shared::pref(payload, "accessToken");
    if token.is_empty() {
        return shared::setup(
            state,
            heading(command),
            "Add a Calendly personal access token in the settings. Create one in Calendly under \
             Integrations, API and webhooks.",
            Some(TOKENS),
        );
    }
    let result = if command == "book-meeting" || state["screen"] == "book" {
        show_form(&token, state).await
    } else if command == "upcoming-meetings" {
        meetings(&token).await.map(|all| show_meetings(&all, state))
    } else {
        match me(&token).await {
            Ok(user) => match event_types(&token, &user).await {
                Ok(types) if command == "event-types" => {
                    state["types"] = Value::Array(types.clone());
                    state["zone"] = user["timezone"].clone();
                    Ok(show_types(&types, state))
                }
                Ok(types) => {
                    let one_time = shared::pref(payload, "defaultAction") == "one-time";
                    Ok(show_share(&user, &types, one_time, state))
                }
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        }
    };
    result.unwrap_or_else(|error| shared::problem(state, "Could not load Calendly", &error))
}

async fn copy_times(ctx: &ExtensionContext, token: &str, data: &Value) -> CoreResult {
    let now = Utc::now();
    let times = free_times(token, ui::text(data, "uri"), now, now + Duration::days(7)).await?;
    if times.is_empty() {
        return Err("Nothing is free in the next 7 days".into());
    }
    let lines: Vec<String> = times.iter().take(5).map(|t| format!("- {}", shared::moment(t))).collect();
    let message = format!(
        "These times work for me:\n\n{}\n\nMore times: {}",
        lines.join("\n"),
        ui::text(data, "link"),
    );
    ui::copy_text(ctx, &message, "Copied available times").await
}

async fn cancel(ctx: &ExtensionContext, token: &str, data: &Value) -> Result<bool, String> {
    let who = match ui::text(data, "who") {
        "" => "the invitees",
        who => who,
    };
    let title = format!("Cancel {}?", ui::text(data, "name"));
    let message = format!("{}. Calendly tells {who} about it.", ui::text(data, "when"));
    if !shared::confirm(ctx, &title, &message, "Cancel Meeting", true).await? {
        return Ok(false);
    }
    let address = format!("{API}/scheduled_events/{}/cancellation", id_of(ui::text(data, "uri")));
    call(token, Method::POST, &address, Some(json!({}))).await?;
    Ok(true)
}

fn remember(state: &mut Value, payload: &Value) {
    if let Some(values) = payload["formValues"].as_object() {
        for (key, value) in values {
            state["form"][key] = value.clone();
        }
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    if op == RUN {
        return Ok(show(command, payload, state).await);
    }
    if op != ACTION {
        return Ok(sdk::unchanged());
    }
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(show(command, payload, state).await);
    };
    if let Some(done) = shared::common(ctx, &verb, &data).await {
        return done;
    }
    let token = shared::pref(payload, "accessToken");
    let uri = data.as_str().unwrap_or_default();
    let chosen = &payload["formValues"]["value"];
    match verb.as_str() {
        "single" => {
            return Ok(match single_use_link(&token, uri).await {
                Ok(link) => ui::copy_text(ctx, &link, "Copied single-use link").await?,
                Err(error) => ui::toast("Could not create a link", &error, false),
            })
        }
        "times" => {
            return Ok(copy_times(ctx, &token, &data)
                .await
                .unwrap_or_else(|error| ui::toast("Could not copy times", &error, false)))
        }
        "cancel" => {
            return match cancel(ctx, &token, &data).await {
                Ok(false) => Ok(sdk::unchanged()),
                // Show what Calendly has now, also when the answer to the request was lost.
                Ok(true) => {
                    let list = show(command, payload, state).await;
                    Ok(shared::with_toast(list, true, "Meeting cancelled", ""))
                }
                Err(error) => {
                    let list = show(command, payload, state).await;
                    Ok(shared::with_toast(list, false, "Could not cancel the meeting", &error))
                }
            }
        }
        "book" => {
            state["screen"] = json!("book");
            state["from"] = json!("types");
            state["form"] = json!({"eventTypeUri": uri});
            state["week"] = json!(0);
        }
        "back" => state["screen"] = json!("list"),
        "type" => {
            state["form"]["eventTypeUri"] = chosen.clone();
            state["form"]["locationIndex"] = json!("0");
            state["week"] = json!(0);
        }
        "place" => state["form"]["locationIndex"] = chosen.clone(),
        "week" => state["week"] = data,
        "again" => state["form"] = json!({}),
        "save" => {
            remember(state, payload);
            let snapshot = state.clone();
            return match book(ctx, &token, &snapshot).await {
                Ok(Some(booked)) => Ok(show_booked(&booked, state)),
                Ok(None) => Ok(sdk::unchanged()),
                Err(error) => {
                    // A slot that was taken disappears from the list; the typed text stays.
                    let form = show(command, payload, state).await;
                    Ok(shared::with_toast(form, false, "Meeting not booked", &error))
                }
            };
        }
        _ => {}
    }
    Ok(show(command, payload, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paging_stays_with_calendly() {
        let first = "https://api.calendly.com/event_types?count=100";
        assert_eq!(next_page(first, &json!({})), Ok(None));
        assert_eq!(next_page(first, &json!({"next_page": null, "next_page_token": null})), Ok(None));
        let next = "https://api.calendly.com/event_types?page_token=x";
        assert_eq!(next_page(first, &json!({"next_page": next})), Ok(Some(next.into())));
        assert_eq!(
            next_page(first, &json!({"next_page_token": "a b"})),
            Ok(Some("https://api.calendly.com/event_types?count=100&page_token=a+b".into()))
        );
        for bad in ["https://evil.example/x", "http://api.calendly.com/x", "https://api.calendly.com:8443/x", "nope"] {
            assert!(next_page(first, &json!({"next_page": bad})).is_err(), "{bad}");
        }
    }

    #[test]
    fn ids_cannot_leave_their_path() {
        assert_eq!(id_of("https://api.calendly.com/scheduled_events/AB-12"), "AB-12");
        assert_eq!(id_of("AB-12?x=1"), "AB-12");
        assert!(!id_of("https://x/..%2F").contains('/'));
        assert_eq!(id_of(""), "");
    }

    #[test]
    fn places_follow_the_event_type() {
        let event = json!({"locations": [
            {"kind": "zoom_conference"}, {"kind": "physical", "location": "Office 5"},
            {"kind": "outbound_call"}, {"kind": "ask_invitee"}]});
        assert_eq!(place(&event, "0", ""), Ok(Some(json!({"kind": "zoom_conference"}))));
        assert_eq!(place(&event, "1", "x"), Ok(Some(json!({"kind": "physical", "location": "Office 5"}))));
        assert_eq!(
            place(&event, "2", " +1 (415) 555-1234 "),
            Ok(Some(json!({"kind": "outbound_call", "location": "+1 (415) 555-1234"})))
        );
        for bad in ["", "12345", "call me", "+7٧٧٧٧٧٧٧", "1234567890123456"] {
            assert!(place(&event, "2", bad).is_err(), "{bad}");
        }
        assert!(place(&event, "3", "  ").is_err());
        assert_eq!(
            place(&event, "3", "Кафе у парка").unwrap().unwrap()["location"],
            "Кафе у парка"
        );
        assert!(place(&event, "9", "").is_err() && place(&event, "", "").is_err());
        let shared_hosts = json!({"pooling_type": "round_robin", "locations": [{"kind": "physical"}]});
        assert_eq!(place(&shared_hosts, "0", ""), Ok(None));
        assert_eq!(place(&json!({"locations": null}), "0", ""), Ok(None));
    }

    #[test]
    fn email_addresses_are_checked() {
        assert!(valid_email("a.b+c@mail.example.com") && valid_email("имя@пример.рф"));
        for bad in ["", "a", "a@b", "a b@c.de", "@c.de", "a@@c.de", "a@c..de", "a@.de"] {
            assert!(!valid_email(bad), "{bad}");
        }
    }

    #[test]
    fn join_links_are_real_links() {
        let at = |place: Value| join_link(&json!({"location": place}));
        assert_eq!(at(json!({"join_url": "https://zoom.us/j/1"})).as_deref(), Some("https://zoom.us/j/1"));
        assert_eq!(at(json!({"location": "https://meet.example/x"})).as_deref(), Some("https://meet.example/x"));
        assert_eq!(at(json!({"location": "Office"})), None);
        assert_eq!(at(json!({"join_url": "javascript:alert(1)"})), None);
        assert_eq!(at(Value::Null), None);
    }
}
