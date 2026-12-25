//! Packages followed through the Ship24 API.
use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    store::{self, Store},
    when,
};
use chrono::Utc;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.ship24.com/public/v1/trackers";
const PLANS: &str = "https://dashboard.ship24.com/general/subscriptions";
const EVENTS: usize = 300;
static FILE: Store = Store { name: "packages", what: "your packages", lists: &["parcels"] };

#[derive(Clone)]
struct Ship24 {
    key: String,
}

/// "in_transit" as "in transit".
fn human(raw: &str) -> String {
    ui::clean_line(&raw.replace('_', " "), 200)
}

fn stamp(raw: &str) -> String {
    when::moment(raw).map(|moment| moment.format("%d %b %Y %H:%M").to_string()).unwrap_or_default()
}

/// What Ship24 says is wrong.
fn problem(reply: &web::Reply) -> Fault {
    let answer = reply.json().unwrap_or_default();
    let errors = kit::array(&answer["errors"]);
    let coded = |start: &str| errors.iter().any(|error| text(error, "code").starts_with(start));
    if answer["code"] == "quota_limit_reached" || coded("quota_limit_reached") {
        return Fault::titled("Quota Used Up", "The quota of your Ship24 plan is used up. Check the plan or try again later.");
    }
    if coded("no_active_subscription") {
        return Fault { link: Some(("Open Ship24 Plans".into(), PLANS.into())), ..Fault::titled("No Active Plan", "Your Ship24 account has no active plan. Choose a free or paid one in the Ship24 dashboard.") };
    }
    if reply.status == 401 || coded("auth_") {
        return Fault::setup("Key Not Accepted", "Ship24 did not accept the API key. Check it in the settings.", Some(("Open Ship24", "https://www.ship24.com")));
    }
    let said: Vec<&str> = errors.iter().map(|error| Some(text(error, "message")).filter(|m| !m.is_empty()).unwrap_or(text(error, "code"))).filter(|m| !m.is_empty()).collect();
    let said = if said.is_empty() { text(&answer, "message").to_owned() } else { said.join("; ") };
    match (kit::judge(reply, "Ship24"), said.is_empty()) {
        (Err(fault), true) => fault,
        (Err(fault), false) => Fault::titled(&fault.title, kit::clip(&said, 300)),
        // A good status, but not the expected answer.
        (Ok(_), _) => Fault::titled("Unreadable Answer", "Ship24 sent something unexpected. Try again later."),
    }
}

/// The tracking that still moves, when a number was used more than once.
fn best(trackings: &[Value]) -> Option<&Value> {
    let moving = |tracking: &&Value| {
        let shipment = &tracking["shipment"];
        let is = |name: &str, value: &str| text(shipment, name).eq_ignore_ascii_case(value);
        !is("statusCategory", "exception") && !is("statusCode", "delivery_delivered") && !is("statusMilestone", "delivered")
    };
    trackings.iter().find(moving).or(trackings.first())
}

/// The state in one or two words.
fn status(tracking: &Value) -> String {
    let shipment = &tracking["shipment"];
    let found = ["statusMilestone", "statusCategory"].map(|name| human(text(shipment, name)));
    found.into_iter().find(|status| !status.is_empty()).unwrap_or("unknown status".into())
}

/// Couriers as Ship24 names them.
fn couriers(tracking: &Value) -> String {
    let names: Vec<&str> = kit::array(&tracking["tracker"]["courierCode"]).iter().filter_map(Value::as_str).collect();
    ui::clean_line(&names.join(", "), 200)
}

fn events(tracking: &Value) -> Vec<&Value> {
    let mut events: Vec<&Value> = kit::array(&tracking["events"]).iter().collect();
    events.sort_by_cached_key(|event| std::cmp::Reverse(when::moment(text(event, "datetime"))));
    events
}

/// What the list keeps of a tracking.
fn brief(tracking: &Value) -> Value {
    let latest = events(tracking).first().and_then(|event| when::moment(text(event, "datetime")));
    json!({
        "status": status(tracking), "milestone": text(&tracking["shipment"], "statusMilestone").to_lowercase(),
        "couriers": couriers(tracking), "latest": latest.map(|moment| when::short(moment.date_naive())),
    })
}

