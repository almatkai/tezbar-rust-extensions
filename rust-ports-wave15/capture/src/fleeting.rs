//! Opens the made-up meetings of iminafleeting.com and puts them into a calendar.
use crate::clock::{self, Now};
use crate::shared::{self, ACTION, REFRESH, RUN};
use chrono::{DateTime, Duration, NaiveDateTime, Timelike, Utc};
use chrono_tz::Tz;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use url::Url;

const STORE: &str = "favorites";

struct Meeting {
    id: &'static str,
    title: &'static str,
    about: &'static str,
    icon: &'static str,
    words: &'static str,
}

const fn meeting(id: &'static str, title: &'static str, about: &'static str, icon: &'static str, words: &'static str) -> Meeting {
    Meeting { id, title, about, icon, words }
}

const MEETINGS: [Meeting; 14] = [
    meeting("standup", "Engineering Standup", "Everyone says what they did yesterday", "code", "daily scrum sprint developers"),
    meeting("sales", "Client Sales Call", "A demo and a talk about the price", "bar-chart", "customer deal pitch business"),
    meeting("api", "API Design Review", "Arguing about names of endpoints", "code", "rest schema architecture engineering"),
    meeting("appsec", "AppSec Review", "Going through security findings", "lock", "vulnerability pentest threat"),
    meeting("scoping", "Scoping Call", "What is in the project and what is not", "bar-chart", "requirements estimate planning"),
    meeting("pm", "Project Status Meeting", "Where every project stands", "bar-chart", "roadmap timeline manager update"),
    meeting("vendor", "Vendor Security Review", "A supplier answers a questionnaire", "lock", "compliance soc2 procurement"),
    meeting("allhands", "Quarterly All-Hands", "The whole company hears the numbers", "bar-chart", "town hall leadership company"),
    meeting("incident", "IT Incident War Room", "Something is down and people look for the cause", "exclamation-mark", "outage downtime oncall crisis"),
    meeting("gossip", "Before the Host Joins", "Chatting until the meeting begins", "speech-bubble", "small talk waiting social"),
    meeting("wellbeing", "Healthy Workplace Working Group", "Ideas for a healthier office", "speech-bubble", "hr wellness culture"),
    meeting("flirt", "Offsite Planning Sync", "Planning a trip, with some charm", "speech-bubble", "retreat event flirty social"),
    meeting("pilots", "Ops Weekly (Flight Deck Edition)", "An operations review in the tone of a cockpit", "bar-chart", "aviation captain operations"),
    meeting("ransomware", "Ransomware Crisis Bridge", "Files are locked and a decision is needed", "exclamation-mark", "attack breach cyber security"),
];

const DURATIONS: [&str; 6] = ["15", "30", "45", "60", "90", "120"];
const REPEATS: [(&str, &str, &str); 5] = [
    ("none", "Does Not Repeat", ""),
    ("daily", "Daily", "FREQ=DAILY"),
    ("weekdays", "Every Weekday", "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR"),
    ("weekly", "Weekly", "FREQ=WEEKLY"),
    ("monthly", "Monthly", "FREQ=MONTHLY"),
];
const CALENDARS: [(&str, &str); 3] = [
    ("google", "Open in Google Calendar"),
    ("outlook", "Open in Outlook"),
    ("ics", "Save Calendar File (.ics)"),
];

fn find(id: &str) -> &'static Meeting {
    MEETINGS.iter().find(|meeting| meeting.id == id).unwrap_or(&MEETINGS[0])
}

