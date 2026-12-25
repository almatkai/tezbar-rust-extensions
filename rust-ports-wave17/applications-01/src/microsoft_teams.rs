//! Microsoft Teams: chats, people, presence and status message through Microsoft Graph.
use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    oauth::{self, Provider},
    secrets,
    tokens::{Account, Session},
};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const GRAPH: &str = "https://graph.microsoft.com/v1.0";
const SCOPE: &str = "offline_access User.Read User.Read.All Presence.ReadWrite Chat.Read Presence.Read.All";
/// The address that existing app registrations for this extension already have.
const REDIRECT: &str = "https://raycast.com/redirect?packageName=Extension";
const REGISTRATIONS: &str = "https://portal.azure.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade";
const PERSON: &str = "department,id,displayName,jobTitle,mail,userPrincipalName";
const STORE: &str = "teams";
const PRESENCES: [(&str, &str, &str, &str); 6] = [
    ("Available", "Available", "checkmark", "green"),
    ("Busy", "Busy", "circle-filled", "red"),
    ("DoNotDisturb", "Do Not Disturb", "minus", "red"),
    ("BeRightBack", "Be Right Back", "clock", "yellow"),
    ("Away", "Away", "clock", "yellow"),
    ("Offline", "Appear Offline", "xmark", "secondary"),
];

const ACCOUNT: Account = Account { vault: "account", service: "Microsoft", renew };

fn token_address(tenant: &str) -> String {
    format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token")
}

fn renew(saved: &Value) -> Request {
    let fields = [("grant_type", "refresh_token"), ("client_id", text(saved, "client")), ("refresh_token", text(saved, "refresh"))];
    oauth::token_request(&token_address(text(saved, "tenant")), &fields)
}

fn explain(description: &str) -> String {
    if description.contains("AADSTS7000218") {
        return format!("The app registration asks for a secret. In the Azure Portal open Authentication, add the platform “Mobile and desktop applications” with the address {REDIRECT} and allow public client flows.");
    }
    let code = description.split(':').next().filter(|code| code.starts_with("AADSTS") && code.len() < 20);
    let code = code.map(|code| format!(" Microsoft calls this error {code}.")).unwrap_or_default();
    format!("The code may have expired, or the client ID, the tenant ID or the redirect address is wrong. Go back and open the sign-in again.{code}")
}

/// A text inside a filter, between single quotes.
fn literal(raw: &str) -> String {
    raw.replace('\'', "''")
}

/// Every word has to be in the topic, the name of a member or the name of an app.
fn chat_filter(query: &str) -> String {
    query
        .split_whitespace()
        .map(literal)
        .map(|word| {
            format!(
                "(contains(tolower(topic),tolower('{word}')) or members/any(m:contains(tolower(m/displayName),tolower('{word}'))) \
                 or contains(tolower(lastMessagePreview/from/application/displayName),tolower('{word}')))"
            )
        })
        .collect::<Vec<_>>()
        .join(" and ")
}

fn chats_address(query: &str) -> String {
    let filter = chat_filter(query);
    let mut pairs = vec![("$expand", "members,lastMessagePreview"), ("$orderBy", "lastMessagePreview/createdDateTime desc"), ("$top", "50")];
    if !filter.is_empty() {
        pairs.push(("$filter", filter.as_str()));
    }
    kit::address(&format!("{GRAPH}/me/chats"), &pairs)
}

fn people_address(query: &str, names_only: bool) -> String {
    let word = literal(query);
    let mut filter = format!("startswith(displayName,'{word}')");
    if !names_only {
        filter += &format!(" or startswith(mail,'{word}') or startswith(userPrincipalName,'{word}')");
    }
    kit::address(&format!("{GRAPH}/users"), &[("$select", PERSON), ("$filter", &filter), ("$top", "50")])
}

fn chat_link(addresses: &[String]) -> String {
    let users: Vec<String> = addresses.iter().map(|one| sdk::encode_component(one)).collect();
    format!("https://teams.microsoft.com/l/chat/0/0?users={}", users.join(","))
}

fn call_link(addresses: &[String], video: bool) -> String {
    let users: Vec<String> = addresses.iter().map(|one| sdk::encode_component(one)).collect();
    format!("https://teams.microsoft.com/l/call/0/0?users={}{}", users.join(","), if video { "&withVideo=true" } else { "" })
}

