//! Deliveries by UPS, FedEx and USPS: the list, the archive, forms and the menu bar item.
mod parcels;
mod remote;

use crate::{
    kit::{self, text, After, App, Fault, Page, Row, View},
    tray::{self, Menu, Wish},
    when,
};
use chrono::{Local, Utc};
use parcels::{Delivery, Draft, Entry, Package, CARRIERS, FILE};
use remote::Access;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

struct Tracker {
    command: String,
    access: Access,
    minutes: i64,
}

fn minutes(preferences: &Value) -> i64 {
    text(preferences, "refreshInterval").trim().parse().ok().filter(|minutes| (1..=1440).contains(minutes)).unwrap_or(30)
}

fn icon(packages: &[Package]) -> Value {
    if packages.is_empty() {
        kit::glyph("raycast-warning", "orange")
    } else if parcels::all_delivered(packages) {
        kit::glyph("raycast-checkmark", "green")
    } else if packages.iter().any(|package| package.delivered) {
        kit::glyph("◑", "#3E8EF7")
    } else {
        kit::glyph("○", "secondarytext")
    }
}

fn carrier_tag(delivery: &Delivery) -> Value {
    kit::tag(delivery.carrier_name(), parcels::carrier(&delivery.carrier).map_or("secondarytext", |carrier| carrier.color))
}

fn list_screen() -> Value {
    json!({"view": "list", "carrier": "all"})
}

/// Actions that every row and the details have.
fn page_actions(view: &mut View, delivery: &Delivery) -> Vec<String> {
    let mut ids = vec![];
    if let Some(page) = delivery.page() {
        ids.push(view.action("Open in Browser", "open", page));
        kit::key(view, &["cmd"], "o");
    }
    ids.push(kit::copy(view, "Copy Tracking Number", &delivery.number, "Copied the tracking number"));
    kit::key(view, &["cmd", "shift"], "c");
    ids
}

fn details_action(view: &mut View, delivery: &Delivery) -> String {
    view.action("Show Details", "push", json!({"view": "details", "id": delivery.id}))
}

impl Tracker {
    fn row(&self, view: &mut View, entry: &Entry, common: &[String]) -> Value {
        let Entry { delivery, packages } = entry;
        let mut actions = vec![details_action(view, delivery)];
        actions.extend(page_actions(view, delivery));
        actions.push(view.action("Edit Delivery", "push", json!({"view": "form", "id": delivery.id})));
        kit::key(view, &["cmd"], "e");
        if !self.access.remote(&delivery.carrier) {
            let title = if delivery.marked { "Manually Mark as Undelivered" } else { "Manually Mark as Delivered" };
            actions.push(view.action(title, "mark", json!({"id": delivery.id, "delivered": !delivery.marked})));
            kit::key(view, &["cmd"], "d");
        }
        actions.push(view.action("Archive Delivery", "archive", json!(delivery.id)));
        kit::key(view, &["cmd", "shift"], "a");
        actions.push(kit::danger(view, "Delete Delivery", "delete", json!(delivery.id)));
        kit::key(view, &["ctrl"], "x");
        actions.extend_from_slice(common);
        let mut accessories = vec![];
        if !delivery.notes.is_empty() {
            accessories.push(kit::note(kit::clip(&delivery.notes, 30)));
        }
        let (status, color) = parcels::status(packages, Utc::now());
        accessories.extend([kit::tag(status, color), carrier_tag(delivery)]);
        Row { id: &delivery.id, title: &delivery.name, subtitle: &delivery.number, icon: icon(packages), accessories, keywords: vec![delivery.number.clone()], actions }.build()
    }

