//! The agenda, free time, new events and meeting notes.
use super::{cli, compose, day, expect, full_time, keep, name, names, or, safe, saved, typed_time, when, words, written, Spark};
use crate::kit::{self, addresses, text, valid_address,After, Fault, Page, Row, View};
use chrono::{DateTime, Local, TimeDelta};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

/// Id, title and option of the time ranges `spark` knows.
pub const RANGES: [(&str, &str, &str); 3] = [("today", "Today", ""), ("tomorrow", "Tomorrow", "--tomorrow"), ("week", "This Week", "--week")];
const CALLS: [(&str, &str); 5] = [("", "None"), ("auto", "Default of the Account"), ("meet", "Google Meet"), ("zoom", "Zoom"), ("teams", "Microsoft Teams")];

fn range_option(id: &str) -> Option<String> {
    RANGES.iter().find(|range| range.0 == id).map(|range| range.2.to_owned()).filter(|option| !option.is_empty())
}

/// Finished addresses in the search field, and the word still being typed.
fn attendees(raw: &str) -> (Vec<String>, String) {
    let gap = |c: char| c.is_whitespace() || c == ',' || c == ';';
    let mut words: Vec<&str> = raw.split(gap).filter(|word| !word.is_empty()).collect();
    let typing = !raw.ends_with(gap) && words.last().is_some_and(|word| !valid_address(word));
    let partial = if typing { words.pop().unwrap_or_default().to_owned() } else { String::new() };
    let mut found: Vec<String> = vec![];
    for word in words.into_iter().filter(|word| valid_address(word)).map(str::to_lowercase) {
        if !found.contains(&word) {
            found.push(word);
        }
    }
    (found, partial)
}

/// The search field after a suggestion was taken: ready for the next name.
pub fn with_attendee(raw: &str, email: &str) -> String {
    let mut all = attendees(raw).0;
    all.retain(|known| !known.eq_ignore_ascii_case(email));
    all.push(email.to_owned());
    format!("{}, ", all.join(", "))
}

fn span(from: DateTime<Local>, to: DateTime<Local>) -> String {
    format!("{} – {}", from.format("%H:%M"), to.format("%H:%M"))
}

fn length(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, 0) => String::new(),
        (0, rest) => format!("{rest} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, rest) => format!("{hours} h {rest} min"),
    }
}

fn hours(event: &Value) -> String {
    if event["all_day"] == true {
        return "All day".into();
    }
    when(text(event, "start")).zip(when(text(event, "end"))).map(|(from, to)| span(from, to)).unwrap_or_default()
}

fn heading(raw: &str) -> String {
    when(raw).map_or_else(|| "Without a Date".into(), day)
}

/// Rows with the same heading in a row become one section.
fn grouped(rows: Vec<(String, Value)>) -> Vec<Value> {
    let mut groups: Vec<(String, Vec<Value>)> = vec![];
    for (title, row) in rows {
        match groups.iter_mut().find(|group| group.0 == title) {
            Some(group) => group.1.push(row),
            None => groups.push((title, vec![row])),
        }
    }
    groups.into_iter().map(|(title, rows)| ui::section(&title, rows)).collect()
}

/// An empty form, or one filled from a free slot.
fn event_form(start: &str, end: &str, people: &[String]) -> Value {
    json!({"page": "event", "start": start.replace('T', " "), "end": end.replace('T', " "), "people": people.join(", ")})
}

