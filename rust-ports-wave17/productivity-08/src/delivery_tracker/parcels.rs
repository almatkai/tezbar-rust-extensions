//! Deliveries, what is known about their packages, and what follows from that.
use crate::{kit::{self, text}, store::{self, Store}, when};
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{json, Value};
use std::cmp::Ordering;
use tezbar_port_kit::ui;

pub static FILE: Store = Store { name: "deliveries", what: "your deliveries", lists: &["deliveries"] };

pub struct Carrier {
    pub id: &'static str,
    pub name: &'static str,
    pub color: &'static str,
    page: &'static str,
}

pub const CARRIERS: [Carrier; 3] = [
    Carrier { id: "usps", name: "USPS", color: "#3E8EF7", page: "https://tools.usps.com/go/TrackConfirmAction_input?qtc_tLabels1=" },
    Carrier { id: "ups", name: "UPS", color: "#F2802B", page: "https://www.ups.com/track?tracknum=" },
    Carrier { id: "fedex", name: "FedEx", color: "#8E4EC6", page: "https://www.fedex.com/wtrk/track/?action=track&tracknumbers=" },
];

pub fn carrier(id: &str) -> Option<&'static Carrier> {
    CARRIERS.iter().find(|carrier| carrier.id == id)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Delivery {
    pub id: String,
    pub name: String,
    pub number: String,
    pub carrier: String,
    pub date: Option<NaiveDate>,
    pub marked: bool,
    pub archived: Option<String>,
    pub notes: String,
}

impl Delivery {
    fn read(value: &Value) -> Option<Self> {
        let id = text(value, "id");
        (!id.is_empty()).then(|| Self {
            id: id.into(),
            name: ui::clean_line(text(value, "name"), 300),
            number: ui::clean_line(text(value, "trackingNumber"), 200),
            carrier: text(value, "carrier").into(),
            date: when::day(text(value, "manualDeliveryDate")),
            marked: value["manualMarkedAsDelivered"] == true,
            archived: (value["archived"] == true).then(|| text(value, "archivedAt").to_owned()),
            notes: ui::bounded(text(value, "notes"), 4000).trim().to_owned(),
        })
    }

