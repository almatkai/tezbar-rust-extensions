//! Timezone Buddy: people, their time zones and what time it is for them.
use crate::{
    clock::{self, Now},
    kit,
    tray::{Menu, MAX_ROWS},
};
use chrono::{DateTime, Duration, TimeZone, Timelike, Utc};
use chrono_tz::{Tz, TZ_VARIANTS};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "timezone-buddy";
const KEY: &str = "buddies";
const TITLE: &str = "Timezone Buddy";
const MAX_BUDDIES: usize = 500;
const MAX_FORM_ROWS: u64 = 20;

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Buddy {
    id: String,
    name: String,
    #[serde(default)]
    twitter_handle: String,
    tz: String,
    /// Fields this version does not know are kept.
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl Buddy {
    fn new(name: &str, tz: Tz, handle: &str) -> Self {
        Self {
            id: kit::new_id(),
            name: name.into(),
            twitter_handle: handle.trim().trim_start_matches('@').into(),
            tz: tz.name().into(),
            rest: Map::new(),
        }
    }

    fn zone(&self) -> Option<Tz> {
        self.tz.parse().ok()
    }

    fn icon(&self) -> Value {
        if self.twitter_handle.is_empty() {
            return json!("Person");
        }
        let handle = sdk::encode_component(&self.twitter_handle);
        json!({"source": format!("https://unavatar.io/twitter/{handle}"), "mask": "circle"})
    }

    fn same_as(&self, other: &Self) -> bool {
        self.tz == other.tz && self.name.to_lowercase() == other.name.to_lowercase()
    }
}

/// Two names for the same clock, such as an old and a new name of one city.
fn same_clock(a: Tz, b: Tz) -> bool {
    [1, 7].iter().all(|month| {
        Utc.with_ymd_and_hms(2026, *month, 1, 0, 0, 0)
            .single()
            .is_some_and(|time| clock::offset(a, time) == clock::offset(b, time))
    })
}

/// Accepts a full name ("europe/london") or just its last part ("New York").
fn find_zone(input: &str) -> Result<Tz, String> {
    let wanted = input.split_whitespace().collect::<Vec<_>>().join("_").to_lowercase();
    if wanted.is_empty() {
        return Err("Enter a time zone, for example Europe/London".into());
    }
    let name = |zone: &Tz| zone.name().to_lowercase();
    if let Some(zone) = TZ_VARIANTS.iter().find(|zone| name(zone) == wanted) {
        return Ok(*zone);
    }
    let cities: Vec<Tz> = TZ_VARIANTS
        .iter()
        .filter(|zone| name(zone).rsplit('/').next() == Some(wanted.as_str()))
        .copied()
        .collect();
    if let Some(first) = cities.first().filter(|first| cities.iter().all(|zone| same_clock(**first, *zone))) {
        return Ok(*first);
    }
    let similar: Vec<&str> = TZ_VARIANTS
        .iter()
        .filter(|zone| name(zone).contains(&wanted))
        .map(|zone| zone.name())
        .take(4)
        .collect();
    let input = ui::clean_line(input, 80);
    Err(if similar.is_empty() {
        format!("Unknown time zone \"{input}\". Use a name such as Europe/London.")
    } else {
        format!("\"{input}\" is not exact. Did you mean {}?", similar.join(", "))
    })
}

/// One row of a list: comma or tab separated, with double quotes around fields that need them.
fn split_row(line: &str) -> Vec<String> {
    let delimiter = if line.contains('\t') { '\t' } else { ',' };
    let mut fields = vec![];
    let mut chars = line.chars().peekable();
    loop {
        while chars.next_if_eq(&' ').is_some() {}
        let mut field = String::new();
        if chars.next_if_eq(&'"').is_some() {
            while let Some(c) = chars.next() {
                if c != '"' {
                    field.push(c);
                } else if chars.next_if_eq(&'"').is_some() {
                    field.push('"');
                } else {
                    break;
                }
            }
            while chars.next_if(|c| *c != delimiter).is_some() {}
        } else {
            while let Some(c) = chars.next_if(|c| *c != delimiter) {
                field.push(c);
            }
            field.truncate(field.trim_end().len());
        }
        fields.push(field);
        if chars.next().is_none() {
            return fields;
        }
    }
}

fn parse_list(text: &str) -> Result<Vec<Buddy>, String> {
    let (mut buddies, mut errors) = (vec![], vec![]);
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields = split_row(line);
        let part = |index: usize| fields.get(index).map(String::as_str).unwrap_or_default();
        let name = ui::clean_line(part(0), 200);
        if name.is_empty() {
            errors.push(format!("Line {}: the name is missing", index + 1));
            continue;
        }
        match find_zone(part(1)) {
            Err(error) => errors.push(format!("Line {}: {error}", index + 1)),
            Ok(zone) => buddies.push(Buddy::new(&name, zone, &ui::clean_line(part(2), 100))),
        }
    }
    if errors.len() > 5 {
        let more = errors.len() - 5;
        errors.truncate(5);
        errors.push(format!("and {more} more"));
    }
    if !errors.is_empty() {
        Err(errors.join("\n"))
    } else if buddies.is_empty() {
        Err("Enter at least one person".into())
    } else {
        Ok(buddies)
    }
}