impl Spark<'_> {
    pub async fn load_agenda(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["range"].is_null() {
            screen["range"] = saved(ctx, "agenda").await;
            screen["details"] = json!(saved(ctx, "details").await == true);
        }
        let mut args = words(&["events"]);
        args.extend(range_option(text(screen, "range")));
        screen["events"] = json!(expect(&self.ask(&args).await?, "events")?);
        Ok(())
    }

    pub async fn load_free(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["range"].is_null() {
            let known = saved(ctx, "free").await;
            screen["range"] = if known.is_string() { known } else { json!("week") };
        }
        let (people, partial) = attendees(text(screen, "query"));
        if screen["searching"] == true {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        let mut args = words(&["availability"]);
        args.extend(range_option(text(screen, "range")));
        if !people.is_empty() {
            args.push(cli::option("attendees", &people.join(",")));
        }
        // While a name is typed the question stays the same, and so does the answer.
        let known = screen["asked"] == json!(args) && screen["searching"] == true && screen["answer"].is_object();
        let availability = async {
            if known { Ok(None) } else { cli::run(self.preferences, &args, 90).await.map(Some) }
        };
        let name = cli::plain(&partial);
        let suggestions = async {
            if name.chars().count() < 2 { None } else { self.ask(&words(&["contacts", &name])).await.ok() }
        };
        let (availability, suggestions) = tokio::join!(availability, suggestions);
        if let Some(answer) = availability? {
            expect(&answer, "free_slots")?;
            screen["answer"] = answer;
            screen["asked"] = json!(args);
        }
        let suggestions = suggestions.unwrap_or_default();
        let new = kit::array(&suggestions["contacts"]).iter().filter(|contact| valid_address(text(contact, "email")) && !people.contains(&text(contact, "email").to_lowercase()));
        screen["suggestions"] = json!(new.take(8).collect::<Vec<_>>());
        screen["people"] = json!(people);
        Ok(())
    }

    pub async fn load_event_form(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let answer = self.ask(&words(&["accounts"])).await?;
        let mut calendars = vec![json!(["", "Default Calendar"])];
        for account in expect(&answer, "accounts")?.iter().filter(|account| text(account, "access") == "send") {
            for calendar in kit::array(&account["calendars"]).iter().filter(|calendar| text(calendar, "access") == "read-write") {
                calendars.push(json!([kit::id(&calendar["identifier"]), format!("{} — {}", ui::clean_line(text(calendar, "title"), 200), text(account, "email"))]));
            }
        }
        let known = saved(ctx, "event").await;
        screen["calendar"] = calendars.iter().find(|calendar| calendar[0] == known["calendar"]).map_or(json!(""), |calendar| calendar[0].clone());
        screen["call"] = json!(CALLS.iter().find(|call| known["call"] == call.0).map_or("", |call| call.0));
        screen["calendars"] = json!(calendars);
        Ok(())
    }

    pub async fn load_meetings(&self, screen: &mut Value) -> Result<(), Fault> {
        let appending = screen["appending"] == true;
        let page = if appending { screen["at"].as_u64().unwrap_or(1).saturating_add(1) } else { 1 };
        let answer = self.ask(&words(&["meetings", "--page", &page.to_string(), "--page-size", "50"])).await?;
        let mut meetings: Vec<Value> = if appending { kit::array(&screen["meetings"]).to_vec() } else { vec![] };
        for meeting in expect(&answer, "meetings")? {
            if !meetings.iter().any(|known| known["id"] == meeting["id"]) {
                meetings.push(meeting.clone());
            }
        }
        screen["more"] = json!(meetings.len() < 1000 && page < answer["page"]["total_pages"].as_u64().unwrap_or(1));
        screen["meetings"] = json!(meetings);
        screen["at"] = json!(page);
        Ok(())
    }

    pub async fn rsvp(&self, ctx: &ExtensionContext, data: &Value, screen: &Value) -> Result<After, Fault> {
        let answer = text(data, "answer");
        let (button, said) = match answer {
            "accept" => ("Accept", "Invitation Accepted"),
            "maybe" => ("Answer Maybe", "Answered Maybe"),
            "decline" => ("Decline", "Invitation Declined"),
            _ => return Ok(After::Redraw),
        };
        let title = or(text(data, "title").to_owned(), "This event has no title.");
        if !kit::confirm(ctx, &format!("{button}?"), &format!("{title}\n\nThe organizer gets your answer."), button).await? {
            return Ok(After::Stay);
        }
        let reply = self.ask(&words(&["event", "rsvp", text(data, "id"), answer])).await?;
        let (said, about) = match cli::held(&reply) {
            Some(message) => ("Handed to Spark".to_owned(), message),
            None if reply["already_set"] == true => ("Already Answered".to_owned(), title),
            None => (said.to_owned(), title),
        };
        Ok(if text(screen, "page") == "agenda" { After::Changed(said, about) } else { After::Said(said, about) })
    }

    pub async fn create_event(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let event = event_args(form).map_err(|errors| kit::invalid(screen, payload, &errors))?;
        kit::typed(screen, payload);
        keep(ctx, "event", json!({"calendar": text(form, "calendar"), "call": text(form, "call")})).await;
        if !event.1.is_empty() {
            let question = format!("Spark sends an invitation to {}.", event.1.join(", "));
            if !kit::confirm(ctx, "Create the Event and Invite?", &question, "Create Event").await? {
                return Ok(After::Redraw);
            }
        }
        let reply = self.ask(&event.0).await?;
        if let Some(message) = cli::held(&reply) {
            return Ok(After::Done("Handed to Spark".into(), message));
        }
        let invited = kit::array(&reply["attendee_changes"]["added"]).len();
        Ok(After::Done("Event Created".into(), if invited > 0 { format!("{invited} invited") } else { String::new() }))
    }
}