    fn draw_list(&self, screen: &Value, view: &mut View) -> Page {
        let book = &screen["book"];
        let now = Utc::now();
        let all = parcels::deliveries(book, false);
        let add = view.action("Track New Delivery", "push", json!({"view": "form"}));
        kit::key(view, &["cmd"], "n");
        let just = when::moment(text(book, "lastRefresh")).is_some_and(|last| (0..=120).contains(&now.signed_duration_since(last).num_seconds()));
        let again = view.action(if just { "Refresh All (Just Checked!)" } else { "Refresh All" }, "renew", Value::Null);
        kit::key(view, &["cmd"], "r");
        let mut common = vec![add.clone(), again.clone()];
        if all.iter().any(|delivery| parcels::all_delivered(&parcels::packages(book, &delivery.id))) {
            common.push(kit::danger(view, "Delete All Delivered Deliveries", "delete-delivered", Value::Null));
            kit::key(view, &["ctrl", "shift"], "x");
        }
        let chosen = text(screen, "carrier");
        let shown: Vec<Delivery> = all.iter().filter(|delivery| chosen == "all" || delivery.carrier == chosen).cloned().collect();
        let mut sections = vec![];
        if let Some(problem) = screen["problem"].as_str() {
            let settings = view.action("Open Settings", "settings", Value::Null);
            let row = Row { id: "problem", title: problem, icon: kit::glyph("raycast-warning", "orange"), actions: vec![again, settings], ..Row::default() };
            sections.push(ui::section("Not Up to Date", vec![row.build()]));
        }
        if shown.is_empty() {
            let (title, hint) = if all.is_empty() {
                ("No Deliveries", "Track a new delivery. With your UPS or FedEx keys in the settings its date comes from the carrier, otherwise you set it by hand.")
            } else {
                ("No Matching Deliveries", "Choose another carrier in the menu beside the search field.")
            };
            sections = vec![ui::empty("List.EmptyView", title, hint, &[add])];
        }
        let groups = parcels::groups(book, shown, now);
        for (title, entries) in [("Arriving Today", groups.today), ("In Transit", groups.transit), ("Delivered", groups.delivered), ("Unknown Status", groups.unknown)] {
            if !entries.is_empty() {
                let rows = entries.iter().map(|entry| self.row(view, entry, &common)).collect();
                let mut section = ui::section(title, rows);
                section["props"]["subtitle"] = json!(kit::count(entries.len(), "package"));
                sections.push(section);
            }
        }
        let options = std::iter::once(("all", "All Carriers")).chain(CARRIERS.iter().map(|carrier| (carrier.id, carrier.name)));
        let menu = view.dropdown("Filter by Carrier", chosen, "filter", options);
        let mut root = kit::list(sections, json!({"searchBarPlaceholder": "Search deliveries by name or tracking number…"}));
        root["props"]["searchBarAccessory"] = menu;
        Page::new("Track Deliveries", root)
    }