/// The same address for the desktop app. Other addresses stay with the browser.
fn desktop(link: &str) -> Option<String> {
    let url = url::Url::parse(link).ok()?;
    let known = matches!(url.host_str()?, "teams.microsoft.com" | "teams.live.com" | "teams.cloud.microsoft") && url.scheme() == "https";
    known.then(|| format!("msteams:{}", &url.as_str()["https:".len()..]))
}

/// One chat in the shape the list shows: title, partners without the user, time.
fn chat(raw: &Value, me: &str) -> Option<Value> {
    let link = text(raw, "webUrl");
    if link.is_empty() {
        return None;
    }
    let others: Vec<&Value> = kit::array(&raw["members"]).iter().filter(|member| text(member, "userId") != me).collect();
    let gather = |key: &str| others.iter().map(|member| text(member, key).trim().to_owned()).filter(|one| !one.is_empty()).collect::<Vec<_>>();
    let (names, from) = (gather("displayName"), &raw["lastMessagePreview"]["from"]);
    let title = [text(raw, "topic").to_owned(), names.join(", "), text(&from["application"], "displayName").to_owned(), text(&from["user"], "displayName").to_owned()];
    let title = title.into_iter().find(|title| !title.trim().is_empty()).unwrap_or_else(|| "Chat Without a Name".into());
    let kind = text(raw, "chatType");
    let time = [&raw["lastMessagePreview"]["createdDateTime"], &raw["createdDateTime"]].into_iter().find_map(Value::as_str).unwrap_or_default();
    Some(json!({
        "id": raw["id"], "title": ui::clean_line(&title, 300), "kind": kind, "link": link, "time": time,
        "partner": if kind == "oneOnOne" { others.first().map(|one| one["userId"].clone()) } else { None },
        "addresses": if kind == "meeting" { vec![] } else { gather("email") },
    }))
}

fn person_address(person: &Value) -> Option<String> {
    ["mail", "userPrincipalName"].map(|key| text(person, key).trim()).into_iter().find(|one| !one.is_empty()).map(str::to_owned)
}

/// The best place first: the same word, then its start, then its middle. Names count more.
fn score(person: &Value, needle: &str) -> u32 {
    [("displayName", 3), ("mail", 2), ("userPrincipalName", 2)]
        .iter()
        .map(|(key, weight)| {
            let value = text(person, key).to_lowercase();
            let fit = if value == needle { 3 } else if value.starts_with(needle) { 2 } else { u32::from(value.contains(needle)) };
            fit * weight
        })
        .max()
        .unwrap_or(0)
}

fn rank(people: &mut [Value], query: &str) {
    let needle = query.trim().to_lowercase();
    people.sort_by_cached_key(|person| (std::cmp::Reverse(score(person, &needle)), text(person, "displayName").to_lowercase()));
}

/// Icon and colour of what Teams calls an activity.
fn activity(name: &str) -> (&'static str, &'static str) {
    match name {
        "Available" => ("checkmark", "green"),
        "Away" | "BeRightBack" | "AvailableIdle" => ("clock", "yellow"),
        "Busy" | "BusyIdle" | "InACall" | "InAConferenceCall" | "InAMeeting" => ("circle-filled", "red"),
        "DoNotDisturb" | "Presenting" | "UrgentInterruptionsOnly" | "Focusing" => ("minus", "red"),
        "OutOfOffice" => ("arrow-right", "purple"),
        _ => ("circle", "secondary"),
    }
}

/// "InAConferenceCall" as "In A Conference Call".
fn spaced(name: &str) -> String {
    let mut out = String::new();
    let mut last = ' ';
    for c in name.chars() {
        if c.is_uppercase() && !out.is_empty() && (last.is_lowercase() || last == 'A') {
            out.push(' ');
        }
        out.push(c);
        last = c;
    }
    out
}

/// The end of a status: a date, or a date with a time, in the time zone of this computer.
fn expiry(raw: &str, whole_day: bool) -> Result<Option<DateTime<Utc>>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let formats = ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S"];
    let given = DateTime::parse_from_rfc3339(raw).map(|at| at.with_timezone(&Local).naive_local()).ok();
    let given = given.or_else(|| formats.iter().find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok()));
    let end = |day: NaiveDate| NaiveTime::from_hms_opt(23, 59, 59).map(|time| day.and_time(time));
    let wanted = match given {
        Some(at) if whole_day => end(at.date()),
        Some(at) => Some(at),
        None => NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok().and_then(end),
    };
    // A time that the change to summer time skips has no meaning here.
    let at = wanted.and_then(|at| Local.from_local_datetime(&at).earliest()).ok_or("Write a date such as 2027-01-31 17:00")?;
    if at <= Local::now() { Err("The end has to be in the future".into()) } else { Ok(Some(at.with_timezone(&Utc))) }
}

