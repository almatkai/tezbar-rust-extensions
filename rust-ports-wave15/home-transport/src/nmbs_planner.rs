//! Belgian train connections from the open iRail API.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use chrono::{Local, TimeZone};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://api.irail.be/v1/connections";
const SERVICE: &str = "iRail";

struct Planner {
    from: String,
    to: String,
}

fn whole(value: &Value) -> i64 {
    kit::number(value).unwrap_or(0.0) as i64
}

fn clock(value: &Value) -> String {
    Local.timestamp_opt(whole(value), 0).single().map_or_else(|| "–".into(), |t| t.format("%H:%M").to_string())
}

fn length(seconds: i64) -> String {
    let minutes = seconds.max(0) / 60;
    if minutes < 60 { format!("{minutes} min") } else { format!("{} h {:02} min", minutes / 60, minutes % 60) }
}

/// "14:05", with the delay behind it when there is one.
fn moment(stop: &Value) -> String {
    match whole(&stop["delay"]) / 60 {
        late if late > 0 => format!("{} (+{late} min)", clock(&stop["time"])),
        _ => clock(&stop["time"]),
    }
}

fn platform(stop: &Value) -> String {
    match kit::id(&stop["platform"]).as_str() {
        "" | "?" => String::new(),
        name => format!("Platform {name}"),
    }
}

fn cancelled(stop: &Value) -> bool {
    whole(&stop["canceled"]) != 0
}

fn join(parts: &[String]) -> String {
    parts.iter().filter(|part| !part.is_empty()).cloned().collect::<Vec<_>>().join(", ")
}

fn stop_line(stop: &Value) -> String {
    let state = if cancelled(stop) { "Cancelled".to_owned() } else { moment(stop) };
    join(&[kit::show(&stop["station"]), state, platform(stop)])
}

fn train(stop: &Value) -> String {
    let name = kit::show(&stop["vehicleinfo"]["shortname"]);
    let towards = kit::show(&stop["direction"]["name"]);
    match (name.is_empty(), towards.is_empty()) {
        (true, _) => String::new(),
        (false, true) => name,
        (false, false) => format!("{name} towards {towards}"),
    }
}

/// What a row and its side panel show of one connection.
fn describe(connection: &Value) -> Value {
    let (start, end) = (&connection["departure"], &connection["arrival"]);
    let vias = kit::array(&connection["vias"]["via"]);
    let mut facts = vec![
        json!(["Duration", length(whole(&connection["duration"]))]),
        json!(["Changes", if vias.is_empty() { "Direct".to_owned() } else { vias.len().to_string() }]),
        json!(["Departure", stop_line(start)]),
        json!(["Train", train(start)]),
    ];
    for (index, via) in vias.iter().take(8).enumerate() {
        let halt = join(&[
            kit::show(&via["station"]),
            format!("in {}", moment(&via["arrival"])),
            platform(&via["arrival"]),
            format!("out {}", moment(&via["departure"])),
            platform(&via["departure"]),
        ]);
        facts.push(json!([format!("Change {}", index + 1), halt]));
        facts.push(json!([format!("Train {}", index + 2), train(&via["departure"])]));
    }
    facts.push(json!(["Arrival", stop_line(end)]));
    let stopped = cancelled(start) || cancelled(end)
        || vias.iter().any(|via| cancelled(&via["arrival"]) || cancelled(&via["departure"]));
    json!({
        "title": format!("{} – {}", moment(start), moment(end)),
        "platform": platform(start),
        "route": format!("{} → {}", kit::show(&start["station"]), kit::show(&end["station"])),
        "duration": length(whole(&connection["duration"])),
        "changes": vias.len(),
        "cancelled": stopped,
        "facts": facts,
    })
}