    pub fn carrier_name(&self) -> &'static str {
        carrier(&self.carrier).map_or("Unknown", |carrier| carrier.name)
    }

    /// The page of the carrier for this number, and of no other carrier.
    pub fn page(&self) -> Option<String> {
        carrier(&self.carrier).map(|carrier| format!("{}{}", carrier.page, tezbar_extension_sdk::encode_component(&self.number)))
    }

    /// The one package that is known from what the user entered.
    pub fn by_hand(&self) -> Vec<Package> {
        let due = self.date.and_then(when::midnight).map(|midnight| midnight.with_timezone(&Utc));
        vec![Package { delivered: self.marked, due }]
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Package {
    pub delivered: bool,
    pub due: Option<DateTime<Utc>>,
}

impl Package {
    pub fn json(&self) -> Value {
        json!({"delivered": self.delivered, "deliveryDate": self.due.map(when::iso)})
    }
}

pub fn deliveries(book: &Value, archived: bool) -> Vec<Delivery> {
    kit::array(&book["deliveries"]).iter().filter_map(Delivery::read).filter(|delivery| delivery.archived.is_some() == archived).collect()
}

pub fn delivery(book: &Value, id: &str) -> Option<Delivery> {
    kit::array(&book["deliveries"]).iter().filter_map(Delivery::read).find(|delivery| delivery.id == id)
}

pub fn packages(book: &Value, id: &str) -> Vec<Package> {
    kit::array(&book["packages"][id]["packages"])
        .iter()
        .map(|package| Package {
            delivered: package["delivered"] == true,
            due: when::moment(text(package, "deliveryDate")).map(|due| due.with_timezone(&Utc)),
        })
        .collect()
}

/// Whether the packages have to be looked up again. A time in the future comes from a clock that
/// was set back and counts as old.
pub fn is_due(book: &Value, id: &str, minutes: i64, now: DateTime<Utc>) -> bool {
    let last = when::moment(text(&book["packages"][id], "lastUpdated")).map(|last| last.with_timezone(&Utc));
    last.is_none_or(|last| last > now || now.signed_duration_since(last).num_minutes() >= minutes)
}

pub fn all_delivered(packages: &[Package]) -> bool {
    !packages.is_empty() && packages.iter().all(|package| package.delivered)
}

/// The known date that is closest to now.
pub fn closest(packages: &[Package], now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    packages.iter().filter_map(|package| package.due).min_by_key(|due| due.signed_duration_since(now).abs())
}

/// Days until a delivery, counted up; zero for today and the past.
pub fn days(due: DateTime<Utc>, now: DateTime<Utc>) -> i64 {
    const DAY: i64 = 24 * 60 * 60 * 1000;
    let left = due.signed_duration_since(now).num_milliseconds().max(0);
    left / DAY + i64::from(left % DAY != 0)
}

/// The state in words and its colour.
pub fn status(packages: &[Package], now: DateTime<Utc>) -> (String, &'static str) {
    if packages.is_empty() {
        return ("No packages".into(), "orange");
    }
    if all_delivered(packages) {
        return ("Delivered".into(), "green");
    }
    let mut line = match closest(packages, now).map(|due| days(due, now)) {
        None => "En route".to_owned(),
        Some(0) => "Delivery expected today".into(),
        Some(1) => "1 day until delivery".into(),
        Some(days) => format!("{days} days until delivery"),
    };
    if packages.iter().any(|package| package.delivered) {
        line.push_str("; some packages delivered");
        return (line, "#3E8EF7");
    }
    (line, "secondarytext")
}

pub struct Entry {
    pub delivery: Delivery,
    pub packages: Vec<Package>,
}

#[derive(Default)]
pub struct Groups {
    pub today: Vec<Entry>,
    pub transit: Vec<Entry>,
    pub delivered: Vec<Entry>,
    pub unknown: Vec<Entry>,
}

/// Known dates first, the nearest at the top, then those with a part already delivered.
fn order(a: &Entry, b: &Entry, now: DateTime<Utc>) -> Ordering {
    let left = |entry: &Entry| closest(&entry.packages, now).map_or(i64::MAX, |due| days(due, now));
    let waiting = |entry: &Entry| !entry.packages.iter().any(|package| package.delivered);
    left(a).cmp(&left(b)).then(waiting(a).cmp(&waiting(b)))
}

pub fn groups(book: &Value, deliveries: Vec<Delivery>, now: DateTime<Utc>) -> Groups {
    let mut groups = Groups::default();
    for delivery in deliveries {
        let packages = packages(book, &delivery.id);
        let group = if packages.is_empty() {
            &mut groups.unknown
        } else if all_delivered(&packages) {
            &mut groups.delivered
        } else if closest(&packages, now).is_some_and(|due| days(due, now) == 0) {
            &mut groups.today
        } else {
            &mut groups.transit
        };
        group.push(Entry { delivery, packages });
    }
    groups.transit.sort_by(|a, b| order(a, b, now));
    groups
}

/// Changes one delivery by its id; all others, archived ones too, stay as they are.
pub fn update<T>(book: &mut Value, id: &str, work: impl FnOnce(&mut Value) -> T) -> Result<T, String> {
    let delivery = store::list(book, "deliveries")?.iter_mut().find(|delivery| text(delivery, "id") == id);
    delivery.map(work).ok_or_else(|| "This delivery was deleted in the meantime".into())
}

/// Forgets what the carrier said, so it is asked again.
pub fn forget(book: &mut Value, id: &str) {
    if let Some(packages) = book.get_mut("packages").and_then(Value::as_object_mut) {
        packages.remove(id);
    }
}

pub fn delete(book: &mut Value, ids: &[String]) -> Result<usize, String> {
    let list = store::list(book, "deliveries")?;
    let before = list.len();
    list.retain(|delivery| !ids.iter().any(|id| text(delivery, "id") == id));
    let gone = before - list.len();
    ids.iter().for_each(|id| forget(book, id));
    Ok(gone)
}

/// What a form says about a delivery.
#[derive(Debug, Clone)]
pub struct Draft {
    pub name: String,
    pub carrier: String,
    pub number: String,
    /// `None` when the form did not ask for a date.
    pub date: Option<Option<NaiveDate>>,
    pub notes: String,
}

/// Another delivery that is followed with this number.
pub fn twin(book: &Value, draft: &Draft, except: Option<&str>) -> Option<String> {
    let mut others = deliveries(book, false).into_iter().filter(|other| Some(other.id.as_str()) != except);
    others.find(|other| other.number == draft.number && other.carrier == draft.carrier).map(|other| other.name)
}

pub fn save(book: &mut Value, id: Option<&str>, draft: &Draft) -> Result<(), String> {
    let write = |delivery: &mut Value| {
        for (name, value) in [("name", &draft.name), ("trackingNumber", &draft.number), ("carrier", &draft.carrier), ("notes", &draft.notes)] {
            kit::set(delivery, name, json!(value));
        }
        if let Some(date) = draft.date {
            kit::set(delivery, "manualDeliveryDate", json!(date.map(|date| date.to_string())));
        }
    };
    let Some(id) = id else {
        let mut delivery = json!({"id": kit::new_id()?});
        write(&mut delivery);
        store::list(book, "deliveries")?.push(delivery);
        return Ok(());
    };
    let changed = update(book, id, |delivery| {
        let old = Delivery::read(delivery);
        write(delivery);
        let new = Delivery::read(delivery);
        let what = |delivery: Option<Delivery>| delivery.map(|d| (d.number, d.carrier, d.date));
        what(old) != what(new)
    })?;
    if changed {
        forget(book, id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(raw: &str) -> DateTime<Utc> {
        when::moment(raw).unwrap().with_timezone(&Utc)
    }

    fn package(delivered: bool, due: Option<&str>) -> Package {
        Package { delivered, due: due.map(at) }
    }

    #[test]
    fn a_state_is_said_in_words() {
        let now = at("2026-03-05T12:00:00Z");
        let said = |packages: &[Package]| status(packages, now).0;
        assert_eq!(said(&[]), "No packages");
        assert_eq!(said(&[package(true, None)]), "Delivered");
        assert_eq!(said(&[package(false, None)]), "En route");
        assert_eq!(said(&[package(false, Some("2026-03-05T00:00:00Z"))]), "Delivery expected today");
        assert_eq!(said(&[package(false, Some("2026-03-06T12:00:00Z"))]), "1 day until delivery");
        assert_eq!(said(&[package(false, Some("2026-03-06T12:00:01Z"))]), "2 days until delivery");
        assert_eq!(said(&[package(true, None), package(false, Some("2026-03-08T12:00:00Z"))]), "3 days until delivery; some packages delivered");
    }

    fn book() -> Value {
        let delivery = |id: &str, name: &str| json!({"id": id, "name": name, "trackingNumber": format!("N{id}"), "carrier": "usps"});
        let mut archived = delivery("z", "Старая");
        archived["archived"] = json!(true);
        archived["archivedAt"] = json!("2026-03-01T00:00:00Z");
        let known = |delivered: bool, due: Value| json!({"packages": [{"delivered": delivered, "deliveryDate": due}], "lastUpdated": "2026-03-05T11:00:00Z"});
        json!({
            "deliveries": [delivery("a", "En route"), delivery("b", "Later"), delivery("c", "Soon 📦"), delivery("d", "Today"), delivery("e", "There"), delivery("f", "New"), archived, 7],
            "packages": {"a": known(false, json!(null)), "b": known(false, json!("2026-03-15T00:00:00Z")), "c": known(false, json!("2026-03-08T00:00:00Z")), "d": known(false, json!("2026-03-05T00:00:00Z")), "e": known(true, json!(null))},
        })
    }

    #[test]
    fn deliveries_are_grouped_and_sorted() {
        let (book, now) = (book(), at("2026-03-05T12:00:00Z"));
        let groups = groups(&book, deliveries(&book, false), now);
        let names = |entries: &[Entry]| entries.iter().map(|entry| entry.delivery.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&groups.today), ["Today"]);
        assert_eq!(names(&groups.transit), ["Soon 📦", "Later", "En route"]);
        assert_eq!((names(&groups.delivered), names(&groups.unknown)), (vec!["There".into()], vec!["New".into()]));
        assert!(is_due(&book, "f", 30, now) && is_due(&book, "a", 60, now) && !is_due(&book, "a", 61, now));
        assert!(is_due(&book, "a", 60, at("2026-03-05T09:00:00Z")), "the clock was set back");
    }

    #[test]
    fn changes_leave_other_deliveries_alone() {
        let mut book = book();
        let draft = Draft { name: "Новая".into(), carrier: "ups".into(), number: "1Z 9".into(), date: None, notes: String::new() };
        save(&mut book, None, &draft).unwrap();
        assert_eq!(twin(&book, &draft, None).as_deref(), Some("Новая"));
        save(&mut book, Some("a"), &Draft { name: "Same number".into(), number: "Na".into(), carrier: "usps".into(), ..draft.clone() }).unwrap();
        assert_eq!(packages(&book, "a").len(), 1, "a new name asks nobody again");
        save(&mut book, Some("a"), &Draft { date: Some(when::day("2026-03-09")), number: "Na".into(), carrier: "usps".into(), ..draft.clone() }).unwrap();
        assert!(packages(&book, "a").is_empty());
        assert_eq!(delivery(&book, "a").unwrap().date, when::day("2026-03-09"));
        assert_eq!(delete(&mut book, &["b".into(), "gone".into()]).unwrap(), 1);
        assert!(save(&mut book, Some("b"), &draft).is_err());
        assert_eq!((deliveries(&book, true).len(), book["deliveries"].as_array().unwrap().len()), (1, 8));
    }

    #[test]
    fn a_number_goes_to_its_own_carrier() {
        let mut one = delivery(&book(), "a").unwrap();
        one.number = "9 4&x=Я".into();
        assert_eq!(one.page().as_deref(), Some("https://tools.usps.com/go/TrackConfirmAction_input?qtc_tLabels1=9%204%26x%3D%D0%AF"));
        one.carrier = "dhl".into();
        assert_eq!((one.page(), one.carrier_name()), (None, "Unknown"));
    }
}