fn icon(row: &Value) -> Value {
    let milestone = text(row, "milestone");
    let has = |words: &[&str]| words.iter().any(|word| milestone.contains(word));
    match () {
        _ if row["error"].is_string() => kit::glyph("raycast-warning", "red"),
        _ if row["status"].is_null() => kit::glyph("raycast-circle", "secondarytext"),
        _ if has(&["delivered"]) => kit::glyph("raycast-checkmark", "green"),
        _ if has(&["transit", "shipping", "out_for_delivery"]) => kit::glyph("✈", "orange"),
        _ if has(&["pickup", "collected"]) => kit::glyph("📦", "orange"),
        _ if has(&["exception", "failed"]) => kit::glyph("raycast-warning", "red"),
        _ => kit::glyph("raycast-clock", "secondarytext"),
    }
}

/// The text of an event without the place, which has its own column.
fn event_status(event: &Value) -> String {
    let (status, place) = (ui::clean_line(text(event, "status"), 500), ui::clean_line(text(event, "location"), 300));
    if place.is_empty() || !status.contains(&place) {
        return status;
    }
    let short = status.split("----").next().unwrap_or_default().replace(&place, "");
    short.trim().to_owned()
}

fn cell(raw: &str) -> String {
    let line = ui::clean_line(raw, 500);
    if line.is_empty() { "-".into() } else { ui::escape_markdown(&line) }
}

/// Lines of "name: value", without the empty ones.
fn facts(title: &str, facts: Vec<(&str, String)>) -> String {
    let lines: Vec<String> = facts.into_iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| format!("**{name}:** {}", cell(&value))).collect();
    if lines.is_empty() { String::new() } else { format!("## {title}\n\n{}", lines.join("\n\n")) }
}

fn yes_no(value: &Value) -> String {
    value.as_bool().map_or("", |yes| if yes { "Yes" } else { "No" }).into()
}

fn report(parcel: &Value, tracking: &Value, error: Option<&str>) -> String {
    let (number, name) = (ui::escape_markdown(text(parcel, "trackingNumber")), ui::escape_markdown(text(parcel, "name")));
    let heading = if name.is_empty() { &number } else { &name };
    if let Some(error) = error {
        return format!("# {heading}\n\n## Error\n\n{}", ui::escape_markdown(error));
    }
    if !tracking.is_object() {
        return format!("# {heading}\n\n## Status\n\nThere is no tracking information yet.");
    }
    let (shipment, tracker) = (&tracking["shipment"], &tracking["tracker"]);
    let mut parts = vec![format!("# {heading}\n\n**Tracking Number:** {number} ({})", ui::escape_markdown(&status(tracking)))];
    let events = events(tracking);
    let mut table = String::from("## Tracking Events\n\n");
    if events.is_empty() {
        table.push_str("There are no events yet.");
    } else {
        table.push_str("| Date & Time | Status | Location | Milestone | Details |\n|---|---|---|---|---|\n");
        for event in events.iter().take(EVENTS) {
            let milestone = [text(event, "statusMilestone"), text(event, "statusCategory")].into_iter().find(|m| !m.is_empty()).unwrap_or_default();
            let details = [("Courier", "courierCode"), ("Code", "statusCode")].iter().filter(|(_, key)| !text(event, key).is_empty()).map(|(title, key)| format!("{title}: {}", text(event, key)));
            let columns = [stamp(text(event, "datetime")), event_status(event), text(event, "location").into(), human(milestone), details.collect::<Vec<_>>().join(", ")];
            table.push_str(&format!("| {} |\n", columns.map(|column| cell(&column)).join(" | ")));
        }
        if events.len() > EVENTS {
            table.push_str(&format!("\nThe {} oldest events are not shown.", events.len() - EVENTS));
        }
    }
    parts.push(table);
    let others: Vec<&str> = kit::array(&shipment["trackingNumbers"]).iter().map(|other| text(other, "tn")).filter(|other| !other.is_empty() && *other != text(parcel, "trackingNumber")).collect();
    parts.push(facts("Basic Information", vec![
        ("Courier Code", couriers(tracking)),
        ("Shipment ID", text(shipment, "shipmentId").into()),
        ("Origin", text(shipment, "originCountryCode").into()),
        ("Destination", text(shipment, "destinationCountryCode").into()),
        ("Status Code", text(shipment, "statusCode").into()),
        ("Subscribed", yes_no(&tracker["isSubscribed"])),
        ("Tracked", yes_no(&tracker["isTracked"])),
        ("Additional Tracking Numbers", others.join(", ")),
    ]));
    let statistics = &tracking["statistics"];
    let mut timeline = vec![("Status Category", human(text(statistics, "statusCategory"))), ("Status Milestone", human(text(statistics, "statusMilestone")))];
    timeline.extend(
        [
            ("Info Received", "infoReceivedDatetime"),
            ("In Transit", "inTransitDatetime"),
            ("Out for Delivery", "outForDeliveryDatetime"),
            ("Delivered", "deliveredDatetime"),
            ("Available for Pickup", "availableForPickupDatetime"),
            ("Failed Attempt", "failedAttemptDatetime"),
            ("Exception", "exceptionDatetime"),
        ]
        .map(|(title, key)| (title, stamp(text(&statistics["timestamps"], key)))),
    );
    parts.push(facts("Timeline", timeline));
    parts.push(facts("Technical Information", vec![
        ("Tracker ID", text(tracker, "trackerId").into()),
        ("Tracker Created", stamp(text(tracker, "createdAt"))),
        ("Added to Tezbar", stamp(text(parcel, "addedAt"))),
    ]));
    parts.retain(|part| !part.is_empty());
    parts.join("\n\n")
}