impl App for Planner {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.from.is_empty() || self.to.is_empty() {
            return Err(Fault::titled("Two Stations Needed", "Enter where the journey starts and where it ends."));
        }
        let url = kit::address(API, &[
            ("from", &self.from), ("to", &self.to), ("timesel", "departure"), ("format", "json"), ("results", "10"),
        ]);
        let reply = kit::read(|| Request::get(url.as_str()).follow()).await?;
        if matches!(reply.status, 400 | 404) {
            // iRail names the station it could not find.
            let said = reply.json().ok().map(|body| ui::clean_line(text(&body, "message"), 200)).unwrap_or_default();
            return Err(match said.split_once("not found:") {
                Some((_, name)) => Fault::titled("Station Not Found", format!("iRail does not know a station called “{}”. Check the spelling.", name.trim())),
                None => Fault::titled("No Such Journey", "iRail could not plan this journey. Check both station names."),
            });
        }
        let found = kit::judge(reply, SERVICE)?;
        screen["rows"] = kit::array(&found["connection"]).iter().take(kit::ROWS).map(describe).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let refresh = kit::refresh(view);
        let rows = kit::array(&screen["rows"]);
        let title = rows.first().map_or_else(|| format!("{} → {}", self.from, self.to), |row| text(row, "route").to_owned());
        if rows.is_empty() {
            let nothing = ui::empty("List.EmptyView", "No Connections", "iRail found no train for this journey right now.", &[refresh]);
            return Page::new(title, kit::list(vec![nothing], json!({})));
        }
        let items = rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let facts: Vec<(&str, String)> = kit::array(&row["facts"])
                    .iter()
                    .map(|fact| (fact[0].as_str().unwrap_or_default(), fact[1].as_str().unwrap_or_default().to_owned()))
                    .collect();
                let mut plain = format!("{}\n{}", text(row, "route"), text(row, "title"));
                for (name, value) in facts.iter().filter(|(_, value)| !value.is_empty()) {
                    plain.push_str(&format!("\n{name}: {value}"));
                }
                let stopped = row["cancelled"] == true;
                let mut item = Row {
                    id: &format!("connection-{index}"),
                    title: text(row, "title"),
                    subtitle: text(row, "platform"),
                    icon: if stopped { kit::icon("warning", "red") } else { kit::icon("clock", "blue") },
                    accessories: vec![
                        if stopped { kit::tag("Cancelled", "red") } else { Value::Null },
                        kit::note(text(row, "duration")),
                    ],
                    actions: vec![kit::copy(view, "Copy Journey", &plain, "Journey Copied"), refresh.clone()],
                    ..Row::default()
                }
                .build();
                kit::aside(&mut item, "", &facts);
                item
            })
            .collect();
        Page::new(title.clone(), kit::list(vec![ui::section(&title, items)], json!({"isShowingDetail": true, "searchBarPlaceholder": "Filter connections"})))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let argument = |name: &str| ui::clean_line(text(&payload["argumentValues"], name), 200);
    let app = Planner { from: argument("from"), to: argument("to") };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stop(time: i64, delay: &str, platform: &str) -> Value {
        json!({"station": "Gent", "time": time.to_string(), "delay": delay, "platform": platform, "canceled": "0",
               "vehicleinfo": {"shortname": "IC 527"}, "direction": {"name": "Oostende"}})
    }

    #[test]
    fn a_connection_shows_delay_platform_and_changes() {
        let raw = json!({"departure": stop(1_798_088_820, "180", "11"), "arrival": stop(1_798_090_440, "0", "?"), "duration": "3720",
                         "vias": {"number": "1", "via": [{"station": "Brugge", "arrival": stop(1, "0", "1"), "departure": stop(2, "0", "2")}]}});
        let row = describe(&raw);
        assert!(text(&row, "title").contains("(+3 min) – "), "{row}");
        assert_eq!((&row["platform"], &row["changes"], &row["cancelled"]), (&json!("Platform 11"), &json!(1), &json!(false)));
        let shown = row["facts"].to_string();
        for part in ["1 h 02 min", "Brugge, in ", "Platform 2", "IC 527 towards Oostende"] {
            assert!(shown.contains(part), "{part}: {shown}");
        }
        assert!(!shown.contains('?'));
    }

    #[test]
    fn a_cancelled_change_marks_the_journey() {
        let mut via = json!({"arrival": stop(1, "0", "1"), "departure": stop(2, "0", "2")});
        via["departure"]["canceled"] = json!("1");
        assert_eq!(describe(&json!({"vias": {"via": [via]}}))["cancelled"], true);
    }

    #[test]
    fn broken_data_does_not_panic() {
        for raw in [json!(null), json!({"departure": {"time": "x", "delay": 1e300}, "duration": -5}), json!({"departure": {"time": "9e18"}})] {
            assert!(text(&describe(&raw), "title").contains('–'));
        }
        assert_eq!((length(59 * 60), length(3600)), ("59 min".into(), "1 h 00 min".into()));
    }
}
