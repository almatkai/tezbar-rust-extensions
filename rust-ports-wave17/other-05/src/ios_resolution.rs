//! iOS Resolution: the screens of Apple devices.
//!
//! The table belongs to the original extension. It is read from there and kept in the data folder,
//! so the list also opens without a network.
use crate::kit::{self, After, App, Fact, Fault, Row, View};
use chrono::NaiveDate;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web;

const TABLE: &str = "https://raw.githubusercontent.com/raycast/extensions/main/extensions/ios-resolution/src/data/devices.json";
const STORE: &str = "devices";
/// A new list of devices is looked for once a day.
const FRESH: i64 = 86_400_000;
const FAMILIES: [(&str, &str); 5] = [("iPhone", "📱"), ("MacBook", "💻"), ("iPad", "🖥"), ("iPod touch", "🎵"), ("Apple Watch", "⌚")];
const FIELDS: [&str; 12] = [
    "id", "name", "family", "logicalWidth", "logicalHeight", "physicalWidth", "physicalHeight", "ppi", "scaleFactor", "screenDiagonal", "aspectRatio", "releaseDate",
];

/// The known fields of every device with a name, the newest first.
fn read(table: &Value) -> Vec<Value> {
    let device = |device: &Value| {
        let fields: serde_json::Map<String, Value> = FIELDS.iter().map(|name| ((*name).to_owned(), if device[name].is_number() { device[name].clone() } else { device[name].as_str().map_or(Value::Null, |_| json!(kit::show(&device[name]))) })).collect();
        (!kit::text(device, "name").trim().is_empty()).then_some(Value::Object(fields))
    };
    let mut devices: Vec<Value> = kit::array(table).iter().take(3000).filter_map(device).collect();
    // The dates are YYYY-MM-DD, so their order is the order of the letters.
    devices.sort_by(|a, b| kit::text(b, "releaseDate").cmp(kit::text(a, "releaseDate")));
    devices
}

fn size(device: &Value, kind: &str) -> Option<String> {
    let (width, height) = (&device[format!("{kind}Width")], &device[format!("{kind}Height")]);
    (width.is_number() && height.is_number()).then(|| format!("{width}×{height}"))
}

fn date(raw: &str) -> String {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_or(raw.to_owned(), |date| date.format("%b %-d, %Y").to_string())
}

fn row(device: &Value, id: &str, view: &mut View) -> Value {
    let (name, family) = (kit::text(device, "name"), kit::text(device, "family"));
    let (logical, physical, ppi, scale) = (size(device, "logical"), size(device, "physical"), kit::show(&device["ppi"]), kit::show(&device["scaleFactor"]));
    let all = serde_json::to_string_pretty(device).unwrap_or_default();
    let copies = [
        ("Copy Logical Resolution", logical.as_deref().unwrap_or_default()),
        ("Copy Physical Resolution", physical.as_deref().unwrap_or_default()),
        ("Copy PPI", &ppi),
        ("Copy Scale Factor", &scale),
        ("Copy Device Name", name),
        ("Copy All Info as JSON", &all),
    ];
    let actions = copies.iter().filter(|(_, text)| !text.is_empty()).map(|(title, text)| kit::copy(view, title, text, "Copied to the clipboard")).collect();
    let mark = FAMILIES.iter().find(|(known, _)| *known == family).map_or("📱", |(_, mark)| mark);
    let mut row = Row { id, title: name, icon: kit::icon(mark, "blue"), actions, ..Row::default() }.build();
    let unknown = || "Not yet verified".to_owned();
    let wide = |size: Option<String>| size.map_or_else(unknown, |size| size.replace('×', " × "));
    let facts = vec![
        Fact::Label("Device", name.into()),
        Fact::Label("Family", family.into()),
        Fact::Line,
        Fact::Label("Logical Resolution", wide(logical)),
        Fact::Label("Physical Resolution", wide(physical)),
        Fact::Line,
        Fact::Label("PPI", ppi),
        Fact::Label("Scale Factor", if scale.is_empty() { unknown() } else { format!("{scale}x") }),
        Fact::Label("Screen Diagonal", kit::show(&device["screenDiagonal"])),
        Fact::Label("Aspect Ratio", kit::show(&device["aspectRatio"])),
        Fact::Line,
        Fact::Label("Release Date", date(kit::text(device, "releaseDate"))),
    ];
    kit::aside(&mut row, "", facts);
    row
}