fn parcels(book: &Value) -> impl Iterator<Item = &Value> {
    kit::array(&book["parcels"]).iter().filter(|parcel| !text(parcel, "trackingNumber").is_empty())
}

fn parcel<'a>(book: &'a Value, number: &str) -> Option<&'a Value> {
    parcels(book).find(|parcel| text(parcel, "trackingNumber") == number)
}

/// Adds a parcel or replaces the one with the same number.
fn save(book: &mut Value, number: &str, name: &str) -> Result<(), String> {
    let mut entry = json!({"trackingNumber": number, "addedAt": when::iso(Utc::now())});
    if !name.is_empty() {
        kit::set(&mut entry, "name", json!(name));
    }
    let list = store::list(book, "parcels")?;
    match list.iter_mut().find(|parcel| text(parcel, "trackingNumber") == number) {
        Some(old) => *old = entry,
        None => list.push(entry),
    }
    Ok(())
}

impl Ship24 {
    /// `None` when Ship24 has nothing about the number yet.
    async fn search(&self, number: &str) -> Result<Option<Value>, Fault> {
        let url = format!("{API}/search/{}/results", sdk::encode_component(number));
        let reply = kit::read(|| web::Request::get(&url).bearer(&self.key)).await?;
        let answer = reply.json().unwrap_or_default();
        match answer["data"]["trackings"].as_array().filter(|_| reply.ok()) {
            Some(trackings) => Ok(best(trackings).cloned()),
            None => Err(problem(&reply)),
        }
    }

    /// Asks Ship24 to follow a number. It may already do so, and the search after this tells whether
    /// all is well, so the answer is not needed.
    async fn follow(&self, number: &str) {
        let _ = web::Request::post(format!("{API}/track"), json!({"trackingNumber": number})).bearer(&self.key).send().await;
    }

    /// The row data of one number and whether the key or the plan is the problem.
    async fn row(&self, number: &str) -> (Value, Option<Fault>) {
        match self.search(number).await {
            Ok(tracking) => (tracking.as_ref().map_or(json!({}), brief), None),
            Err(fault) => (json!({"error": fault.message}), Some(fault).filter(|fault| fault.settings || fault.link.is_some())),
        }
    }

    fn actions(view: &mut View, number: &str) -> [String; 3] {
        let copy = kit::copy(view, "Copy Tracking Number", number, "Copied the tracking number");
        kit::key(view, &["cmd", "shift"], "c");
        let site = view.action("Track on Ship24 Website", "open", format!("https://www.ship24.com/tracking?p={}", sdk::encode_component(number)));
        kit::key(view, &["cmd"], "o");
        let remove = kit::danger(view, "Remove Package", "remove", json!(number));
        kit::key(view, &["ctrl"], "x");
        [copy, site, remove]
    }