/// Fields of a form and what is wrong with them.
type Wrong = Vec<(&'static str, String)>;

/// The arguments of `spark event create` and who is invited.
fn event_args(form: &Value) -> Result<(Vec<String>, Vec<String>), Wrong> {
    const FORMAT: &str = "Write the time as 2026-01-31 14:30";
    let mut errors = vec![];
    let mut args = words(&["event", "create"]);
    let title = ui::clean_line(text(form, "title"), 500);
    if title.is_empty() {
        errors.push(("title", "Enter a title".to_owned()));
    }
    args.push(cli::option("title", &title));
    let start = typed_time(text(form, "start"));
    match start {
        Some(at) => args.push(cli::option("start", &written(at))),
        None => errors.push(("start", FORMAT.to_owned())),
    }
    if !text(form, "end").trim().is_empty() {
        match typed_time(text(form, "end")) {
            Some(at) if start.is_some_and(|start| at <= start) => errors.push(("end", "The end must be after the start".to_owned())),
            Some(at) => args.push(cli::option("end", &written(at))),
            None => errors.push(("end", FORMAT.to_owned())),
        }
    }
    for (field, option) in [("calendar", "calendar"), ("location", "location"), ("notes", "description"), ("call", "video-conference")] {
        let value = text(form, field).trim();
        if !value.is_empty() {
            args.push(cli::option(option, value));
        }
    }
    let people = addresses(text(form, "people")).unwrap_or_else(|error| {
        errors.push(("people", error));
        vec![]
    });
    args.extend(people.iter().map(|address| cli::option("add", address)));
    if errors.is_empty() { Ok((args, people)) } else { Err(errors) }
}

fn agenda_actions(event: &Value, details: bool, view: &mut View) -> Vec<String> {
    let (id, title) = (kit::id(&event["id"]), text(event, "title"));
    let call = text(event, "conference_url");
    let call = if call.starts_with("http") { call } else { "" };
    let mut ids = vec![];
    if !call.is_empty() {
        ids.push(view.action("Join Meeting", "open", call));
    }
    let meeting = kit::id(&event["meeting_transcript_id"]);
    if !meeting.is_empty() {
        ids.push(view.action("Show Meeting Notes", "push", json!({"page": "meeting", "id": meeting})));
    }
    ids.push(view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null));
    kit::key(view, "d");
    if !text(event, "attending_status").is_empty() {
        for (label, answer) in [("Accept", "accept"), ("Maybe", "maybe"), ("Decline", "decline")] {
            ids.push(view.action(label, "rsvp", json!({"id": id, "answer": answer, "title": title})));
        }
    }
    let people: Vec<&str> = kit::array(&event["attendees"]).iter().map(|person| text(person, "email")).filter(|email| !email.is_empty()).collect();
    if !people.is_empty() {
        ids.push(view.action("E-mail Attendees", "push", compose::new(&people.join(", "), title)));
    }
    ids.push(view.action("New Event", "push", event_form("", "", &[])));
    kit::key(view, "n");
    if !call.is_empty() {
        ids.push(kit::copy(view, "Copy Meeting Link", call, "Copied the link"));
    }
    let about = [title.to_owned(), format!("{}, {}", heading(text(event, "start")), hours(event)), text(event, "location").to_owned(), call.to_owned()];
    let about: Vec<String> = about.into_iter().filter(|line| !line.is_empty()).collect();
    ids.push(kit::copy(view, "Copy Event Details", &about.join("\n"), "Copied the event"));
    ids.push(kit::copy(view, "Copy Event ID", &id, "Copied the ID"));
    ids.push(kit::refresh(view));
    ids
}

