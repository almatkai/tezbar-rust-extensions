//! One Tab Group, today called Tab Deck: the sessions of tabs that its browser extension synced.
//!
//! Only reads. The service that the original asked moved with the extension to a new name; the old
//! address belongs to somebody else now, so the licence key must never be sent there.
use crate::kit::{self, text, App, After, Fault, Page, Row, View};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SERVICE: &str = "https://tabdeck.so/api/sdb";
const STORE: &str = "view";
const MENU: [(&str, &str); 2] = [("sessions", "Sessions"), ("favorites", "Favorites")];

struct Tabs {
    key: String,
}

fn ago(created: &Value) -> String {
    let millis = created.as_i64().or_else(|| created.as_str()?.trim().parse().ok());
    let Some(at) = millis.and_then(DateTime::<Utc>::from_timestamp_millis) else { return String::new() };
    let minutes = Utc::now().signed_duration_since(at).num_minutes();
    let (count, unit) = match minutes {
        ..1 => return "Created just now".into(),
        1..60 => (minutes, "minute"),
        60..1440 => (minutes / 60, "hour"),
        1440..43_200 => (minutes / 1440, "day"),
        43_200..525_600 => (minutes / 43_200, "month"),
        _ => (minutes / 525_600, "year"),
    };
    format!("Created {count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

/// The colors that browsers offer for tab groups.
fn tint(color: &str) -> &'static str {
    match color {
        "blue" => "#4a8df8",
        "red" => "#e5534b",
        "yellow" => "#e0a800",
        "green" => "#2fa35a",
        "pink" => "#dd4fa3",
        "purple" => "#a05cf0",
        "cyan" => "#1fa9c4",
        "orange" => "#f0883a",
        _ => "#8a8f98",
    }
}

fn tab(raw: &Value) -> Value {
    json!({"title": ui::clean_line(text(raw, "title"), 300), "url": ui::clean_line(text(raw, "url"), 4000)})
}

/// One session, cut down to what is shown. Entries that are no tabs are left out.
fn session(raw: &Value) -> Option<Value> {
    let tree: Vec<Value> = kit::array(&raw["tabTree"])
        .iter()
        .filter(|entry| entry.is_object())
        .map(|entry| {
            let mut kept = tab(entry);
            if let Some(children) = entry["children"].as_array().filter(|c| !c.is_empty()) {
                kept["color"] = json!(text(entry, "color"));
                kept["tabs"] = children.iter().filter(|c| c.is_object()).map(tab).collect();
            }
            kept
        })
        .collect();
    raw.is_object().then(|| {
        json!({"title": ui::clean_line(text(raw, "title"), 300), "created": raw["created_at"], "starred": raw["starred"] == true, "tree": tree})
    })
}

/// How many tabs and groups a session has.
fn size(tree: &[Value]) -> (usize, usize) {
    let groups = tree.iter().filter_map(|entry| entry["tabs"].as_array());
    let (inside, count) = groups.fold((0, 0), |(tabs, groups), group| (tabs + group.len(), groups + 1));
    (tree.len() - count + inside, count)
}

fn plain(entry: &Value, id: &str, view: &mut View) -> Value {
    let (title, url) = (text(entry, "title"), text(entry, "url"));
    let mut ids = vec![];
    kit::link(view, &mut ids, "Open in Browser", url);
    if !url.is_empty() {
        ids.push(kit::copy(view, "Copy Link", url, "Link copied"));
        kit::key(view, &["cmd"], ".");
    }
    let title = if title.is_empty() { url } else { title };
    Row { id, title, icon: kit::icon("raycast-link", "secondary-text"), actions: ids, ..Row::default() }.build()
}

impl Tabs {
    async fn ask(&self, path: &str, name: &str, value: &str) -> Result<Value, Fault> {
        let url = kit::address(&format!("{SERVICE}/{path}"), &[(name, value)]);
        kit::judge(kit::read(|| Request::get(&url).limit(16 * 1024 * 1024)).await?, "Tab Deck")
    }

    async fn sessions(&self) -> Result<Vec<Value>, Fault> {
        if self.key.is_empty() {
            return Err(Fault::setup("License Key Needed", "Enter the Pro or Lifetime key of One Tab Group (now Tab Deck) in the extension settings.", Some(("Open Tab Deck", "https://tabdeck.so"))));
        }
        let license = self.ask("license/fetchByKey", "key", &self.key).await?;
        let account = kit::id(&license["data"]["account_id"]);
        if account.is_empty() {
            return Err(Fault::setup("License Not Found", "Tab Deck knows no account for this license key. Check it in the extension settings.", Some(("Open Tab Deck", "https://tabdeck.so"))));
        }
        match self.ask("session/fetchByAccountId", "accountId", &account).await? {
            Value::Array(rows) => Ok(rows.iter().take(2000).filter_map(session).collect()),
            _ => Err(Fault::titled("Unreadable Answer", "Tab Deck sent no list of sessions. Try again later.")),
        }
    }
}

impl App for Tabs {
    fn home(&self, _payload: &Value) -> Value {
        kit::listing("sessions", json!({}))
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "sessions" {
            // A lost choice is no reason to show nothing.
            screen["menu"] = sdk::read_store(ctx, STORE).await.unwrap_or_default()["menu"].take();
            screen["rows"] = self.sessions().await?.into();
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let title = |row: &&Value| text(row, "title").to_owned();
        if screen["kind"] != "sessions" {
            let (found, more) = kit::window(screen, kit::array(&screen["rows"]).iter(), |row| format!("{} {}", text(row, "title"), text(row, "url")));
            let mut rows: Vec<Value> = vec![];
            for (index, entry) in found.into_iter().enumerate() {
                let id = format!("tab-{index}");
                let Some(tabs) = entry["tabs"].as_array() else {
                    rows.push(plain(entry, &id, view));
                    continue;
                };
                let next = kit::listing("tabs", json!({"title": entry["title"], "rows": tabs}));
                rows.push(Row {
                    id: &id,
                    title: text(entry, "title"),
                    icon: kit::icon("●", tint(text(entry, "color"))),
                    accessories: vec![kit::note(kit::plural(tabs.len(), "tab"))],
                    actions: vec![view.action("Show Tabs of This Group", "push", next)],
                    ..Row::default()
                }.build());
            }
            if rows.is_empty() {
                rows.push(kit::nothing(screen, "No Tabs", "Nothing was saved here.", &[]));
            }
            return Page::new(text(screen, "title"), kit::searchable("Search tabs and groups", more, rows));
        }
        let menu = if screen["menu"] == "favorites" { "favorites" } else { "sessions" };
        let all = kit::array(&screen["rows"]).iter().filter(|row| menu == "sessions" || row["starred"] == true);
        let (found, more) = kit::window(screen, all, title);
        let mut rows = vec![];
        for (index, session) in found.into_iter().enumerate() {
            let tree = kit::array(&session["tree"]);
            let (tabs, groups) = size(tree);
            let next = kit::listing("tabs", json!({"title": session["title"], "rows": tree}));
            let mut accessories = vec![kit::note(format!("{}, {}", kit::plural(tabs, "tab"), kit::plural(groups, "group")))];
            if session["starred"] == true {
                accessories.insert(0, kit::note("★"));
            }
            rows.push(Row {
                id: &format!("session-{index}"),
                title: text(session, "title"),
                subtitle: &ago(&session["created"]),
                icon: kit::icon("❏", "#4a8df8"),
                accessories,
                actions: vec![view.action("Show Tabs", "push", next), kit::refresh(view)],
            }.build());
        }
        if rows.is_empty() {
            let ids = [kit::refresh(view)];
            let (title, message) = if menu == "favorites" { ("No Favorites", "Star a session in the browser extension and it appears here.") } else { ("No Sessions", "Save a session in the browser extension and let it sync; it then appears here.") };
            rows.push(kit::nothing(screen, title, message, &ids));
        }
        let mut root = kit::searchable("Search saved sessions", more, rows);
        root["props"]["searchBarAccessory"] = view.dropdown("Sessions to show", menu, "menu", MENU.into_iter());
        Page::new("Saved Sessions", root)
    }

    async fn act(&self, ctx: &ExtensionContext, _verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let menu = if kit::given(payload, "value") == "favorites" { "favorites" } else { "sessions" };
        screen["menu"] = json!(menu);
        // The choice counts now even if it cannot be kept for the next time.
        kit::change(ctx, STORE, move |saved| {
            saved["menu"] = json!(menu);
            Ok(())
        }).await.map_err(|error| Fault::titled("Choice Not Remembered", error))?;
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let key = text(&payload["preferences"], "licenseKey").trim().to_owned();
    kit::serve(&Tabs { key }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_counted_and_cut_down() {
        let raw = json!({"title": "Work\n", "starred": true, "account_id": "secret", "tabTree": [
            {"title": "A", "url": "https://a.example", "children": []}, null, 5,
            {"title": "G", "color": "red", "children": [{"title": "Б", "url": "https://b.example"}, {"title": "C"}, null]},
        ]});
        let kept = session(&raw).unwrap();
        assert_eq!(size(kit::array(&kept["tree"])), (3, 1));
        assert!(!kept.to_string().contains("secret"));
        assert_eq!((session(&json!(null)), session(&json!({})).unwrap()["tree"].clone()), (None, json!([])));
    }

    #[test]
    fn odd_times_show_nothing() {
        let before = |minutes: i64| json!(Utc::now().timestamp_millis() - minutes * 60_000 - 1000);
        assert_eq!(ago(&before(0)), "Created just now");
        assert_eq!(ago(&before(61)), "Created 1 hour ago");
        assert_eq!(ago(&json!(before(3000).to_string())), "Created 2 days ago");
        for odd in [json!(null), json!("вчера"), json!(i64::MAX), json!(1.5e300)] {
            assert_eq!(ago(&odd), "", "{odd}");
        }
    }
}