/// The text `parse_list` reads.
fn format_list(buddies: &[Buddy]) -> String {
    let quote = |text: &str| {
        if text.contains(['"', ',', '\t']) || text.starts_with('#') {
            format!("\"{}\"", text.replace('"', "\"\""))
        } else {
            text.to_owned()
        }
    };
    let row = |buddy: &Buddy| {
        let mut row = format!("{}, {}", quote(&buddy.name), buddy.tz);
        if !buddy.twitter_handle.is_empty() {
            row.push_str(&format!(", {}", quote(&buddy.twitter_handle)));
        }
        row
    };
    buddies.iter().map(row).collect::<Vec<_>>().join("\n")
}

fn sort(buddies: &mut [Buddy], mode: &str, utc: DateTime<Utc>) {
    buddies.sort_by_cached_key(|buddy| {
        let offset = buddy.zone().map_or(i32::MAX, |zone| clock::offset(zone, utc));
        let (offset, zone) = match mode {
            "time" => (offset, String::new()),
            "timezone" => (0, buddy.tz.clone()),
            _ => (0, String::new()),
        };
        (offset, zone, buddy.name.to_lowercase())
    });
}

/// How far their clock is from this computer's clock.
fn difference(zone: Tz, now: Now) -> String {
    match i64::from(clock::offset(zone, now.utc) - clock::offset(now.zone, now.utc)) {
        0 => "same time as you".into(),
        s if s > 0 => format!("{} ahead", clock::duration(s)),
        s => format!("{} behind", clock::duration(-s)),
    }
}

/// Colour, icon and advice for an hour of their day.
fn advice(hour: u32) -> (&'static str, &'static str, &'static str) {
    match hour {
        9..=18 => ("green", "Person", "good time to reach out"),
        8 => ("yellow", "Warning", "early, may be busy"),
        19..=22 => ("yellow", "Warning", "evening, may be busy"),
        5..=7 => ("red", "Moon", "early, probably asleep"),
        _ => ("red", "Moon", "night, probably asleep"),
    }
}

/// `now` moved by whole hours, to plan ahead.
fn shifted(now: Now, shift: i64) -> Now {
    Now { utc: now.utc + Duration::hours(shift.clamp(-168, 168)), ..now }
}

fn row(buddy: &Buddy, at: Now, actions: Vec<String>) -> Value {
    let Some(zone) = buddy.zone() else {
        let text = format!("unknown time zone \"{}\"", ui::clean_line(&buddy.tz, 80));
        return ui::list_item(&buddy.id, &buddy.name, &text, None, actions);
    };
    let time = at.utc.with_timezone(&zone);
    let (color, icon, text) = advice(time.hour());
    let subtitle = format!("{} \u{b7} {text}", difference(zone, at));
    let mut item = ui::list_item(&buddy.id, &buddy.name, &subtitle, None, actions);
    item["props"]["icon"] = buddy.icon();
    item["props"]["accessories"] = json!([
        {"text": buddy.tz.replace('_', " ")},
        {"tag": {"value": clock::show_with_day(time, at.today(), false), "color": color}, "tooltip": text, "icon": icon},
    ]);
    item
}