pub fn draw_agenda(screen: &Value, view: &mut View) -> Page {
    let events = kit::array(&screen["events"]);
    let details = screen["details"] == true && !events.is_empty();
    let now = Local::now();
    let mut rows = vec![];
    for (index, event) in events.iter().enumerate().take(500) {
        let (status, calendar) = (text(event, "attending_status"), ui::clean_line(text(&event["calendar"], "title"), 200));
        let running = event["all_day"] != true && when(text(event, "start")).zip(when(text(event, "end"))).is_some_and(|(from, to)| from <= now && now < to);
        let title = or(ui::clean_line(text(event, "title"), 300), "No title");
        let mut accessories = vec![];
        match status {
            "pending" => accessories.push(kit::tag("Not answered", "orange")),
            "maybe" => accessories.push(kit::tag("Maybe", "orange")),
            "declined" => accessories.push(kit::note("Declined")),
            _ => {}
        }
        if text(event, "conference_url").starts_with("http") {
            accessories.push(kit::note("Video call"));
        }
        if !event["meeting_transcript_id"].is_null() {
            accessories.push(kit::note("Notes"));
        }
        accessories.extend([kit::note(calendar.clone()), kit::note(hours(event))]);
        let people = names(&event["attendees"]);
        let mut row = Row {
            id: &format!("{index}-{}", kit::id(&event["id"])),
            title: &title,
            subtitle: &if details { hours(event) } else { String::new() },
            icon: if running { kit::icon("circle-filled", "green") } else { kit::icon("calendar", "secondary") },
            accessories: if details { vec![] } else { accessories },
            keywords: vec![calendar.clone(), text(event, "location").to_owned(), people.clone()],
            actions: agenda_actions(event, details, view),
        }
        .build();
        if details {
            let mut markdown = format!("## {}\n\n{} · {}", ui::escape_markdown(&title), heading(text(event, "start")), hours(event));
            if !text(event, "notes").is_empty() {
                markdown += &format!("\n\n---\n\n{}", safe(&ui::bounded(text(event, "notes"), 8000)));
            }
            let answers = kit::array(&event["attendees"]).iter().take(50).map(|person| {
                let said = match text(person, "status") {
                    "accepted" => "✓ ",
                    "declined" => "✕ ",
                    "maybe" => "? ",
                    _ => "",
                };
                format!("{said}{}", name(person))
            });
            let facts = [
                ("Calendar", calendar),
                ("Location", text(event, "location").to_owned()),
                ("Video Call", text(event, "conference_url").to_owned()),
                ("Organizer", name(&event["organizer"])),
                ("Attendees", answers.collect::<Vec<_>>().join(", ")),
            ];
            kit::aside(&mut row, &markdown, &facts);
        }
        rows.push((heading(text(event, "start")), row));
    }
    let mut children = grouped(rows);
    let range = RANGES.iter().find(|range| screen["range"] == range.0).unwrap_or(&RANGES[0]);
    if children.is_empty() {
        let ids = [view.action("New Event", "push", event_form("", "", &[])), kit::refresh(view)];
        children.push(ui::empty("List.EmptyView", "No Events", &format!("Nothing is planned: {}.", range.1.to_lowercase()), &ids));
    }
    let choices = view.dropdown("Range", range.0, "range", RANGES.iter().map(|range| (range.0, range.1)));
    Page::new("Agenda", kit::list(children, json!({"searchBarPlaceholder": "Filter events", "searchBarAccessory": choices, "isShowingDetail": details})))
}