struct Devices;

impl App for Devices {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"search": "here", "family": "all"})
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        let mut store = sdk::read_store(ctx, STORE).await.unwrap_or_default();
        let age = kit::now().saturating_sub(store["at"].as_i64().unwrap_or(0));
        // The second look at the same screen is a refresh the user asked for.
        let wanted = screen["devices"].is_array() || !(0..FRESH).contains(&age) || !store["devices"].is_array();
        if wanted {
            let answer = async {
                let reply = web::Request::get(TABLE).timeout(20).send().await?;
                let devices = read(&kit::judge(&reply, "GitHub")?);
                if devices.is_empty() { Err(kit::unreadable("GitHub")) } else { Ok(devices) }
            };
            match answer.await {
                Ok(devices) => {
                    let (at, kept) = (kit::now(), json!(devices));
                    store = json!({"devices": devices});
                    sdk::update_store(ctx, STORE, move |file| {
                        *file = json!({"at": at, "devices": kept});
                        Ok(())
                    })
                    .await?;
                }
                // The devices of yesterday are as good.
                Err(_) if !kit::array(&store["devices"]).is_empty() => {}
                Err(fault) => return Err(fault),
            }
        }
        screen["devices"] = store["devices"].clone();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let family = kit::text(screen, "family");
        let chosen = kit::array(&screen["devices"]).iter().filter(|device| family == "all" || kit::text(device, "family") == family);
        let (shown, more) = kit::visible(screen, chosen, |device| format!("{} {}", kit::text(device, "name"), kit::text(device, "family")));
        let mut rows: Vec<Value> = shown.into_iter().enumerate().map(|(index, device)| row(device, &format!("{index}-{}", kit::text(device, "id")), view)).collect();
        let again = kit::refresh(view);
        for row in &mut rows {
            if let Some(ids) = row["props"]["actionIds"].as_array_mut() {
                ids.push(json!(again));
            }
        }
        if rows.is_empty() {
            let empty = kit::nothing("No Devices", "No device matches. Try another word or family.", &[again]);
            return ("Devices".into(), kit::list(vec![empty], kit::props(screen, "Search devices...", false)));
        }
        ("Devices".into(), kit::list(rows, kit::with_panel(kit::props(screen, "Search devices...", more))))
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let options = std::iter::once(("all", "All Devices")).chain(FAMILIES.iter().map(|(name, _)| (*name, *name)));
        Some(view.dropdown("Filter by family", kit::text(screen, "family"), "family", options))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let value = kit::text(&payload["formValues"], "value");
        if verb == "family" && (value == "all" || FAMILIES.iter().any(|(name, _)| *name == value)) {
            screen["family"] = json!(value);
            screen["shown"] = json!(kit::ROWS);
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Devices, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_are_read_and_sorted() {
        let table = json!([
            {"id": "a", "name": "Old", "releaseDate": "2010-01-02", "physicalWidth": 10, "physicalHeight": 20, "logicalWidth": null, "extra": {"x": 1}},
            {"id": "b", "name": "New\u{7}", "releaseDate": "2026-10-23", "ppi": 460, "name2": 1}, {"name": ""}, 5,
        ]);
        let devices = read(&table);
        assert_eq!(devices.iter().map(|device| kit::text(device, "name")).collect::<Vec<_>>(), ["New", "Old"]);
        assert_eq!((size(&devices[1], "physical").as_deref(), size(&devices[1], "logical")), (Some("10×20"), None));
        assert!(devices[1]["extra"].is_null() && read(&json!({"a": 1})).is_empty());
        assert_eq!((date("2026-10-03"), date("soon")), ("Oct 3, 2026".into(), "soon".into()));
    }
}