fn list(buddies: &[Buddy], now: Now, state: &mut Value) -> Value {
    let shift = state["shift"].as_i64().unwrap_or(0);
    let at = shifted(now, shift);
    let mut view = View::default();
    let adding = [
        view.action("Add Buddy", "add", Value::Null),
        view.action("Add Multiple Buddies", "many", Value::Null),
        view.action("Import Buddies", "import", Value::Null),
    ];
    let mut shared = vec![];
    if !buddies.is_empty() {
        shared.push(view.action("Copy All Buddies", "copy-all", Value::Null));
        shared.push(view.action("Add 1 Hour", "shift", 1));
        shared.push(view.action("Subtract 1 Hour", "shift", -1));
        if shift != 0 {
            shared.push(view.action("Back to the Current Time", "shift", 0));
        }
        shared.push(view.action("Sort by Name", "sort", "name"));
        shared.push(view.action("Sort by Local Time", "sort", "time"));
        shared.push(view.action("Sort by Timezone", "sort", "timezone"));
    }
    let rows: Vec<Value> = buddies
        .iter()
        .map(|buddy| {
            let id = buddy.id.as_str();
            let mut actions = vec![adding[0].clone(), view.action("Edit Buddy", "edit", id)];
            actions.extend_from_slice(&adding[1..]);
            actions.extend_from_slice(&shared);
            actions.push(view.action("Move Up", "up", id));
            actions.push(view.action("Move Down", "down", id));
            actions.push(view.action("Delete Buddy", "delete", id));
            row(buddy, at, actions)
        })
        .collect();
    let mut heading = format!("Your time: {}", clock::show(at.local(), false));
    if shift != 0 {
        heading.push_str(&format!(" ({shift:+} hr{})", if shift.abs() == 1 { "" } else { "s" }));
    }
    let children = if rows.is_empty() {
        vec![ui::empty("List.EmptyView", "No buddies yet", "Add someone to see what time it is for them.", &adding)]
    } else {
        vec![ui::section(&heading, rows)]
    };
    let root = json!({"searchBarPlaceholder": "Search your buddies", "actionIds": adding});
    state["minute"] = json!(now.minute());
    view.finish(state, TITLE, ui::node("List", root, children))
}

type Errors = HashMap<String, String>;
type Form = (Vec<Value>, Vec<String>);

fn zone_field(id: &str, zone: &str, errors: &Errors) -> Value {
    let field = kit::field("Form.TextField", id, "Time zone", zone, "Europe/London or New York");
    kit::with_error(field, errors.get(id))
}

fn person_form(view: &mut View, buddy: Option<&Buddy>, zone: &str, errors: &Errors) -> Form {
    let (name, handle, zone) = buddy.map_or(("", "", zone), |b| (&b.name, &b.twitter_handle, &b.tz));
    let fields = vec![
        kit::with_error(kit::field("Form.TextField", "name", "Name", name, "Name"), errors.get("name")),
        kit::field("Form.TextField", "twitter_handle", "Twitter/X handle", handle, "Optional, used for the picture"),
        zone_field("timezone", zone, errors),
    ];
    let submit = match buddy {
        Some(buddy) => view.submit("Update Buddy", "save", buddy.id.as_str()),
        None => view.submit("Add Buddy", "save", Value::Null),
    };
    (fields, vec![submit])
}

fn many_form(view: &mut View, rows: u64, zone: &str, errors: &Errors) -> Form {
    let mut fields = vec![ui::node("Form.Description", json!({"text": "Rows without a name are skipped."}), vec![])];
    for i in 0..rows {
        if i > 0 {
            fields.push(ui::node("Form.Separator", json!({}), vec![]));
        }
        let name = format!("name_{i}");
        let field = kit::field("Form.TextField", &name, &format!("Buddy {}", i + 1), "", "Name");
        fields.push(kit::with_error(field, errors.get(&name)));
        fields.push(zone_field(&format!("tz_{i}"), zone, errors));
        fields.push(kit::field("Form.TextField", &format!("handle_{i}"), "Twitter/X handle", "", "Optional"));
    }
    let mut actions = vec![view.submit("Add Buddies", "save-many", rows)];
    if rows < MAX_FORM_ROWS {
        actions.push(view.action("Add Row", "rows", rows + 1));
    }
    if rows > 1 {
        actions.push(view.action("Remove Last Row", "rows", rows - 1));
    }
    (fields, actions)
}