pub fn draw_free(screen: &Value, view: &mut View) -> Page {
    let answer = &screen["answer"];
    let people: Vec<String> = kit::array(&screen["people"]).iter().filter_map(|person| Some(person.as_str()?.to_owned())).collect();
    let mut children = vec![];
    let mut contacts = vec![];
    for contact in kit::array(&screen["suggestions"]) {
        let (email, shown) = (text(contact, "email"), name(contact));
        let actions = vec![view.action("Add Attendee", "invite", email)];
        contacts.push(Row { id: email, title: &shown, subtitle: if shown == email { "" } else { email }, icon: kit::icon("person", "blue"), actions, ..Row::default() }.build());
    }
    if !contacts.is_empty() {
        children.push(ui::section("Contacts", contacts));
    }
    let hidden = kit::array(&answer["unchecked_attendees"]).iter().filter_map(Value::as_str).map(|person| {
        Row { id: &format!("hidden-{person}"), title: person, subtitle: "Does not share free and busy times with you", icon: kit::icon("exclamationmark", "orange"), ..Row::default() }.build()
    });
    let hidden: Vec<Value> = hidden.collect();
    if !hidden.is_empty() {
        children.push(ui::section("Not Checked", hidden));
    }
    let slots: Vec<(DateTime<Local>, DateTime<Local>)> = kit::array(&answer["free_slots"]).iter().filter_map(|slot| when(text(slot, "start")).zip(when(text(slot, "end")))).take(300).collect();
    let mut days: Vec<(String, Vec<String>)> = vec![];
    for (from, to) in &slots {
        match days.last_mut().filter(|known| known.0 == day(*from)) {
            Some(known) => known.1.push(span(*from, *to)),
            None => days.push((day(*from), vec![span(*from, *to)])),
        }
    }
    let all = days.iter().map(|(day, spans)| format!("{day}: {}", spans.join(", "))).collect::<Vec<_>>().join("\n");
    let mut rows = vec![];
    for (from, to) in &slots {
        // Half an hour, unless the slot is shorter.
        let end = from.checked_add_signed(TimeDelta::minutes(30)).filter(|end| end < to).unwrap_or(*to);
        let actions = vec![
            view.action("Create Event…", "push", event_form(&written(*from), &written(end), &people)),
            kit::copy(view, "Copy Slot", &format!("{}, {}", day(*from), span(*from, *to)), "Copied the slot"),
            kit::copy(view, "Copy All Slots", &all, "Copied all slots"),
            view.action("Paste All Slots", "paste", all.as_str()),
            kit::refresh(view),
        ];
        let accessories = vec![kit::note(length((*to - *from).num_minutes()))];
        rows.push((day(*from), Row { id: &from.to_rfc3339(), title: &span(*from, *to), icon: kit::icon("circle", "green"), accessories, actions, ..Row::default() }.build()));
    }
    if rows.is_empty() && children.is_empty() {
        let ids = [kit::refresh(view)];
        children.push(ui::empty("List.EmptyView", "No Free Time", "There is no free slot in the working hours of this range.", &ids));
    }
    children.extend(grouped(rows));
    let range = RANGES.iter().find(|range| screen["range"] == range.0).unwrap_or(&RANGES[2]);
    let choices = view.dropdown("Range", range.0, "range", RANGES.iter().map(|range| (range.0, range.1)));
    Page::new("Free Time", kit::list(children, json!({"searchBarPlaceholder": "Add people by name or address; empty for just you", "searchBarAccessory": choices})))
}

pub fn draw_event_form(screen: &Value, view: &mut View) -> Page {
    let options = |list: Value| json!({"options": list});
    let when = json!({"placeholder": "2026-01-31 14:30"});
    let fields = vec![
        kit::field("TextField", "title", "Title", screen, json!(""), json!({})),
        kit::field("TextField", "start", "Start", screen, screen["start"].clone(), when.clone()),
        kit::field("TextField", "end", "End", screen, screen["end"].clone(), when),
        kit::field("Dropdown", "calendar", "Calendar", screen, screen["calendar"].clone(), options(screen["calendars"].clone())),
        kit::field("TextField", "people", "Attendees", screen, screen["people"].clone(), json!({"placeholder": "ann@example.com, bob@example.com"})),
        kit::field("Dropdown", "call", "Video Call", screen, screen["call"].clone(), options(json!(CALLS))),
        kit::field("TextField", "location", "Location", screen, json!(""), json!({"placeholder": "Room, address or link"})),
        kit::field("TextArea", "notes", "Notes", screen, json!(""), json!({})),
        kit::describe("", "Spark needs Send access to the account of the calendar. Attendees are invited at once."),
    ];
    let actions = vec![view.submit("Create Event", "create-event", Value::Null)];
    Page::new("New Event", kit::form(fields, actions))
}