fn link(meeting: &Meeting) -> String {
    format!("https://iminafleeting.com/?m={}&v=en-US", meeting.id)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match (command, op) {
        ("quick-meeting", RUN) => {
            let chosen = if shared::pref(payload, "quickLaunchMode") == "random" {
                random()?
            } else {
                find(&shared::pref(payload, "preferredMeeting"))
            };
            ui::open_url(ctx, &link(chosen)).await?;
            Ok(sdk::no_view(&format!("Opening {}", chosen.title)))
        }
        ("block-calendar", RUN) => Ok(form(state, payload, &shared::pref(payload, "preferredMeeting"), false)),
        ("start-meeting", RUN) => meetings(ctx, state).await,
        ("start-meeting", REFRESH) if state["form"] != true => meetings(ctx, state).await,
        (_, ACTION) => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(sdk::unchanged());
    };
    if let Some(reply) = shared::common(ctx, &verb, &data).await {
        return reply;
    }
    match verb.as_str() {
        "block" => Ok(form(state, payload, data.as_str().unwrap_or_default(), true)),
        "link" => ui::copy_text(ctx, &link(find(&shared::typed(payload, "meeting"))), "Copied").await,
        "export" => export(ctx, payload, data.as_str().unwrap_or_default()).await,
        "favorite" => {
            let id = find(ui::text(&data, "id")).id;
            let add = data["add"] == true;
            sdk::update_store(ctx, STORE, move |saved| {
                let mut ids = favorites(saved);
                ids.retain(|known| *known != id);
                if add {
                    ids.push(id);
                }
                saved["ids"] = json!(ids);
                Ok(())
            })
            .await
            .map_err(|_| "Could not save your favorites")?;
            let reply = meetings(ctx, state).await?;
            Ok(shared::with_toast(reply, true, if add { "Added to favorites" } else { "Removed from favorites" }))
        }
        _ => meetings(ctx, state).await,
    }
}

fn random() -> Result<&'static Meeting, String> {
    let mut byte = [0u8; 4];
    getrandom::fill(&mut byte).map_err(|_| "Could not pick a random meeting")?;
    Ok(&MEETINGS[u32::from_le_bytes(byte) as usize % MEETINGS.len()])
}

// ---------------------------------------------------------------- the list

fn favorites(saved: &Value) -> Vec<&'static str> {
    let ids = shared::list(&saved["ids"]).iter().filter_map(Value::as_str);
    let mut known: Vec<&'static str> = vec![];
    for meeting in ids.filter_map(|id| MEETINGS.iter().find(|meeting| meeting.id == id)) {
        if !known.contains(&meeting.id) {
            known.push(meeting.id);
        }
    }
    known
}

async fn meetings(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let liked = favorites(&sdk::read_store(ctx, STORE).await.unwrap_or_default());
    *state = json!({});
    let mut view = View::default();
    let top: Vec<Value> = liked.iter().map(|id| row(&mut view, find(id), true)).collect();
    let rest: Vec<Value> =
        MEETINGS.iter().filter(|m| !liked.contains(&m.id)).map(|m| row(&mut view, m, false)).collect();
    let mut groups = vec![];
    if !top.is_empty() {
        groups.push(ui::section("Favorites", top));
    }
    if !rest.is_empty() {
        groups.push(ui::section(if groups.is_empty() { "Meetings" } else { "All Meetings" }, rest));
    }
    let root = node("List", json!({"searchBarPlaceholder": "Search meetings"}), groups);
    Ok(view.finish(state, "Start Meeting", root))
}

fn row(view: &mut View, meeting: &Meeting, liked: bool) -> Value {
    let page = link(meeting);
    let block = view.action("Block Calendar", "block", meeting.id);
    shared::shortcut(view, &block, "b", &["cmd"]);
    let name = if liked { "Remove from Favorites" } else { "Add to Favorites" };
    let like = view.action(name, "favorite", json!({"id": meeting.id, "add": !liked}));
    shared::shortcut(view, &like, "f", &["cmd"]);
    let ids = vec![
        view.action("Open Meeting", "open", page.as_str()),
        view.action("Copy Meeting Link", "copy", page.as_str()),
        block,
        like,
    ];
    let mut row = ui::list_item(meeting.id, meeting.title, meeting.about, None, ids);
    row["props"]["icon"] = json!(meeting.icon);
    let words: Vec<&str> = std::iter::once(meeting.id).chain(meeting.words.split(' ')).collect();
    row["props"]["keywords"] = json!(words);
    if liked {
        row["props"]["accessories"] = json!([{"tag": "Favorite"}]);
    }
    row
}

// ---------------------------------------------------------------- the calendar form

fn next_half_hour(now: NaiveDateTime) -> NaiveDateTime {
    let whole = now - Duration::seconds(i64::from(now.minute() % 30) * 60 + i64::from(now.second()));
    whole.with_nanosecond(0).unwrap_or(whole) + Duration::minutes(30)
}