fn import_form(view: &mut View, errors: &Errors) -> Form {
    let help = "One person per line: name, time zone, Twitter/X handle (optional). Rows copied from a \
                spreadsheet also work. Put a name with a comma in double quotes.";
    let example = "Aigerim, Asia/Almaty\n\"Lee, Sam\", America/New_York, samlee";
    let fields = vec![
        ui::node("Form.Description", json!({"text": help}), vec![]),
        kit::with_error(kit::field("Form.TextArea", "list", "Buddies", "", example), errors.get("list")),
    ];
    (fields, vec![view.submit("Import Buddies", "save-import", Value::Null)])
}

fn form(state: &mut Value, buddies: &[Buddy], now: Now, errors: &Errors) -> Value {
    let screen = state["screen"].clone();
    let zone = now.zone.name();
    let mut view = View::default();
    let (title, (fields, actions)) = match screen["form"].as_str() {
        Some("many") => {
            let rows = screen["rows"].as_u64().unwrap_or(3).clamp(1, MAX_FORM_ROWS);
            ("Add Multiple Buddies", many_form(&mut view, rows, zone, errors))
        }
        Some("import") => ("Import Buddies", import_form(&mut view, errors)),
        _ => match buddies.iter().find(|buddy| buddy.id == ui::text(&screen, "id")) {
            Some(buddy) => ("Edit Buddy", person_form(&mut view, Some(buddy), zone, errors)),
            None => ("Add Buddy", person_form(&mut view, None, zone, errors)),
        },
    };
    let back = view.callback("list", Value::Null);
    let root = ui::node("Form", json!({"actionIds": actions, "backActionId": back}), fields);
    view.finish(state, title, root)
}

async fn show(ctx: &ExtensionContext, state: &mut Value, errors: Errors) -> Value {
    match kit::load::<Buddy>(ctx, STORE, KEY).await {
        Err(error) => kit::problem(View::default(), state, "Your buddies could not be loaded", &error, false),
        Ok(buddies) if state["screen"].is_object() => form(state, &buddies, Now::read(), &errors),
        Ok(buddies) => list(&buddies, Now::read(), state),
    }
}

/// Back to the list after a change, with a short confirmation.
async fn done(ctx: &ExtensionContext, state: &mut Value, text: &str) -> CoreResult {
    state["screen"] = Value::Null;
    Ok(kit::notice(show(ctx, state, Errors::new()).await, text, true))
}

async fn edit<F>(ctx: &ExtensionContext, change: F) -> Result<(), String>
where
    F: FnOnce(&mut Vec<Buddy>) -> Result<(), String> + Send + 'static,
{
    kit::edit(ctx, STORE, KEY, change).await
}

fn check_size(list: &[Buddy]) -> Result<(), String> {
    if list.len() > MAX_BUDDIES {
        return Err(format!("The list can hold {MAX_BUDDIES} people"));
    }
    Ok(())
}

/// Adds everyone who is not in the list yet and says how many that were.
async fn add_all(ctx: &ExtensionContext, state: &mut Value, fresh: Vec<Buddy>) -> CoreResult {
    let before = kit::load::<Buddy>(ctx, STORE, KEY).await?.len();
    let total = fresh.len();
    edit(ctx, move |list| {
        for buddy in fresh {
            if !list.iter().any(|old| old.same_as(&buddy)) {
                list.push(buddy);
            }
        }
        check_size(list)
    })
    .await?;
    let added = kit::load::<Buddy>(ctx, STORE, KEY).await?.len().saturating_sub(before);
    let mut text = format!("Added {added} {}", if added == 1 { "buddy" } else { "buddies" });
    if added < total {
        text.push_str(&format!(", skipped {} already in your list", total - added));
    }
    done(ctx, state, &text).await
}