pub fn draw_meetings(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for meeting in kit::array(&screen["meetings"]) {
        let id = kit::id(&meeting["id"]);
        let actions = vec![view.action("Show Notes", "push", json!({"page": "meeting", "id": id})), kit::copy(view, "Copy Meeting ID", &id, "Copied the ID"), kit::refresh(view)];
        let lasted = length((kit::number(&meeting["duration_seconds"]).unwrap_or(0.0) / 60.0).round() as i64);
        let accessories = vec![kit::note(lasted), kit::note(super::brief(text(meeting, "date")))];
        rows.push(Row { id: &id, title: &or(text(meeting, "title").to_owned(), "No title"), icon: kit::icon("message", "secondary"), accessories, actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        let ids = [kit::refresh(view)];
        rows.push(ui::empty("List.EmptyView", "No Meeting Notes", "Meetings that Spark recorded appear here.", &ids));
    }
    Page::new("Meeting Notes", kit::list(rows, json!({"searchBarPlaceholder": "Filter meetings"})))
}

pub fn draw_meeting(screen: &Value, view: &mut View) -> Page {
    let meeting = &screen["meeting"];
    let title = or(ui::clean_line(text(meeting, "title"), 300), "No title");
    let mut markdown = format!("# {}", ui::escape_markdown(&title));
    match meeting["summary"].as_str() {
        None => markdown += "\n\nSpark could not load the content of this meeting.",
        Some(summary) => markdown += &format!("\n\n## Summary\n\n{}", or(safe(summary), "*There is no summary.*")),
    }
    if !text(meeting, "notes").is_empty() {
        markdown += &format!("\n\n## Notes\n\n{}", safe(text(meeting, "notes")));
    }
    let mut ids = vec![];
    if !text(meeting, "link").is_empty() {
        ids.push(view.action("Open in Spark", "in-spark", json!({"link": meeting["link"]})));
    }
    if !text(meeting, "summary").is_empty() {
        ids.push(kit::copy(view, "Copy Summary", text(meeting, "summary"), "Copied the summary"));
    }
    ids.push(kit::refresh(view));
    let until = when(text(meeting, "end_date")).map(|at| at.format(" – %H:%M").to_string()).unwrap_or_default();
    let facts = [("When", format!("{}{until}", full_time(text(meeting, "date")))), ("Participants", names(&meeting["participants"]))];
    Page::new(title, kit::detail(&markdown, &facts, ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_are_read_from_the_search_field() {
        assert_eq!(attendees("Ann@a.example, bob@b.example ann@a.example, ca"), (vec!["ann@a.example".into(), "bob@b.example".into()], "ca".into()));
        assert_eq!(attendees("ca,"), (vec![], String::new()));
        assert_eq!(attendees("ann@a.example"), (vec!["ann@a.example".into()], String::new()));
        assert_eq!(attendees(""), (vec![], String::new()));
        assert_eq!(with_attendee("bob@b.example, an", "ann@a.example"), "bob@b.example, ann@a.example, ");
    }

    #[test]
    fn events_are_checked() {
        let form = json!({"title": " Sync ", "start": "2026-05-04 10:00", "end": "2026-05-04 10:30", "people": "ann@a.example", "call": "meet", "notes": "- one"});
        let (args, people) = event_args(&form).unwrap();
        assert_eq!(args, ["event", "create", "--title=Sync", "--start=2026-05-04T10:00", "--end=2026-05-04T10:30", "--description=- one", "--video-conference=meet", "--add=ann@a.example"]);
        assert_eq!(people, ["ann@a.example"]);
        let wrong = event_args(&json!({"start": "soon", "end": "x", "people": "ann"})).unwrap_err();
        assert_eq!(wrong.iter().map(|error| error.0).collect::<Vec<_>>(), ["title", "start", "end", "people"]);
        assert_eq!(event_args(&json!({"title": "x", "start": "2026-05-04 10:00", "end": "2026-05-04 09:00"})).unwrap_err()[0].0, "end");
    }

    #[test]
    fn lengths_and_days() {
        assert_eq!([0, 45, 60, 95].map(length), ["", "45 min", "1 h", "1 h 35 min"]);
        assert_eq!(heading("2026-05-04T10:00"), "Monday, 4 May");
        assert_eq!(hours(&json!({"all_day": true})), "All day");
        assert_eq!(hours(&json!({"start": "2026-05-04T10:00", "end": "2026-05-04T11:15"})), "10:00 – 11:15");
    }
}