    fn draw_list(&self, screen: &Value, view: &mut View) -> Page {
        let add = view.action("Add Package", "push", json!({"view": "add"}));
        kit::key(view, &["cmd"], "n");
        let all = view.action("Refresh All", "refresh", Value::Null);
        let mut rows = vec![];
        for parcel in parcels(&screen["book"]) {
            let (number, name) = (text(parcel, "trackingNumber"), text(parcel, "name"));
            let row = &screen["rows"][number];
            let subtitle: Vec<&str> = [if name.is_empty() { "" } else { number }, text(row, "couriers"), text(row, "latest")].into_iter().filter(|part| !part.is_empty()).collect();
            let state = match row["error"].as_str() {
                Some(error) => format!("Error: {}", kit::clip(error, 80)),
                None => row["status"].as_str().unwrap_or("no status yet").to_owned(),
            };
            let details = view.action("Show Details", "push", json!({"view": "details", "number": number}));
            let [copy, site, remove] = Self::actions(view, number);
            let again = view.action("Refresh Status", "renew", json!(number));
            kit::key(view, &["cmd"], "r");
            rows.push(
                Row {
                    id: number,
                    title: if name.is_empty() { number } else { name },
                    subtitle: &subtitle.join(" • "),
                    icon: icon(row),
                    accessories: vec![kit::note(state)],
                    keywords: vec![number.to_owned()],
                    actions: vec![details, add.clone(), copy, site, again, all.clone(), remove],
                }
                .build(),
            );
        }
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No Packages", "Add your first package to start tracking.", &[add]));
        }
        Page::new("My Packages", kit::list(rows, json!({"searchBarPlaceholder": "Search packages…"})))
    }

    fn draw_details(&self, screen: &Value, view: &mut View) -> Page {
        let number = text(screen, "number");
        let empty = Value::Null;
        let parcel = parcel(&screen["book"], number).unwrap_or(&empty);
        let again = view.action("Refresh Status", "refresh", Value::Null);
        kit::key(view, &["cmd"], "r");
        let rename = view.action("Rename Package", "push", json!({"view": "rename", "number": number}));
        let mut actions = vec![again, rename];
        actions.extend(Self::actions(view, number));
        if screen["settings"] == true {
            actions.push(view.action("Open Settings", "settings", Value::Null));
        }
        let title = if text(parcel, "name").is_empty() { number } else { text(parcel, "name") };
        Page::new(title, kit::detail(&report(parcel, &screen["tracking"], screen["error"].as_str()), &[], actions))
    }
}