fn form(state: &mut Value, payload: &Value, meeting: &str, back: bool) -> Value {
    *state = json!({"form": true});
    let mut view = View::default();
    let preferred = shared::pref(payload, "preferredCalendar");
    let (mut first, mut rest): (Vec<_>, Vec<_>) = CALENDARS.iter().partition(|(id, _)| *id == preferred);
    first.append(&mut rest);
    for (id, title) in first {
        view.submit(title, "export", id);
    }
    view.submit("Copy Meeting Link", "link", Value::Null);
    let mut props = json!({});
    if back {
        props["backActionId"] = json!(view.action("Back to Meetings", "back", Value::Null));
    }
    let start = clock::field(next_half_hour(Now::read().local().naive_local()));
    let length = shared::pref(payload, "defaultDuration");
    let length = if DURATIONS.contains(&length.as_str()) { length } else { "30".into() };
    let lengths: Vec<(String, String)> = DURATIONS.iter().map(|m| ((*m).into(), format!("{m} minutes"))).collect();
    let fields = vec![
        shared::choice("meeting", "Meeting", find(meeting).id, None, &shared::options(MEETINGS.iter().map(|m| (m.id, m.title)))),
        shared::input("Form.TextField", "title", "Event Title", "", "Leave empty to use the name of the meeting"),
        shared::required(shared::input("Form.DatePicker", "start", "Start", &start, "2026-03-05 14:30")),
        shared::choice("duration", "Duration", &length, None, &lengths),
        shared::choice("repeat", "Repeat", "none", None, &shared::options(REPEATS.iter().map(|(id, name, _)| (*id, *name)))),
        shared::checkbox("includeJoinLink", "Include Join Link", shared::flag(payload, "includeJoinLink", true)),
        shared::checkbox("isPrivate", "Private Event", shared::flag(payload, "defaultPrivate", true)),
        shared::note("The meetings are made up. Nothing is in your calendar until you save the event there. Outlook links cannot repeat, so a repeating event for Outlook is saved as a file."),
    ];
    view.finish(state, "Block Calendar", node("Form", props, fields))
}

struct Event {
    meeting: &'static Meeting,
    title: String,
    start: DateTime<Tz>,
    minutes: i64,
    rule: &'static str,
    join: bool,
    private: bool,
}

impl Event {
    fn read(payload: &Value, now: &Now) -> Result<Self, String> {
        let form = &payload["formValues"];
        let meeting = find(&shared::typed(payload, "meeting"));
        let title = ui::clean_line(ui::text(form, "title"), 500);
        let (wall, timed) = clock::typed(ui::text(form, "start"), now.zone)
            .ok_or("Enter the start as a date and time, for example 2026-03-05 14:30")?;
        if !timed {
            return Err("Add the time to the start, for example 2026-03-05 14:30".into());
        }
        let length = shared::typed(payload, "duration");
        let repeat = shared::typed(payload, "repeat");
        Ok(Self {
            meeting,
            title: if title.is_empty() { meeting.title.to_owned() } else { title },
            start: clock::at(now.zone, wall),
            minutes: DURATIONS.iter().find(|known| **known == length).and_then(|m| m.parse().ok()).unwrap_or(30),
            rule: REPEATS.iter().find(|(id, _, _)| *id == repeat).map_or("", |(_, _, rule)| rule),
            join: form["includeJoinLink"].as_bool().unwrap_or(false),
            private: form["isPrivate"].as_bool().unwrap_or(false),
        })
    }

    fn end(&self) -> DateTime<Tz> {
        self.start + Duration::minutes(self.minutes)
    }

    fn text(&self) -> String {
        let mut text = format!("{}: a made-up meeting from Fleeting.", self.meeting.title);
        if self.join {
            text.push_str(&format!("\n\nJoin: {}", link(self.meeting)));
        }
        text
    }