    fn draw_archive(&self, screen: &Value, view: &mut View) -> Page {
        let book = &screen["book"];
        let mut rows: Vec<Value> = parcels::deliveries(book, true)
            .iter()
            .map(|delivery| {
                let packages = parcels::packages(book, &delivery.id);
                let mut actions = vec![details_action(view, delivery), view.action("Unarchive Delivery", "unarchive", json!(delivery.id))];
                kit::key(view, &["cmd", "shift"], "a");
                actions.extend(page_actions(view, delivery));
                let since = delivery.archived.as_deref().and_then(when::day).map(|day| format!("Archived {}", when::short(day)));
                let (status, color) = parcels::status(&packages, Utc::now());
                let accessories = vec![kit::note(since.unwrap_or_default()), kit::tag(status, color), carrier_tag(delivery)];
                Row { id: &delivery.id, title: &delivery.name, subtitle: &delivery.number, icon: icon(&packages), accessories, keywords: vec![delivery.number.clone()], actions }.build()
            })
            .collect();
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No Archived Deliveries", "Deliveries you archive appear here.", &[]));
        }
        Page::new("Archived Deliveries", kit::list(rows, json!({"searchBarPlaceholder": "Search archived deliveries…"})))
    }

    fn draw_details(&self, delivery: &Delivery, packages: &[Package], view: &mut View) -> Page {
        let now = Utc::now();
        let date = |package: Option<chrono::DateTime<Utc>>| package.map_or("Unknown".into(), |due| when::short(due.with_timezone(&Local).date_naive()));
        let mut markdown = format!("# {}\n\n", ui::escape_markdown(&delivery.name));
        for line in delivery.notes.lines() {
            markdown.push_str(&format!("> {}\n>\n", ui::escape_markdown(line)));
        }
        if packages.is_empty() {
            markdown.push_str("\nNothing is known about the packages yet.");
        }
        for (index, package) in packages.iter().enumerate().take(200) {
            let state = if package.delivered { "Delivered." } else { "Not delivered." };
            markdown.push_str(&format!("\n## Package {}\n\n{state}\n\nDelivery date: {}\n", index + 1, date(package.due)));
        }
        let facts = [
            ("Carrier", delivery.carrier_name().to_owned()),
            ("Tracking Number", delivery.number.clone()),
            ("", String::new()),
            ("Status", parcels::status(packages, now).0),
            ("Delivery Date", date(parcels::closest(packages, now))),
            ("Number of Packages", packages.len().to_string()),
        ];
        let actions = page_actions(view, delivery);
        Page::new(&*delivery.name, kit::detail(&markdown, &facts, actions))
    }

    fn draw_form(&self, screen: &Value, view: &mut View) -> Page {
        let old = parcels::delivery(&screen["book"], text(screen, "id"));
        let of = |read: fn(&Delivery) -> &String| json!(old.as_ref().map(read));
        let carrier = self.form_carrier(screen, old.as_ref());
        let options: Vec<Value> = CARRIERS.iter().map(|carrier| json!([carrier.id, carrier.name])).collect();
        let mut fields = vec![
            kit::field("TextField", "name", "Name", screen, of(|d| &d.name), json!({"placeholder": "Name for the delivery", "required": true})),
            kit::field("Dropdown", "carrier", "Carrier", screen, json!(carrier), json!({"options": options, "value": carrier, "actionId": kit::live(view, "carrier")})),
            kit::field("TextField", "trackingNumber", "Tracking Number", screen, of(|d| &d.number), json!({"placeholder": "Tracking number from the carrier", "required": true})),
        ];
        if !self.access.remote(&carrier) {
            let date = old.as_ref().and_then(|delivery| delivery.date).map(|date| date.to_string());
            fields.push(kit::field("DatePicker", "manualDeliveryDate", "Manual Delivery Date", screen, json!(date), json!({"placeholder": "2026-03-05", "type": "date"})));
            let why = if carrier == "usps" { "USPS deliveries are not looked up." } else { "Without keys in the settings this carrier is not asked." };
            fields.push(kit::describe("", &format!("{why} Set the date yourself.")));
        }
        fields.push(kit::field("TextArea", "notes", "Notes", screen, of(|d| &d.notes), json!({"placeholder": "Optional notes about this delivery"})));
        let save = view.submit(if old.is_some() { "Save Delivery" } else { "Track Delivery" }, "save", Value::Null);
        Page::new(if old.is_some() { "Edit Delivery" } else { "Track New Delivery" }, kit::form(fields, vec![save]))
    }

    fn form_carrier(&self, screen: &Value, old: Option<&Delivery>) -> String {
        let chosen = screen["values"]["carrier"].as_str().or(old.map(|delivery| delivery.carrier.as_str())).unwrap_or_default();
        parcels::carrier(chosen).unwrap_or(&CARRIERS[0]).id.to_owned()
    }

    async fn save(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let id = screen["id"].as_str().map(str::to_owned);
        let carrier = Some(text(form, "carrier")).filter(|id| parcels::carrier(id).is_some()).map(str::to_owned);
        let carrier = carrier.unwrap_or_else(|| self.form_carrier(screen, None));
        let raw = text(form, "manualDeliveryDate").trim();
        let date = when::day(raw);
        let draft = Draft {
            name: ui::clean_line(text(form, "name"), 300),
            number: ui::clean_line(text(form, "trackingNumber"), 200),
            // A date that the form does not show stays as it is.
            date: (!self.access.remote(&carrier)).then_some(date),
            notes: ui::bounded(text(form, "notes"), 4000).trim().to_owned(),
            carrier,
        };
        let mut errors = vec![];
        if draft.name.is_empty() {
            errors.push(("name", "Enter a name".to_owned()));
        }
        if draft.number.is_empty() {
            errors.push(("trackingNumber", "Enter the tracking number".to_owned()));
        }
        if draft.date == Some(None) && !raw.is_empty() {
            errors.push(("manualDeliveryDate", "Enter a day, for example 2026-03-05".to_owned()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        let (name, added) = (draft.name.clone(), id.is_none());
        // Checked in the same step as the change, so two forms cannot add one number twice.
        let twin = FILE
            .change(ctx, move |book| {
                let twin = parcels::twin(book, &draft, id.as_deref());
                if twin.is_none() {
                    parcels::save(book, id.as_deref(), &draft)?;
                }
                Ok(twin)
            })
            .await?;
        if let Some(twin) = twin {
            return Err(kit::invalid(screen, payload, &[("trackingNumber", format!("This number is already tracked with {twin}"))]));
        }
        tray::wake();
        let title = if added { "New Delivery Added" } else { "Delivery Modified" };
        if screen["first"] == true {
            // The command that only adds a delivery goes on to the list.
            *screen = list_screen();
            return Ok(After::Changed(title.into(), name, true));
        }
        Ok(After::Done(title.into(), name))
    }

    /// Changes one delivery and says so with its name.
    async fn change(&self, ctx: &ExtensionContext, id: &str, title: &str, work: impl FnOnce(&mut Value) + Send + 'static, forget: bool) -> Result<After, Fault> {
        let id = id.to_owned();
        let name = FILE
            .change(ctx, move |book| {
                let name = parcels::update(book, &id, |delivery| {
                    work(delivery);
                    text(delivery, "name").to_owned()
                })?;
                if forget {
                    parcels::forget(book, &id);
                }
                Ok(name)
            })
            .await?;
        tray::wake();
        Ok(After::Changed(title.into(), kit::clip(&name, 200), true))
    }

    async fn delete(&self, ctx: &ExtensionContext, title: &str, question: &str, ids: Vec<String>) -> Result<After, Fault> {
        if !kit::confirm(ctx, title, &format!("{question} This cannot be undone."), "Delete").await? {
            return Ok(After::Stay);
        }
        let gone = FILE.change(ctx, move |book| parcels::delete(book, &ids)).await?;
        tray::wake();
        Ok(After::Changed(if gone == 1 { "1 Delivery Deleted".into() } else { format!("{gone} Deliveries Deleted") }, String::new(), true))
    }
}

impl App for Tracker {
    fn home(&self) -> Value {
        match self.command.as_str() {
            "track-new-delivery" => json!({"view": "form", "first": true}),
            "view-archived" => json!({"view": "archive"}),
            _ => list_screen(),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["view"] == "list" {
            let all = screen["renew"].take() == true;
            let troubles = remote::refresh(ctx, &self.access, self.minutes, all).await?;
            kit::set(screen, "problem", json!(remote::summary(&troubles)));
            tray::wake();
        }
        let book = FILE.read(ctx).await?;
        if screen["id"].as_str().is_some_and(|id| parcels::delivery(&book, id).is_none()) {
            return Err(Fault::titled("Delivery Not Found", "This delivery was deleted in the meantime."));
        }
        kit::set(screen, "book", book);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "view") {
            "archive" => self.draw_archive(screen, view),
            "form" => self.draw_form(screen, view),
            "details" => match parcels::delivery(&screen["book"], text(screen, "id")) {
                Some(delivery) => self.draw_details(&delivery, &parcels::packages(&screen["book"], &delivery.id), view),
                None => Page::new("Delivery", kit::detail("", &[], vec![])),
            },
            _ => self.draw_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let id = data.as_str().or(data["id"].as_str()).unwrap_or_default().to_owned();
        let value = &payload["formValues"]["value"];
        match verb {
            "filter" => {
                let known = value.as_str().and_then(parcels::carrier).map_or("all", |carrier| carrier.id);
                kit::set(screen, "carrier", json!(known));
                Ok(After::Redraw)
            }
            "carrier" => {
                kit::choose(screen, "carrier", value.clone());
                Ok(After::Redraw)
            }
            "renew" => {
                kit::set(screen, "renew", json!(true));
                Ok(After::Reload)
            }
            "save" => self.save(ctx, payload, screen).await,
            "mark" => {
                let delivered = data["delivered"] == true;
                let title = if delivered { "Manually Marked as Delivered" } else { "Manually Marked as Undelivered" };
                self.change(ctx, &id, title, move |delivery| kit::set(delivery, "manualMarkedAsDelivered", json!(delivered)), true).await
            }
            "archive" => {
                let archive = |delivery: &mut Value| {
                    kit::set(delivery, "archived", json!(true));
                    kit::set(delivery, "archivedAt", json!(when::iso(Utc::now())));
                };
                self.change(ctx, &id, "Delivery Archived", archive, false).await
            }
            "unarchive" => {
                let unarchive = |delivery: &mut Value| {
                    if let Some(delivery) = delivery.as_object_mut() {
                        delivery.remove("archived");
                        delivery.remove("archivedAt");
                    }
                };
                self.change(ctx, &id, "Delivery Unarchived", unarchive, false).await
            }
            "delete" => {
                let name = parcels::delivery(&screen["book"], &id).map(|delivery| delivery.name).unwrap_or_default();
                self.delete(ctx, "Delete Delivery", &format!("Delete \"{}\"?", kit::clip(&name, 200)), vec![id]).await
            }
            "delete-delivered" => {
                let book = &screen["book"];
                let ids: Vec<String> = parcels::deliveries(book, false).into_iter().filter(|delivery| parcels::all_delivered(&parcels::packages(book, &delivery.id))).map(|delivery| delivery.id).collect();
                let what = if ids.len() == 1 { "1 delivered delivery".into() } else { format!("{} delivered deliveries", ids.len()) };
                self.delete(ctx, "Delete All Delivered Deliveries", &format!("Delete {what}?"), ids).await
            }
            _ => Ok(After::Redraw),
        }
    }
}

/// How many deliveries are on their way, with the next ones.
pub struct Overview;

impl tray::Source for Overview {
    const KEY: &'static str = "menu-bar";
    const NAME: &'static str = "Delivery Tracker";
    /// Carriers are asked only as often as the preference allows.
    const EVERY: Duration = Duration::from_secs(300);

    async fn build(ctx: &ExtensionContext, wish: &Wish) -> Result<Option<Menu>, String> {
        let troubles = remote::refresh(ctx, &Access::new(&wish.access), minutes(&wish.preferences), false).await?;
        let book = FILE.read(ctx).await?;
        let mut menu = Menu::named(Self::NAME);
        let active = parcels::deliveries(&book, false);
        let total = active.len();
        let now = Utc::now();
        let groups = parcels::groups(&book, active, now);
        let coming = groups.today.len() + groups.transit.len();
        if coming > 0 {
            menu.title = coming.to_string();
        }
        if let Some(problem) = remote::summary(&troubles) {
            menu.label(&problem);
        }
        if total == 0 {
            menu.command("No Active Deliveries", "track-new-delivery");
        }
        let parts = [
            ("Arriving Today", &groups.today, 10, (|entry, _| entry.delivery.carrier_name().to_owned()) as fn(&Entry, chrono::DateTime<Utc>) -> String),
            ("In Transit", &groups.transit, 5, |entry, now| parcels::status(&entry.packages, now).0),
            ("Recently Delivered", &groups.delivered, 3, |entry, _| entry.delivery.carrier_name().to_owned()),
        ];
        let mut shown = 0;
        for (title, entries, most, about) in parts {
            if entries.is_empty() {
                continue;
            }
            menu.label(title);
            for entry in entries.iter().take(most) {
                shown += 1;
                menu.command(&format!("{} — {}", kit::clip(&entry.delivery.name, 60), about(entry, now)), "track-deliveries");
            }
        }
        if total > shown {
            menu.command("View All Deliveries…", "track-deliveries");
        }
        menu.separator();
        menu.command("Track New Delivery", "track-new-delivery");
        menu.command("Open Delivery Tracker", "track-deliveries");
        Ok(Some(menu))
    }

    async fn clicked(_ctx: &ExtensionContext, _wish: &Wish, _data: &Value) -> Result<(), String> {
        Ok(())
    }

    async fn renew(ctx: &ExtensionContext, wish: &Wish) -> Result<(), String> {
        remote::refresh(ctx, &Access::new(&wish.access), minutes(&wish.preferences), true).await?;
        Ok(())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let app = Tracker { command: command.into(), access: Access::new(preferences), minutes: minutes(preferences) };
    if op == "extension:run-command" {
        let wish = Wish { access: app.access.json(), preferences: json!({"refreshInterval": text(preferences, "refreshInterval")}) };
        if command == "menu-bar" {
            return tray::enable::<Overview>(ctx, wish).await;
        }
        tray::follow(ctx, wish).await?;
    } else if command == "menu-bar" {
        return Ok(sdk::unchanged());
    }
    kit::serve(&app, ctx, op, payload, state).await
}