impl App for Ship24 {
    fn home(&self) -> Value {
        json!({"view": "list"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.key.is_empty() {
            return Err(Fault::setup("Ship24 API Key Missing", "Add the API key of your Ship24 account in the settings. A free account is enough to start.", Some(("Open Ship24", "https://www.ship24.com"))));
        }
        let book = FILE.read(ctx).await?;
        match text(screen, "view") {
            "details" | "rename" => {
                let number = text(screen, "number").to_owned();
                if parcel(&book, &number).is_none() {
                    return Err(Fault::titled("Package Not Found", "This package was removed in the meantime."));
                }
                if screen["view"] == "details" {
                    let (tracking, fault) = match self.search(&number).await {
                        Ok(tracking) => (tracking.unwrap_or_default(), None),
                        Err(fault) => (Value::Null, Some(fault)),
                    };
                    kit::set(screen, "tracking", tracking);
                    kit::set(screen, "settings", json!(fault.as_ref().is_some_and(|fault| fault.settings)));
                    kit::set(screen, "error", json!(fault.map(|fault| fault.message)));
                }
            }
            "add" => {}
            _ => {
                let numbers: Vec<String> = parcels(&book).map(|parcel| text(parcel, "trackingNumber").to_owned()).collect();
                let found = kit::fan_out(numbers, 6, |number| {
                    let api = self.clone();
                    async move {
                        let (row, fault) = api.row(&number).await;
                        (number, row, fault)
                    }
                })
                .await;
                let mut rows = json!({});
                for (number, row, fault) in found {
                    // A wrong key or a missing plan concerns every package.
                    if let Some(fault) = fault {
                        return Err(fault);
                    }
                    kit::set(&mut rows, &number, row);
                }
                kit::set(screen, "rows", rows);
            }
        }
        kit::set(screen, "book", book);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "view") {
            "details" => self.draw_details(screen, view),
            "add" => {
                let fields = vec![
                    kit::field("TextField", "trackingNumber", "Tracking Number", screen, json!(""), json!({"placeholder": "Enter tracking number", "required": true})),
                    kit::field("TextField", "packageName", "Package Name (Optional)", screen, json!(""), json!({"placeholder": "For example Phone Case"})),
                    kit::describe("", "Ship24 finds the courier by the number."),
                ];
                let add = view.submit("Add Package", "add", Value::Null);
                Page::new("Add Package", kit::form(fields, vec![add]))
            }
            "rename" => {
                let number = text(screen, "number");
                let name = parcel(&screen["book"], number).map(|parcel| text(parcel, "name")).unwrap_or_default();
                let fields = vec![
                    kit::describe("Tracking Number", number),
                    kit::field("TextField", "name", "Package Name", screen, json!(name), json!({"placeholder": "Leave empty to show the number"})),
                ];
                let save = view.submit("Rename Package", "rename", Value::Null);
                Page::new("Rename Package", kit::form(fields, vec![save]))
            }
            _ => self.draw_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        match verb {
            "renew" => {
                let number = data.as_str().unwrap_or_default();
                let (row, _) = self.row(number).await;
                let mut rows = screen["rows"].clone();
                kit::set(&mut rows, number, row);
                kit::set(screen, "rows", rows);
                Ok(After::Redraw)
            }
            "add" => {
                let (number, name) = (ui::clean_line(text(form, "trackingNumber"), 200), ui::clean_line(text(form, "packageName"), 300));
                if number.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("trackingNumber", "Enter the tracking number".into())]));
                }
                kit::set(screen, "values", form.clone());
                kit::set(screen, "errors", Value::Null);
                self.follow(&number).await;
                let found = self.search(&number).await.map_err(|fault| Fault { title: "Failed to Add Package".into(), ..fault })?;
                FILE.change(ctx, move |book| save(book, &number, &name)).await?;
                let message = if found.is_some() { "Tracking information found" } else { "Tracking information will follow" };
                Ok(After::Done("Package Added".into(), message.into()))
            }
            "rename" => {
                let (number, name) = (text(screen, "number").to_owned(), ui::clean_line(text(form, "name"), 300));
                let message = if name.is_empty() { "The name was removed".into() } else { name.clone() };
                FILE.change(ctx, move |book| {
                    let parcel = store::list(book, "parcels")?.iter_mut().find(|parcel| text(parcel, "trackingNumber") == number);
                    let parcel = parcel.and_then(Value::as_object_mut).ok_or("This package was removed in the meantime")?;
                    if name.is_empty() {
                        parcel.remove("name");
                    } else {
                        parcel.insert("name".into(), json!(name));
                    }
                    Ok(())
                })
                .await?;
                Ok(After::Done("Package Renamed".into(), message))
            }
            "remove" => {
                let number = data.as_str().unwrap_or_default().to_owned();
                let name = parcel(&screen["book"], &number).map(|parcel| text(parcel, "name")).filter(|name| !name.is_empty()).unwrap_or(&number);
                if !kit::confirm(ctx, "Remove Package", &format!("Stop tracking \"{}\" and remove it from the list?", kit::clip(name, 200)), "Remove").await? {
                    return Ok(After::Stay);
                }
                FILE.change(ctx, move |book| {
                    store::list(book, "parcels")?.retain(|parcel| text(parcel, "trackingNumber") != number);
                    Ok(())
                })
                .await?;
                let said = "Package Removed".to_owned();
                Ok(if screen["view"] == "details" { After::Done(said, String::new()) } else { After::Changed(said, String::new(), true) })
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Ship24 { key: text(&payload["preferences"], "apiKey").trim().to_owned() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: Value) -> web::Reply {
        web::Reply { status, headers: Default::default(), body: body.to_string().into_bytes() }
    }

    #[test]
    fn the_moving_tracking_is_chosen() {
        let of = |id: u8, milestone: &str, category: &str| json!({"id": id, "shipment": {"statusMilestone": milestone, "statusCategory": category}});
        let id = |list: &[Value]| best(list).map(|t| t["id"].clone());
        assert_eq!(id(&[of(1, "Delivered", ""), of(2, "", "Exception"), of(3, "in_transit", "transit")]), Some(json!(3)));
        assert_eq!(id(&[of(1, "delivered", ""), of(2, "", "exception")]), Some(json!(1)));
        assert_eq!((id(&[]), id(&[json!("x")])), (None, Some(json!(null))));
    }

    #[test]
    fn problems_say_what_to_do() {
        let quota = problem(&reply(429, json!({"code": "quota_limit_reached"})));
        assert_eq!(quota.title, "Quota Used Up");
        assert!(problem(&reply(403, json!({"errors": [{"code": "no_active_subscription"}]}))).link.is_some());
        assert!(problem(&reply(400, json!({"errors": [{"code": "auth_invalid_header", "message": "x"}]}))).settings);
        let said = problem(&reply(422, json!({"errors": [{"message": "Неверный номер"}, {"code": "bad_number"}]})));
        assert_eq!(said.message, "Неверный номер; bad_number");
        assert_eq!(problem(&reply(500, json!("<html>"))).title, "Service Trouble");
        assert_eq!(problem(&reply(200, json!([]))).title, "Unreadable Answer");
        assert!(problem(&reply(400, json!({"message": "я".repeat(5000)}))).message.chars().count() <= 300);
    }

    #[test]
    fn a_report_has_the_newest_event_first() {
        let tracking = json!({
            "tracker": {"trackerId": "t-1", "courierCode": ["dhl", "gls"], "isTracked": true, "createdAt": "2026-03-01T08:00:00"},
            "shipment": {"statusMilestone": "in_transit", "trackingNumbers": [{"tn": "A|1"}, {"tn": "B2"}]},
            "events": [
                {"datetime": "2026-03-01T10:00:00", "status": "Accepted"},
                {"datetime": "2026-03-02T11:30:00", "status": "Прибыло Алматы ---- Алматы", "location": "Алматы", "statusMilestone": "in_transit", "courierCode": "dhl", "statusCode": "x_y"},
                "junk",
            ],
            "statistics": {"timestamps": {"inTransitDatetime": "2026-03-02T11:30:00"}},
        });
        let shown = report(&json!({"trackingNumber": "A|1", "name": "Книги 📚"}), &tracking, None);
        assert!(shown.starts_with("# Книги 📚\n\n**Tracking Number:** A\\|1 (in transit)"), "{shown}");
        assert!(shown.contains("| 02 Mar 2026 11:30 | Прибыло | Алматы | in transit | Courier: dhl, Code: x\\_y |"), "{shown}");
        assert!(shown.find("Прибыло") < shown.find("Accepted"));
        for part in ["**Courier Code:** dhl, gls", "**Tracked:** Yes", "**Additional Tracking Numbers:** B2", "**In Transit:** 02 Mar 2026 11:30", "**Tracker ID:** t\\-1"] {
            assert!(shown.contains(part), "{part} in {shown}");
        }
        assert!(!shown.contains("Subscribed"));
        assert_eq!(brief(&tracking), json!({"status": "in transit", "milestone": "in_transit", "couriers": "dhl, gls", "latest": "Mar 2, 2026"}));
        assert!(report(&json!({"trackingNumber": "A"}), &json!({}), None).contains("no events yet"));
        assert!(report(&json!({"trackingNumber": "A"}), &json!(null), Some("No *way*")).contains("No \\*way\\*"));
    }

    #[test]
    fn the_same_number_is_kept_once() {
        let mut book = json!({});
        save(&mut book, "A1", "Книга").unwrap();
        save(&mut book, "B2", "").unwrap();
        save(&mut book, "A1", "Lamp").unwrap();
        assert_eq!(parcels(&book).map(|p| text(p, "name")).collect::<Vec<_>>(), ["Lamp", ""]);
        assert!(parcel(&book, "C").is_none());
    }
}