    fn google(&self) -> Result<String, String> {
        let mut url = Url::parse("https://calendar.google.com/calendar/render").map_err(|_| "Invalid address")?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("action", "TEMPLATE").append_pair("text", &self.title);
            query.append_pair("dates", &format!("{}/{}", utc(self.start), utc(self.end())));
            query.append_pair("ctz", self.start.timezone().name()).append_pair("details", &self.text());
            if self.join {
                query.append_pair("location", &link(self.meeting));
            }
            if !self.rule.is_empty() {
                query.append_pair("recur", &format!("RRULE:{}", self.rule));
            }
            query.append_pair("trp", "true");
        }
        Ok(url.into())
    }

    fn outlook(&self) -> Result<String, String> {
        let mut url = Url::parse("https://outlook.office.com/calendar/0/deeplink/compose").map_err(|_| "Invalid address")?;
        let instant = |at: DateTime<Tz>| at.with_timezone(&Utc).format("%Y-%m-%dT%H:%M:%SZ").to_string();
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("path", "/calendar/action/compose").append_pair("rru", "addevent");
            query.append_pair("subject", &self.title).append_pair("body", &self.text());
            query.append_pair("startdt", &instant(self.start)).append_pair("enddt", &instant(self.end()));
            if self.join {
                query.append_pair("location", &link(self.meeting));
            }
        }
        Ok(url.into())
    }

    fn file(&self, now: DateTime<Utc>, uid: &str) -> String {
        let mut lines: Vec<String> = ["BEGIN:VCALENDAR", "VERSION:2.0", "PRODID:-//Tezbar//Fleeting//EN", "CALSCALE:GREGORIAN", "METHOD:PUBLISH", "BEGIN:VEVENT"]
            .map(str::to_owned)
            .into();
        lines.push(format!("UID:{uid}@tezbar-fleeting"));
        lines.push(format!("DTSTAMP:{}", utc(now)));
        if self.rule.is_empty() {
            lines.push(format!("DTSTART:{}", utc(self.start)));
            lines.push(format!("DTEND:{}", utc(self.end())));
        } else {
            // Without a zone the event keeps its time of day when clocks change.
            lines.push(format!("DTSTART:{}", self.start.format("%Y%m%dT%H%M%S")));
            lines.push(format!("DURATION:PT{}M", self.minutes));
            lines.push(format!("RRULE:{}", self.rule));
        }
        lines.push(format!("SUMMARY:{}", escape(&self.title)));
        lines.push(format!("DESCRIPTION:{}", escape(&self.text())));
        if self.join {
            lines.push(format!("LOCATION:{}", escape(&link(self.meeting))));
            lines.push(format!("URL:{}", link(self.meeting)));
        }
        lines.push(format!("CLASS:{}", if self.private { "PRIVATE" } else { "PUBLIC" }));
        lines.extend(["TRANSP:OPAQUE", "STATUS:CONFIRMED", "END:VEVENT", "END:VCALENDAR"].map(str::to_owned));
        lines.iter().map(|line| fold(line) + "\r\n").collect()
    }
}

fn utc<Z: chrono::TimeZone>(at: DateTime<Z>) -> String {
    at.with_timezone(&Utc).format("%Y%m%dT%H%M%SZ").to_string()
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,").replace("\r\n", "\\n").replace('\n', "\\n")
}

/// Calendar files allow 75 bytes per line; longer ones go on after a line break and a space.
fn fold(line: &str) -> String {
    let (mut out, mut used) = (String::with_capacity(line.len() + 8), 0);
    for character in line.chars() {
        if used + character.len_utf8() > 75 {
            out.push_str("\r\n ");
            used = 1;
        }
        out.push(character);
        used += character.len_utf8();
    }
    out
}