async fn save_one(ctx: &ExtensionContext, payload: &Value, state: &mut Value, id: Option<String>) -> CoreResult {
    let name = kit::typed(payload, "name");
    let mut errors = Errors::new();
    if name.is_empty() {
        errors.insert("name".into(), "Enter a name".into());
    }
    let zone = find_zone(&kit::typed(payload, "timezone")).map_err(|error| errors.insert("timezone".into(), error));
    let (Ok(zone), true) = (zone, errors.is_empty()) else {
        return Ok(show(ctx, state, errors).await);
    };
    let fresh = Buddy::new(&name, zone, &kit::typed(payload, "twitter_handle"));
    let text = if id.is_some() { "Buddy updated" } else { "Buddy added" };
    edit(ctx, move |list| {
        match id {
            Some(id) => {
                let old = list.iter_mut().find(|b| b.id == id).ok_or("That buddy was already deleted")?;
                *old = Buddy { id, rest: std::mem::take(&mut old.rest), ..fresh };
            }
            None => list.push(fresh),
        }
        check_size(list)
    })
    .await?;
    done(ctx, state, text).await
}

async fn save_many(ctx: &ExtensionContext, payload: &Value, state: &mut Value, rows: u64) -> CoreResult {
    let (mut fresh, mut errors) = (vec![], Errors::new());
    for i in 0..rows.min(MAX_FORM_ROWS) {
        let name = kit::typed(payload, &format!("name_{i}"));
        if name.is_empty() {
            continue;
        }
        match find_zone(&kit::typed(payload, &format!("tz_{i}"))) {
            Ok(zone) => fresh.push(Buddy::new(&name, zone, &kit::typed(payload, &format!("handle_{i}")))),
            Err(error) => {
                errors.insert(format!("tz_{i}"), error);
            }
        }
    }
    if fresh.is_empty() && errors.is_empty() {
        errors.insert("name_0".into(), "Enter at least one name".into());
    }
    if errors.is_empty() {
        add_all(ctx, state, fresh).await
    } else {
        Ok(show(ctx, state, errors).await)
    }
}

async fn delete(ctx: &ExtensionContext, state: &mut Value, id: String) -> CoreResult {
    let buddies = kit::load::<Buddy>(ctx, STORE, KEY).await?;
    if let Some(buddy) = buddies.iter().find(|buddy| buddy.id == id) {
        let question = format!("Delete {}?", ui::clean_line(&buddy.name, 100));
        if !kit::confirm(ctx, &question, "This cannot be undone.", "Delete").await? {
            return Ok(sdk::unchanged());
        }
    }
    edit(ctx, move |list| {
        list.retain(|buddy| buddy.id != id);
        Ok(())
    })
    .await?;
    done(ctx, state, "Buddy deleted").await
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let id = data.as_str().map(str::to_owned);
    match verb.as_str() {
        "add" => state["screen"] = json!({"form": "one"}),
        "edit" => state["screen"] = json!({"form": "one", "id": id}),
        "many" => state["screen"] = json!({"form": "many", "rows": 3}),
        "rows" => state["screen"] = json!({"form": "many", "rows": data}),
        "import" => state["screen"] = json!({"form": "import"}),
        "list" => state["screen"] = Value::Null,
        "save" => return save_one(ctx, payload, state, id).await,
        "save-many" => return save_many(ctx, payload, state, data.as_u64().unwrap_or(0)).await,
        "save-import" => {
            return match parse_list(ui::text(&payload["formValues"], "list")) {
                Ok(fresh) => add_all(ctx, state, fresh).await,
                Err(error) => Ok(show(ctx, state, Errors::from([("list".to_owned(), error)])).await),
            }
        }
        "copy-all" => {
            let text = format_list(&kit::load::<Buddy>(ctx, STORE, KEY).await?);
            return ui::copy_text(ctx, &text, "Copied your buddies").await;
        }
        "shift" => {
            let step = data.as_i64().unwrap_or(0);
            let shift = state["shift"].as_i64().unwrap_or(0) + step;
            state["shift"] = json!(if step == 0 { 0 } else { shift.clamp(-168, 168) });
        }
        "sort" => {
            let utc = Now::read().utc;
            edit(ctx, move |list| {
                sort(list, &id.unwrap_or_default(), utc);
                Ok(())
            })
            .await?;
        }
        "up" | "down" => {
            let up = verb == "up";
            edit(ctx, move |list| {
                let index = list.iter().position(|buddy| Some(&buddy.id) == id.as_ref());
                kit::shift(list, index, up);
                Ok(())
            })
            .await?;
        }
        "delete" => return delete(ctx, state, id.unwrap_or_default()).await,
        _ => {}
    }
    Ok(show(ctx, state, Errors::new()).await)
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => Ok(show(ctx, state, Errors::new()).await),
        "extension:invoke-action" => act(ctx, payload, state).await,
        // The times change once a minute; a form is never redrawn under the user's hands.
        "extension:refresh-session" if state["screen"].is_null() && state["minute"] != Now::read().minute() => {
            Ok(show(ctx, state, Errors::new()).await)
        }
        _ => Ok(sdk::unchanged()),
    }
}