fn status_body(message: Option<&str>, pinned: bool, until: Option<DateTime<Utc>>) -> Value {
    let Some(message) = message else {
        return json!({"statusMessage": {"message": {"contentType": "text", "content": null}}});
    };
    let content = format!("{message}{}", if pinned { "<pinnednote></pinnednote>" } else { "" });
    // Teams has no value for "never", its own app sends this date too.
    let end = until.map_or_else(|| "9999-12-30T23:00:00".into(), |at| at.format("%Y-%m-%dT%H:%M:%S").to_string());
    json!({"statusMessage": {"message": {"contentType": "text", "content": content}, "expiryDateTime": {"dateTime": end, "timeZone": "UTC"}}})
}

fn presence_body(availability: &str) -> Value {
    json!({"availability": availability, "activity": if availability == "Offline" { "OffWork" } else { availability }})
}

/// Pictures from the answer to a batch, by the id of the request.
fn photos(answer: &Value) -> Map<String, Value> {
    kit::array(&answer["responses"])
        .iter()
        .filter(|one| one["status"] == 200)
        .filter_map(|one| {
            let kind = one["headers"].as_object()?.iter().find(|(name, _)| name.eq_ignore_ascii_case("content-type"))?.1.as_str()?;
            let kind = kind.split(';').next().filter(|kind| matches!(*kind, "image/jpeg" | "image/png" | "image/gif")).unwrap_or("image/jpeg");
            let body = one["body"].as_str().filter(|body| body.len() < 100_000 && body.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')))?;
            Some((text(one, "id").to_owned(), json!(format!("data:{kind};base64,{body}"))))
        })
        .collect()
}

/// A refusal of Graph is nearly always a permission that an administrator has to grant.
fn graph(fault: Fault) -> Fault {
    if fault.title == "No Access" {
        return Fault::titled("Permission Missing", format!("The app registration needs these permissions, some with the consent of an administrator: {SCOPE}."));
    }
    fault
}

async fn write(session: &Session<'_>, path: &str, body: Value) -> Result<(), Fault> {
    let reply = kit::write(Request::post(format!("{GRAPH}{path}"), body).bearer(&session.token)).await?;
    // These calls answer with an empty body.
    if reply.ok() { Ok(()) } else { kit::judge(reply, "Microsoft").map(|_| ()).map_err(graph) }
}

struct Teams<'a> {
    command: &'a str,
    preferences: &'a Value,
}