async fn export(ctx: &ExtensionContext, payload: &Value, calendar: &str) -> CoreResult {
    let now = Now::read();
    let event = Event::read(payload, &now)?;
    let hint = if event.private { "Set it to private there; a link cannot do that." } else { "Save the event there." };
    if calendar == "google" {
        ui::open_url(ctx, &event.google()?).await?;
        return Ok(ui::toast("Opened Google Calendar", hint, true));
    }
    if calendar == "outlook" && event.rule.is_empty() {
        ui::open_url(ctx, &event.outlook()?).await?;
        return Ok(ui::toast("Opened Outlook", hint, true));
    }
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| "Could not create the calendar file")?;
    let uid: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let name = format!("fleeting-{}-{}", shared::slug(&event.title, "meeting"), event.start.format("%Y%m%d-%H%M"));
    let path = shared::save_new(shared::downloads()?, name, "ics", event.file(now.utc, &uid).into_bytes()).await?;
    let opened = sdk::open(ctx, &path).await.and_then(|reply| ui::checked(reply, "Not opened"));
    Ok(match opened {
        Ok(_) => ui::toast("Calendar file saved in Downloads", "Import it in the calendar that opens.", true),
        Err(_) => ui::toast("Calendar file saved in Downloads", "It could not be opened. Open it to import the event.", true),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(values: Value) -> Result<Event, String> {
        let utc = DateTime::parse_from_rfc3339("2026-03-05T10:00:00Z").unwrap().with_timezone(&Utc);
        Event::read(&json!({"formValues": values}), &Now { utc, zone: Tz::Europe__Berlin })
    }

    fn query(address: &str, name: &str) -> String {
        let url = Url::parse(address).unwrap();
        let value = url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
        value.unwrap_or_default()
    }

    #[test]
    fn links_carry_the_whole_event() {
        let given = json!({"meeting": "pm", "title": "Фокус & покой", "start": "2026-03-05 14:30", "duration": "45", "repeat": "weekdays", "includeJoinLink": true});
        let event = event(given).unwrap();
        let google = event.google().unwrap();
        assert_eq!(query(&google, "text"), "Фокус & покой");
        assert_eq!(query(&google, "dates"), "20260305T133000Z/20260305T141500Z");
        assert_eq!(query(&google, "ctz"), "Europe/Berlin");
        assert_eq!(query(&google, "recur"), "RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR");
        assert_eq!(query(&google, "location"), "https://iminafleeting.com/?m=pm&v=en-US");
        let outlook = event.outlook().unwrap();
        assert_eq!(query(&outlook, "enddt"), "2026-03-05T14:15:00Z");
        assert!(query(&outlook, "body").ends_with("Join: https://iminafleeting.com/?m=pm&v=en-US"));
    }

    #[test]
    fn calendar_files_follow_the_format() {
        let once = event(json!({"title": "a, b; c", "start": "2026-03-05 14:30", "isPrivate": true})).unwrap();
        let file = once.file(once.start.with_timezone(&Utc), "1");
        assert!(file.contains("\r\nDTSTART:20260305T133000Z\r\nDTEND:20260305T140000Z\r\nSUMMARY:a\\, b\\; c\r\n"));
        assert!(file.contains("CLASS:PRIVATE") && !file.contains("LOCATION") && !file.contains("RRULE"));
        let often = event(json!({"title": "я".repeat(200), "start": "2026-03-05 14:30", "repeat": "daily", "duration": "90"})).unwrap();
        let file = often.file(often.start.with_timezone(&Utc), "1");
        assert!(file.contains("DTSTART:20260305T143000\r\nDURATION:PT90M\r\nRRULE:FREQ=DAILY\r\n"));
        assert!(file.split("\r\n").all(|line| line.len() <= 75));
        assert!(file.replace("\r\n ", "").contains(&"я".repeat(200)));
    }

    #[test]
    fn a_start_without_a_time_is_explained() {
        assert!(event(json!({"start": "2026-03-05"})).err().unwrap().contains("Add the time"));
        assert!(event(json!({"start": "завтра"})).err().unwrap().contains("date and time"));
        assert_eq!(event(json!({"start": "2026-03-05 10:00"})).unwrap().title, "Engineering Standup");
    }

    #[test]
    fn the_start_is_the_next_half_hour() {
        let next = |raw: &str| clock::field(next_half_hour(NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S").unwrap()));
        assert_eq!(next("2026-12-31 23:45:10"), "2027-01-01 00:00");
        assert_eq!(next("2026-12-31 10:00:00"), "2026-12-31 10:30");
        assert_eq!(next("2026-12-31 10:29:59"), "2026-12-31 10:30");
    }

    #[test]
    fn stored_favorites_are_checked() {
        assert_eq!(favorites(&json!({"ids": ["pm", "gone", 3, "pm", "api"]})), ["pm", "api"]);
        assert!(favorites(&json!({"ids": "x"})).is_empty());
    }
}