pub async fn menu(ctx: &ExtensionContext) -> Menu {
    let mut menu = Menu::new("Your buddies");
    let now = Now::read();
    match kit::load::<Buddy>(ctx, STORE, KEY).await {
        Err(_) => menu.label("Your buddies could not be loaded"),
        Ok(buddies) => {
            if buddies.is_empty() {
                menu.label("No buddies yet");
            }
            for buddy in buddies.iter().take(MAX_ROWS) {
                let time = buddy.zone().map_or("?".into(), |zone| {
                    clock::show_with_day(now.utc.with_timezone(&zone), now.today(), false)
                });
                menu.command(&format!("{}   {time}", ui::clean_line(&buddy.name, 120)), "timezone-buddy");
            }
        }
    }
    menu.separator();
    menu.command("Open Timezone Buddy", "timezone-buddy");
    menu
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::tests::now;

    fn zone(name: &str) -> Tz {
        name.parse().unwrap()
    }

    fn time(zone_name: &str, now: Now) -> String {
        clock::show_with_day(now.utc.with_timezone(&zone(zone_name)), now.today(), false)
    }

    #[test]
    fn differences_include_half_and_quarter_hours() {
        let berlin = now("2026-01-15T12:00:00Z", "Europe/Berlin");
        assert_eq!(difference(zone("Asia/Kolkata"), berlin), "4 h 30 min ahead");
        assert_eq!(difference(zone("Asia/Kathmandu"), berlin), "4 h 45 min ahead");
        assert_eq!(difference(zone("America/St_Johns"), berlin), "4 h 30 min behind");
        assert_eq!(difference(zone("Europe/Paris"), berlin), "same time as you");
    }

    #[test]
    fn differences_follow_each_zones_own_daylight_saving() {
        // The United States moves its clocks three weeks before Europe does.
        let london = |utc| now(utc, "Europe/London");
        let new_york = zone("America/New_York");
        assert_eq!(difference(new_york, london("2026-03-08T06:59:00Z")), "5 h behind");
        assert_eq!(difference(new_york, london("2026-03-08T07:00:00Z")), "4 h behind");
        assert_eq!(difference(new_york, london("2026-03-29T01:00:00Z")), "5 h behind");
        // Moving one hour ahead crosses the skipped hour in March.
        let march = london("2026-03-08T06:30:00Z");
        assert_eq!(time("America/New_York", march), "01:30");
        assert_eq!(time("America/New_York", shifted(march, 1)), "03:30");
        // In November the hour from one to two happens twice.
        let november = london("2026-11-01T05:30:00Z");
        assert_eq!(time("America/New_York", november), "01:30");
        assert_eq!(time("America/New_York", shifted(november, 1)), "01:30");
    }

    #[test]
    fn the_weekday_appears_across_the_date_line() {
        let honolulu = now("2026-12-31T22:30:00Z", "Pacific/Honolulu");
        assert_eq!(time("Pacific/Kiritimati", honolulu), "12:30 Fri");
        assert_eq!(difference(zone("Pacific/Kiritimati"), honolulu), "24 h ahead");
        assert_eq!(time("Pacific/Honolulu", honolulu), "12:30");
        let auckland = now("2026-07-01T10:30:00Z", "Pacific/Auckland");
        assert_eq!(time("Pacific/Pago_Pago", auckland), "23:30 Tue");
    }

    #[test]
    fn zones_are_found_by_name_or_city() {
        assert_eq!(find_zone(" america/new york ").unwrap().name(), "America/New_York");
        assert_eq!(find_zone("New York").unwrap().name(), "America/New_York");
        assert_eq!(find_zone("UTC").unwrap().name(), "UTC");
        assert!(find_zone("Buenos Aires").unwrap().name().ends_with("Buenos_Aires"));
        assert!(find_zone("Lond").unwrap_err().contains("Europe/London"));
        assert!(find_zone("Алматы").unwrap_err().contains("Unknown time zone"));
        assert!(find_zone("  ").is_err());
        assert!(find_zone(&"x".repeat(100_000)).unwrap_err().len() < 200);
    }

    #[test]
    fn lists_survive_copy_and_import() {
        let text = "# team\nАйгерим 😀, asia/almaty\n\n\"Lee, \"\"Sam\"\"\", London, @samlee\nBo\tAsia/Tokyo\tbo\r\n";
        let buddies = parse_list(text).unwrap();
        let summary = |list: &[Buddy]| -> Vec<[String; 3]> {
            list.iter().map(|b| [b.name.clone(), b.tz.clone(), b.twitter_handle.clone()]).collect()
        };
        assert_eq!(
            summary(&buddies),
            [
                ["Айгерим 😀", "Asia/Almaty", ""],
                ["Lee, \"Sam\"", "Europe/London", "samlee"],
                ["Bo", "Asia/Tokyo", "bo"],
            ]
        );
        assert_eq!(summary(&parse_list(&format_list(&buddies)).unwrap()), summary(&buddies));
    }

    #[test]
    fn import_reports_each_bad_line() {
        let error = parse_list("Ann, Mars/Base\n, Europe/London\nBen, Europe/Paris").unwrap_err();
        assert!(error.contains("Line 1: Unknown time zone \"Mars/Base\""), "{error}");
        assert!(error.contains("Line 2: the name is missing"), "{error}");
        assert!(!error.contains("Line 3"), "{error}");
        assert!(parse_list("\n# nobody\n").unwrap_err().contains("at least one"));
        assert!(parse_list("\"never closed").is_err());
    }

    #[test]
    fn sorting_uses_the_offset_of_the_day() {
        // Santiago is ahead of New York in January and level with it in July.
        let mut list = vec![
            Buddy::new("ann", zone("America/Santiago"), ""),
            Buddy::new("Bob", zone("America/New_York"), ""),
            Buddy::new("cat", zone("America/Caracas"), ""),
        ];
        let mut sorted = |mode: &str, utc: &str| {
            sort(&mut list, mode, now(utc, "UTC").utc);
            list.iter().map(|b| b.name.clone()).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(sorted("time", "2026-01-01T00:00:00Z"), "Bob cat ann");
        assert_eq!(sorted("time", "2026-07-01T00:00:00Z"), "ann Bob cat");
        assert_eq!(sorted("name", "2026-01-01T00:00:00Z"), "ann Bob cat");
        assert_eq!(sorted("timezone", "2026-01-01T00:00:00Z"), "cat Bob ann");
    }

    #[test]
    fn a_saved_unknown_zone_is_shown_not_fatal() {
        let buddy: Buddy = serde_json::from_value(json!({"id": "1", "name": "Al", "tz": "Mars/Base"})).unwrap();
        let item = row(&buddy, now("2026-01-01T00:00:00Z", "UTC"), vec![]);
        assert!(ui::text(&item["props"], "subtitle").contains("unknown time zone"));
    }
}