impl Teams<'_> {
    fn provider(&self) -> Result<Provider, Fault> {
        let (client, tenant) = (text(self.preferences, "clientId").trim(), text(self.preferences, "tenantId").trim());
        let plain = |value: &str| !value.is_empty() && value.len() <= 200 && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'));
        if !plain(client) || !plain(tenant) {
            let message = "Register an app in the Azure Portal and enter its client ID and tenant ID in the settings of this extension.";
            return Err(Fault::setup("Set Up Microsoft Teams", message, Some(("Open App Registrations", REGISTRATIONS))));
        }
        Ok(Provider {
            account: ACCOUNT,
            authorize: format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/authorize"),
            token: token_address(tenant),
            scope: SCOPE,
            redirect: REDIRECT,
            kept: json!({"client": client, "tenant": tenant}),
            client: client.into(),
            explain,
        })
    }

    /// `None` when the user has to sign in, also after the settings name another app.
    async fn session<'c>(&self, ctx: &'c ExtensionContext) -> Result<Option<Session<'c>>, Fault> {
        let provider = self.provider()?;
        let saved = secrets::load(ctx, ACCOUNT.vault).await?;
        if saved["client"] != provider.kept["client"] || saved["tenant"] != provider.kept["tenant"] {
            return Ok(None);
        }
        Session::open(ctx, ACCOUNT).await
    }

    async fn signed_in<'c>(&self, ctx: &'c ExtensionContext) -> Result<Session<'c>, Fault> {
        self.session(ctx).await?.ok_or_else(|| Fault::titled("Signed Out", "Refresh to sign in again."))
    }

    async fn load_chats(session: &mut Session<'_>, screen: &mut Value) -> Result<(), Fault> {
        if !screen["me"].is_string() {
            let me = session.read(|token| Request::get(format!("{GRAPH}/me?$select=id")).bearer(token)).await.map_err(graph)?;
            screen["me"] = me["id"].clone();
        }
        let url = chats_address(text(screen, "query"));
        let answer = session.read(|token| Request::get(&url).bearer(token)).await.map_err(graph)?;
        let rows: Vec<Value> = kit::array(&answer["value"]).iter().filter_map(|raw| chat(raw, text(screen, "me"))).collect();
        let ids: Vec<Value> = rows.iter().map(|row| row["partner"].clone()).filter(Value::is_string).collect();
        screen["presence"] = presences(session, ids).await;
        screen["rows"] = json!(rows);
        Ok(())
    }

    async fn load_people(ctx: &ExtensionContext, session: &mut Session<'_>, screen: &mut Value) -> Result<(), Fault> {
        let query = text(screen, "query").trim().to_owned();
        let store = sdk::read_store(ctx, STORE).await?;
        let recent: Vec<Value> = kit::array(&store["recent"])
            .iter()
            .filter(|person| kit::matches(&query, &[text(person, "displayName"), text(person, "mail"), text(person, "userPrincipalName")]))
            .cloned()
            .collect();
        let mut found = vec![];
        if !query.is_empty() {
            let ask = |names_only: bool| people_address(&query, names_only);
            let answer = match session.read(|token| Request::get(ask(false)).bearer(token)).await {
                // Some organisations accept only a simple filter.
                Err(fault) if fault.message.contains("HTTP 400") => session.read(|token| Request::get(ask(true)).bearer(token)).await,
                other => other,
            };
            found = kit::array(&answer.map_err(graph)?["value"]).iter().filter(|one| one["id"].is_string() && !recent.iter().any(|known| known["id"] == one["id"])).cloned().collect();
            rank(&mut found, &query);
        }
        let ids: Vec<Value> = recent.iter().chain(&found).map(|person| person["id"].clone()).collect();
        screen["photos"] = pictures(session, &ids).await;
        screen["presence"] = presences(session, ids).await;
        (screen["recent"], screen["found"]) = (json!(recent), json!(found));
        Ok(())
    }

    /// Opening actions for one link: in the app or the browser, as the settings say.
    fn link(&self, view: &mut View, title: &str, link: &str, person: Option<&Value>) -> String {
        let target = (self.preferences["urlTarget"] != "web").then_some(link).and_then(desktop);
        view.action(title, "go", json!({"target": target.as_deref().unwrap_or(link), "person": person}))
    }

    fn draw_chats(&self, screen: &Value, view: &mut View) -> Page {
        let shared = [kit::refresh(view), view.action("Open Settings", "settings", Value::Null), view.action("Sign Out", "sign-out", Value::Null)];
        let mut rows = vec![];
        for row in kit::array(&screen["rows"]) {
            let mut actions = vec![self.link(view, "Open Chat", text(row, "link"), None)];
            let addresses: Vec<String> = kit::array(&row["addresses"]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
            if !addresses.is_empty() {
                actions.push(self.link(view, "Start Audio Call", &call_link(&addresses, false), None));
                actions.push(self.link(view, "Start Video Call", &call_link(&addresses, true), None));
            }
            actions.extend_from_slice(&shared);
            let state = screen["presence"][text(row, "partner")].as_str();
            let icon = match (text(row, "kind"), state) {
                ("oneOnOne", Some(state)) => { let (icon, color) = activity(state); kit::icon(icon, color) }
                ("oneOnOne", None) => kit::icon("person", "secondary"),
                ("meeting", _) => kit::icon("calendar", "blue"),
                _ => kit::icon("message", "blue"),
            };
            let accessories = vec![kit::note(kit::moment(text(row, "time"), "%Y-%m-%d %H:%M"))];
            let subtitle = state.map(spaced).unwrap_or_default();
            rows.push(Row { id: text(row, "id"), title: text(row, "title"), subtitle: &subtitle, icon, accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No Chats Found", "Search for a topic or the name of a member.", &shared));
        }
        Page::new("Find Chat", kit::list(rows, json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": "Search chats by topic or member"})))
    }

    fn draw_people(&self, screen: &Value, view: &mut View) -> Page {
        let shared = [kit::refresh(view), view.action("Open Settings", "settings", Value::Null), view.action("Sign Out", "sign-out", Value::Null)];
        let mut children = vec![];
        for (key, title) in [("recent", "Recently Contacted"), ("found", "Results")] {
            let mut rows = vec![];
            for person in kit::array(&screen[key]) {
                let mut actions = vec![];
                if let Some(address) = person_address(person) {
                    let to = [address.clone()];
                    actions.push(self.link(view, "Open Chat", &chat_link(&to), Some(person)));
                    actions.push(self.link(view, "Start Audio Call", &call_link(&to, false), Some(person)));
                    actions.push(self.link(view, "Start Video Call", &call_link(&to, true), Some(person)));
                    actions.push(kit::copy(view, "Copy Email Address", &address, "Copied email address"));
                }
                actions.extend_from_slice(&shared);
                let id = text(person, "id");
                let mut accessories = vec![kit::tag(kit::show(&person["jobTitle"]), "blue"), kit::tag(kit::show(&person["department"]), "secondary")];
                if let Some(state) = screen["presence"][id].as_str() {
                    accessories.push(kit::tag(spaced(state), activity(state).1));
                }
                let photo = &screen["photos"][id];
                let icon = if photo.is_string() { json!({"source": photo, "mask": "circle"}) } else { kit::icon("person", "secondary") };
                rows.push(Row { id, title: text(person, "displayName"), icon, accessories, actions, ..Row::default() }.build());
            }
            if !rows.is_empty() {
                children.push(ui::section(title, rows));
            }
        }
        if children.is_empty() {
            let (title, hint) = if text(screen, "query").trim().is_empty() { ("Find People", "Type the start of a name or an email address.") } else { ("Nobody Found", "Try the start of the first name or of the email address.") };
            children.push(ui::empty("List.EmptyView", title, hint, &shared));
        }
        Page::new("Find User", kit::list(children, json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": "Search people by name or email"})))
    }

    async fn update_status(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let message = ui::bounded(text(form, "message"), 4000).trim().to_owned();
        let presence = text(form, "availability").to_owned();
        if message.is_empty() && presence.is_empty() {
            return Err(kit::invalid(screen, payload, &[("message", "Write a message or choose a presence".into())]));
        }
        let length = message.chars().count();
        if length > 280 {
            return Err(kit::invalid(screen, payload, &[("message", format!("{length} of 280 allowed characters"))]));
        }
        let until = expiry(text(form, "expiry"), form["expireAtEndOfDay"] == true).map_err(|error| kit::invalid(screen, payload, &[("expiry", error)]))?;
        kit::typed(screen, payload);
        let session = self.signed_in(ctx).await?;
        if PRESENCES.iter().any(|(id, ..)| *id == presence) {
            write(&session, "/me/presence/setUserPreferredPresence", presence_body(&presence)).await?;
        }
        if !message.is_empty() {
            write(&session, "/me/presence/setStatusMessage", status_body(Some(&message), form["pinned"] == true, until)).await.map_err(|fault| {
                let before = if presence.is_empty() { "" } else { " The presence was changed." };
                Fault { message: format!("{}{before}", fault.message), ..fault }
            })?;
        }
        let kept = screen["values"].clone();
        kit::remember(ctx, STORE, "form", kept).await?;
        let end = until.map_or_else(|| "It stays until you clear it.".into(), |at| format!("It is cleared on {}.", at.with_timezone(&Local).format("%Y-%m-%d at %H:%M")));
        Ok(After::Said("Status Updated".into(), if message.is_empty() { String::new() } else { end }))
    }
}

/// What people are doing, by id. Without the permission the lists work, only without this.
async fn presences(session: &mut Session<'_>, ids: Vec<Value>) -> Value {
    if ids.is_empty() {
        return json!({});
    }
    let body = json!({"ids": ids.into_iter().take(100).collect::<Vec<_>>()});
    let answer = session.read(|token| Request::post(format!("{GRAPH}/communications/getPresencesByUserId"), body.clone()).bearer(token).timeout(4)).await.unwrap_or_default();
    kit::array(&answer["value"])
        .iter()
        .filter_map(|one| {
            let state = ["activity", "availability"].map(|key| text(one, key)).into_iter().find(|state| !state.is_empty() && *state != "PresenceUnknown")?;
            Some((text(one, "id").to_owned(), json!(state)))
        })
        .collect::<Map<_, _>>()
        .into()
}

/// Pictures of the first people. One request asks for twenty, more are not allowed.
async fn pictures(session: &mut Session<'_>, ids: &[Value]) -> Value {
    let requests: Vec<Value> = ids
        .iter()
        .filter_map(Value::as_str)
        .take(20)
        .map(|id| json!({"id": id, "method": "GET", "url": format!("/users/{}/photos/48x48/$value", sdk::encode_component(id))}))
        .collect();
    if requests.is_empty() {
        return json!({});
    }
    let body = json!({"requests": requests});
    let answer = session.read(|token| Request::post(format!("{GRAPH}/$batch"), body.clone()).bearer(token).timeout(5)).await.unwrap_or_default();
    photos(&answer).into()
}

fn draw_presence(screen: &Value, view: &mut View) -> Page {
    let shared = [kit::refresh(view), view.action("Open Settings", "settings", Value::Null), view.action("Sign Out", "sign-out", Value::Null)];
    let mut rows: Vec<Value> = PRESENCES
        .iter()
        .map(|(id, title, icon, color)| {
            let mut actions = vec![view.action("Set Presence", "presence", *id)];
            actions.extend_from_slice(&shared);
            let accessories = if screen["current"] == *id { vec![kit::tag("Active", "green")] } else { vec![] };
            Row { id, title, icon: kit::icon(icon, color), accessories, actions, ..Row::default() }.build()
        })
        .collect();
    let mut actions = vec![view.action("Clear Presence", "presence", "")];
    actions.extend_from_slice(&shared);
    rows.push(Row { id: "clear", title: "Clear Presence", subtitle: "Let Teams decide", icon: kit::icon("arrow-left", "secondary"), actions, ..Row::default() }.build());
    Page::new("Set Presence", kit::list(rows, json!({"searchBarPlaceholder": "Filter"})))
}

fn draw_status(screen: &Value, view: &mut View) -> Page {
    let update = view.submit("Update Status", "status", Value::Null);
    let actions = vec![update, view.action("Clear Status", "clear-status", Value::Null), view.action("Open Settings", "settings", Value::Null), view.action("Sign Out", "sign-out", Value::Null)];
    let mut options = vec![json!(["", "Do Not Change"])];
    options.extend(PRESENCES.iter().map(|(id, title, ..)| json!([id, title])));
    let fields = vec![
        kit::field("Dropdown", "availability", "Presence", screen, json!(""), json!({"options": options})),
        kit::field("TextArea", "message", "Message", screen, json!(""), json!({"placeholder": "Up to 280 characters"})),
        kit::field("Checkbox", "pinned", "", screen, json!(false), json!({"label": "Show when people message me"})),
        kit::field("DatePicker", "expiry", "Clear After", screen, Value::Null, json!({"placeholder": "YYYY-MM-DD HH:MM, empty for never"})),
        kit::field("Checkbox", "expireAtEndOfDay", "", screen, json!(false), json!({"label": "Clear at the end of that day"})),
    ];
    Page::new("Set Status", kit::form(fields, actions))
}

impl App for Teams<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "home", "server": matches!(self.command, "findChat" | "findUser"), "query": ""})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "code" {
            return Ok(());
        }
        let session = self.session(ctx).await?;
        screen["signedOut"] = json!(session.is_none());
        let Some(mut session) = session else { return Ok(()) };
        match self.command {
            "findChat" => Self::load_chats(&mut session, screen).await,
            "findUser" => Self::load_people(ctx, &mut session, screen).await,
            "setPresence" => {
                let answer = session.read(|token| Request::get(format!("{GRAPH}/me/presence")).bearer(token)).await.map_err(graph)?;
                screen["current"] = answer["availability"].clone();
                Ok(())
            }
            _ => {
                if screen["values"].is_null() {
                    let mut values = sdk::read_store(ctx, STORE).await?["form"].clone();
                    if values.is_object() {
                        // An end that has passed would only be refused.
                        if expiry(text(&values, "expiry"), values["expireAtEndOfDay"] == true).is_err() {
                            values["expiry"] = Value::Null;
                        }
                        screen["values"] = values;
                    }
                }
                Ok(())
            }
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "code" {
            return oauth::code_form("Microsoft", screen, view);
        }
        if screen["signedOut"] == true {
            let actions = vec![view.action("Sign In With Microsoft", "sign-in", Value::Null), view.action("Open Settings", "settings", Value::Null), view.action("Open App Registrations", "open", REGISTRATIONS)];
            let markdown = format!(
                "# Sign In\n\nThe browser opens the page of Microsoft. Allow access there, copy the address of the last page and paste it here.\n\n\
                 Your app registration needs the platform **Mobile and desktop applications** with this redirect address:\n\n`{REDIRECT}`"
            );
            return Page::new("Sign In", kit::detail(&markdown, &[], actions));
        }
        match self.command {
            "findChat" => self.draw_chats(screen, view),
            "findUser" => self.draw_people(screen, view),
            "setPresence" => draw_presence(screen, view),
            _ => draw_status(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "sign-in" => oauth::begin(ctx, &self.provider()?).await,
            "connect" => oauth::finish(ctx, &self.provider()?, payload, screen).await,
            "sign-out" => {
                secrets::remove(ctx, ACCOUNT.vault).await?;
                Ok(After::Reload)
            }
            "go" => {
                let target = text(&data, "target");
                if target.starts_with("msteams:") { kit::launch(ctx, target).await? } else { ui::open_url(ctx, target).await? };
                let person = data["person"].clone();
                if person.is_object() {
                    screen["recent"] = kit::change(ctx, STORE, move |store| {
                        let mut recent = kit::array(&store["recent"]).to_vec();
                        recent.retain(|one| one["id"] != person["id"]);
                        recent.insert(0, person);
                        recent.truncate(10);
                        store["recent"] = json!(recent);
                        Ok(store["recent"].clone())
                    })
                    .await?;
                    let known = screen["recent"].clone();
                    if let Some(found) = screen["found"].as_array_mut() {
                        found.retain(|one| !kit::array(&known).iter().any(|recent| recent["id"] == one["id"]));
                    }
                }
                Ok(After::Redraw)
            }
            "presence" => {
                let wanted = data.as_str().unwrap_or_default();
                let session = self.signed_in(ctx).await?;
                if wanted.is_empty() {
                    write(&session, "/me/presence/clearUserPreferredPresence", json!({})).await?;
                    return Ok(After::Changed("Presence Cleared".into(), "Teams decides again".into()));
                }
                write(&session, "/me/presence/setUserPreferredPresence", presence_body(wanted)).await?;
                let title = PRESENCES.iter().find(|(id, ..)| *id == wanted).map_or(wanted, |(_, title, ..)| title);
                let days = if matches!(wanted, "Busy" | "DoNotDisturb") { "for 1 day" } else { "for 7 days" };
                Ok(After::Changed("Presence Set".into(), format!("{title}, {days}")))
            }
            "status" => self.update_status(ctx, payload, screen).await,
            "clear-status" => {
                kit::typed(screen, payload);
                let session = self.signed_in(ctx).await?;
                write(&session, "/me/presence/setStatusMessage", status_body(None, false, None)).await?;
                Ok(After::Said("Status Cleared".into(), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Teams { command, preferences: &payload["preferences"] }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_cannot_be_broken_out_of() {
        assert_eq!(chat_filter(" "), "");
        let filter = chat_filter("O'Neil мост");
        assert_eq!((filter.matches("O''Neil").count(), filter.matches("мост").count(), filter.matches(" and ").count()), (3, 3, 1));
        assert!(!chats_address("").contains("$filter") && chats_address("a b").contains("$filter=(contains"));
        let filter = |names_only| url::Url::parse(&people_address("a'b", names_only)).unwrap().query_pairs().find(|(name, _)| name == "$filter").unwrap().1.into_owned();
        assert_eq!(filter(true), "startswith(displayName,'a''b')");
        assert_eq!(filter(false).matches("'a''b'").count(), 3);
    }

    #[test]
    fn links_go_to_teams_only() {
        let to = ["a@x.example".to_owned(), "b+c@x.example".to_owned()];
        assert_eq!(call_link(&to, true), "https://teams.microsoft.com/l/call/0/0?users=a%40x.example,b%2Bc%40x.example&withVideo=true");
        assert_eq!(desktop(&chat_link(&to[..1])).as_deref(), Some("msteams://teams.microsoft.com/l/chat/0/0?users=a%40x.example"));
        for other in ["https://evil.example/l/chat", "http://teams.microsoft.com/x", "nope", ""] {
            assert_eq!(desktop(other), None, "{other}");
        }
    }

    #[test]
    fn chats_are_named_after_the_others() {
        let raw = json!({"id": "1", "chatType": "oneOnOne", "webUrl": "https://teams.microsoft.com/l/chat/1", "createdDateTime": "2026-01-01T00:00:00Z",
            "members": [{"userId": "me", "displayName": "Me", "email": "me@x"}, {"userId": "u1", "displayName": "Анна 👍", "email": "a@x"}], "lastMessagePreview": null});
        let shown = chat(&raw, "me").unwrap();
        assert_eq!((&shown["title"], &shown["partner"], &shown["addresses"], &shown["time"]), (&json!("Анна 👍"), &json!("u1"), &json!(["a@x"]), &json!("2026-01-01T00:00:00Z")));
        let bot = json!({"webUrl": "https://teams.microsoft.com/x", "chatType": "meeting", "members": null, "lastMessagePreview": {"from": {"application": {"displayName": "Bot"}, "user": null}}});
        assert_eq!(chat(&bot, "me").unwrap()["title"], "Bot");
        assert_eq!(chat(&json!({"webUrl": "https://x.example"}), "me").unwrap()["title"], "Chat Without a Name");
        assert!(chat(&json!({}), "me").is_none());
    }

    #[test]
    fn people_are_ranked() {
        let mut people = vec![json!({"displayName": "Joanna", "mail": "j@x"}), json!({"displayName": "Zed", "mail": "anna@x"}), json!({"displayName": "Anna B"}), json!({"displayName": "anna"})];
        rank(&mut people, " Anna ");
        assert_eq!(people.iter().map(|one| text(one, "displayName")).collect::<Vec<_>>(), ["anna", "Anna B", "Zed", "Joanna"]);
        assert_eq!(person_address(&json!({"mail": null, "userPrincipalName": "p@x"})).as_deref(), Some("p@x"));
        assert_eq!((spaced("InAConferenceCall"), spaced("DoNotDisturb"), spaced("")), ("In A Conference Call".into(), "Do Not Disturb".into(), String::new()));
    }

    #[test]
    fn the_end_of_a_status() {
        assert_eq!(expiry(" ", true), Ok(None));
        for bad in ["soon", "2020-01-01 10:00", "2090-13-01", "👍"] {
            assert!(expiry(bad, false).is_err(), "{bad}");
        }
        let local = |raw, day| expiry(raw, day).unwrap().unwrap().with_timezone(&Local).format("%d %H:%M").to_string();
        assert_eq!((local("2090-01-05 10:30", false), local("2090-01-05T10:30", true), local("2090-01-05", false)), ("05 10:30".into(), "05 23:59".into(), "05 23:59".into()));
        let end = DateTime::from_timestamp(4_000_000_000, 0);
        assert_eq!(status_body(Some("Привет"), true, end)["statusMessage"]["expiryDateTime"], json!({"dateTime": "2096-10-02T07:06:40", "timeZone": "UTC"}));
        assert_eq!(status_body(Some("a"), true, None)["statusMessage"]["message"]["content"], "a<pinnednote></pinnednote>");
        assert!(status_body(None, true, end)["statusMessage"]["message"]["content"].is_null());
        assert_eq!(presence_body("Offline"), json!({"availability": "Offline", "activity": "OffWork"}));
    }

    #[test]
    fn pictures_and_errors_are_checked() {
        let answer = json!({"responses": [
            {"id": "u1", "status": 200, "headers": {"Content-Type": "image/png"}, "body": "AAAA"}, {"id": "u2", "status": 404, "body": {}},
            {"id": "u3", "status": 200, "headers": {"content-type": "text/html"}, "body": "<b>"}, {"id": "u4", "status": 200},
        ]});
        assert_eq!(Value::from(photos(&answer)), json!({"u1": "data:image/png;base64,AAAA"}));
        assert!(explain("AADSTS7000218: secret").contains("public client") && explain("AADSTS50011: The <b>reply").ends_with("AADSTS50011.") && !explain("<b>x").contains("<b>"));
        assert!(graph(Fault::titled("No Access", "x")).message.contains("Chat.Read"));
    }
}
