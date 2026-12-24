//! A Tesla car through the Tessie API.
//!
//! Everything that makes the car do something asks first and is sent exactly once: `max_attempts`
//! keeps Tessie from repeating it as well.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use chrono::{Local, TimeZone, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://api.tessie.com";
const SERVICE: &str = "Tessie";
const STORE: &str = "picture";
const POLL: u64 = 10_000;

struct Control {
    command: &'static str,
    title: &'static str,
    api: &'static str,
    question: &'static str,
    done: &'static str,
}

const fn control(command: &'static str, title: &'static str, api: &'static str, question: &'static str, done: &'static str) -> Control {
    Control { command, title, api, question, done }
}

const CONTROLS: [Control; 13] = [
    control("turnClimateOn", "Turn Climate On", "start_climate", "The air conditioning starts and uses the battery.", "Climate Is On"),
    control("turnClimateOff", "Turn Climate Off", "stop_climate", "The air conditioning stops.", "Climate Is Off"),
    control("turnSentryOn", "Turn Sentry On", "enable_sentry", "Sentry mode watches the car and uses the battery.", "Sentry Mode Is On"),
    control("turnSentryOff", "Turn Sentry Off", "disable_sentry", "The car is no longer watched by sentry mode.", "Sentry Mode Is Off"),
    control("honk", "Honk", "honk", "The horn sounds where the car is now.", "Honked"),
    control("fart", "Fart", "remote_boombox", "The outside speaker plays a sound where the car is now.", "Sound Played"),
    control("openChargeDoor", "Open Charge Door", "open_charge_port", "The charge port opens, wherever the car is now.", "Charge Port Opened"),
    control("closeChargeDoor", "Close Charge Door", "close_charge_port", "The charge port closes.", "Charge Port Closed"),
    control("startCharging", "Start Charging", "start_charging", "The plugged-in car starts to charge.", "Charging Started"),
    control("stopCharging", "Stop Charging", "stop_charging", "The car stops charging.", "Charging Stopped"),
    control("flashLights", "Flash Lights", "flash", "The headlights flash where the car is now.", "Lights Flashed"),
    control("startDefrost", "Start Defrosting", "start_max_defrost", "The car heats up to defrost and uses the battery.", "Defrosting Started"),
    control("stopDefrost", "Stop Defrosting", "stop_max_defrost", "The car stops defrosting.", "Defrosting Stopped"),
];

struct Car {
    kind: &'static str,
    control: Option<&'static Control>,
    key: String,
    vin: String,
    fahrenheit: bool,
    kilometers: bool,
}

// ---------------------------------------------------------------- values

fn num(value: &Value) -> f64 {
    kit::number(value).unwrap_or(0.0)
}

/// 12345.6 as "12,346".
fn grouped(value: f64) -> String {
    let digits = format!("{:.0}", value.abs().min(1e15));
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    if value < 0.0 && digits != "0" { format!("-{out}") } else { out }
}

fn on(value: &Value) -> &'static str {
    if value == &Value::Bool(true) { "On" } else { "Off" }
}

fn capital(raw: &str) -> String {
    let mut chars = raw.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// "modely" and "models2" as people write them.
fn model_name(raw: &str) -> String {
    let lower = raw.to_lowercase();
    match lower.strip_prefix("model").and_then(|rest| rest.chars().next()) {
        Some(letter) => format!("Model {}", letter.to_uppercase()),
        None if lower.contains("cyber") => "Cybertruck".into(),
        None => capital(&ui::clean_line(raw, 40)),
    }
}

fn span(minutes: f64) -> String {
    let minutes = minutes.clamp(0.0, 1e7) as i64;
    if minutes < 60 { format!("{minutes} min") } else { format!("{} h {} min", minutes / 60, minutes % 60) }
}

fn seconds(value: &Value) -> i64 {
    let raw = num(value) as i64;
    // Tesla writes milliseconds, Tessie seconds.
    if raw > 100_000_000_000 { raw / 1000 } else { raw }
}

fn local(value: &Value, format: &str) -> String {
    let raw = seconds(value);
    Local.timestamp_opt(raw, 0).single().filter(|_| raw > 0).map_or_else(String::new, |t| t.format(format).to_string())
}

fn ago(value: &Value) -> String {
    let raw = seconds(value);
    match (Utc::now().timestamp() - raw).max(0) {
        _ if raw <= 0 => "Unknown".into(),
        passed if passed < 60 => "Just now".into(),
        passed if passed < 86_400 => format!("{} ago", span(passed as f64 / 60.0)),
        passed => format!("{} days ago", passed / 86_400),
    }
}

fn psi(bar: &Value) -> String {
    kit::number(bar).filter(|b| *b > 0.0).map_or_else(|| "Unknown".into(), |bar| format!("{:.0} PSI", bar * 14.5038))
}

impl Car {
    fn far(&self, miles: f64) -> f64 {
        if self.kilometers { miles * 1.609_344 } else { miles }
    }

    fn unit(&self) -> &'static str {
        if self.kilometers { "km" } else { "miles" }
    }

    fn warmth(&self, celsius: &Value) -> Option<String> {
        kit::number(celsius).map(|c| if self.fahrenheit { format!("{:.0}°F", c * 1.8 + 32.0) } else { format!("{c:.0}°C") })
    }
}

// ---------------------------------------------------------------- requests

impl Car {
    fn ready(&self) -> Result<(), Fault> {
        let link = Some(("Get an API Key", "https://dash.tessie.com/settings/api"));
        if self.key.is_empty() || self.vin.is_empty() {
            return Err(Fault::setup("Connect Your Tesla", "Enter your Tessie API key and the car's VIN in the extension settings.", link));
        }
        if !self.key.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
            return Err(Fault::setup("Check the API Key", "It contains spaces or letters that cannot be part of a key.", link));
        }
        if self.vin.len() > 40 || !self.vin.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(Fault::setup("Check the VIN", "A VIN has only the letters A to Z and digits.", None));
        }
        Ok(())
    }

    fn judge(&self, reply: tezbar_port_kit::web::Reply) -> Result<Value, Fault> {
        let status = reply.status;
        kit::judge(reply, SERVICE).map_err(|fault| match status {
            401 | 403 => Fault::setup("API Key Not Accepted", "Tessie refused the key. Check it in the extension settings.", None),
            404 => Fault::setup("Car Not Found", "Tessie does not know this car. Check the VIN in the extension settings.", None),
            _ => fault,
        })
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.ready()?;
        let url = format!("{API}/{}/{path}", encode_component(&self.vin));
        self.judge(kit::read(|| Request::get(url.as_str()).bearer(&self.key)).await?)
    }

    /// Asks, then sends the command once. `Ok(false)` means the user said no.
    async fn command(&self, ctx: &ExtensionContext, control: &Control) -> Result<bool, Fault> {
        self.ready()?;
        if !kit::confirm(ctx, &format!("{}?", control.title), control.question, control.title).await? {
            return Ok(false);
        }
        let url = format!("{API}/{}/command/{}?wait_for_completion=true&max_attempts=1", encode_component(&self.vin), control.api);
        let reply = kit::write(Request::new(Method::POST, url).bearer(&self.key).timeout(90)).await
            .map_err(|error| Fault::titled("No Answer From the Car", error))?;
        if reply.status == 408 || reply.status >= 500 {
            return Err(Fault::titled(
                "No Answer From the Car",
                format!("{SERVICE} answered with HTTP {}. The car may still have done it, so look before trying again.", reply.status),
            ));
        }
        let answer = self.judge(reply)?;
        if answer["result"] == true {
            return Ok(true);
        }
        let reason = ["reason", "error"].iter().map(|name| text(&answer, name)).find(|s| !s.is_empty()).unwrap_or("no reason given");
        let reason = ui::clean_line(&reason.replace('_', " "), 200).replace(&self.vin, "***").replace(&self.key, "***");
        Err(Fault::titled("The Car Did Not Do It", format!("{SERVICE} says: {reason}")))
    }
}

// ---------------------------------------------------------------- pictures

const COLORS: [(&str, &str, &str); 5] =
    [("white", "White", "#f1f2f4"), ("black", "Black", "#24262a"), ("gray", "Gray", "#7d828a"), ("blue", "Blue", "#2456b0"), ("red", "Red", "#b5232d")];
const MODELS: [(&str, &str); 5] = [("s", "Model S"), ("3", "Model 3"), ("x", "Model X"), ("y", "Model Y"), ("cybertruck", "Cybertruck")];

/// A plain side view drawn here. `model` and `color` choose among the shapes and paints above.
fn drawing(model: &str, color: &str) -> String {
    let steel = model == "cybertruck";
    let paint = if steel { "#b9bdc2" } else { COLORS.iter().find(|(id, _, _)| *id == color).map_or("#7d828a", |(_, _, hex)| *hex) };
    // Highest point of the roof, where it begins and where the tail starts.
    let (roof, front, tail) = match model {
        "s" => (54, 176, 392),
        "x" => (38, 164, 410),
        "y" => (42, 158, 398),
        _ => (52, 162, 384),
    };
    let (body, glass) = if steel {
        ("M34 128 L38 100 L228 40 L446 88 L442 128 Z".to_owned(), "M132 78 L226 48 L338 73 L330 84 L136 88 Z".to_owned())
    } else {
        let (high, end) = (roof + 12, tail - 16);
        (
            format!("M34 128 Q32 104 58 98 L{front} 86 Q214 {roof} 262 {roof} Q340 {roof} {tail} 84 Q440 88 444 108 L442 128 Z"),
            format!("M{} 86 Q222 {high} 264 {high} Q330 {high} {end} 84 Z", front + 14),
        )
    };
    let wheel = |x: u32| format!(r##"<circle cx="{x}" cy="130" r="27" fill="#17181a"/><circle cx="{x}" cy="130" r="15" fill="#a7abb1"/>"##);
    kit::svg(&format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="480" height="180" viewBox="0 0 480 180"><ellipse cx="240" cy="158" rx="205" ry="6" fill="#808080" fill-opacity="0.25"/><path d="{body}" fill="{paint}" stroke="#8b9097" stroke-width="2"/><path d="{glass}" fill="#33424f"/>{}{}</svg>"##,
        wheel(118),
        wheel(366),
    ))
}

/// Model and paint of the car itself, for as long as nothing was chosen.
fn own_look(config: &Value) -> (String, String) {
    let kind = text(config, "car_type").to_lowercase();
    let model = match kind.strip_prefix("model").and_then(|rest| rest.chars().next()) {
        Some(letter @ ('s' | '3' | 'x' | 'y')) => letter.to_string(),
        _ if kind.contains("cyber") => "cybertruck".into(),
        _ => "3".into(),
    };
    let paint = text(config, "exterior_color").to_lowercase();
    let color = ["white", "black", "blue", "red"].into_iter().find(|name| paint.contains(name)).unwrap_or("gray");
    (model, color.into())
}

// ---------------------------------------------------------------- screens

type Line = (&'static str, &'static str, String, &'static str);

impl Car {
    /// (icon, title, value, colour) by section.
    fn overview(&self, car: &Value, tires: &Value) -> Vec<(&'static str, Vec<Line>)> {
        let (charge, climate, state, drive) = (&car["charge_state"], &car["climate_state"], &car["vehicle_state"], &car["drive_state"]);
        let status = capital(text(car, "state"));
        let shown = match status.as_str() { "Online" => "green", "Asleep" => "blue", _ => "gray" };
        let gear = match text(drive, "shift_state") { "R" => "Reverse", "N" => "Neutral", "D" => "Driving", _ => "Parked" };
        let activity = match kit::number(&drive["speed"]).filter(|_| matches!(gear, "Reverse" | "Driving")) {
            Some(speed) => format!("{gear}, {:.0} {}", self.far(speed), if self.kilometers { "km/h" } else { "mph" }),
            None => gear.into(),
        };
        let charging = text(charge, "charging_state") == "Charging";
        let mut battery: Vec<Line> = vec![
            ("battery", "Battery", format!("{:.0}% ({:.0}% usable)", num(&charge["battery_level"]), num(&charge["usable_battery_level"])), ""),
            ("gauge", "Range", format!("{:.0} {}", self.far(num(&charge["battery_range"])), self.unit()), ""),
            ("bolt", "Charging", kit::show(&charge["charging_state"]), if charging { "green" } else { "gray" }),
        ];
        if charging {
            let extra = [
                ("Charge Rate", "charger_power", "kW"), ("Current", "charger_actual_current", "A"), ("Energy Added", "charge_energy_added", "kWh"),
            ];
            battery.extend(extra.into_iter().filter(|(_, key, _)| num(&charge[key]) > 0.0).map(|(title, key, unit)| ("bolt", title, format!("{} {unit}", num(&charge[key])), "")));
            if num(&charge["minutes_to_full_charge"]) > 0.0 {
                battery.push(("clock", "Time to Full", span(num(&charge["minutes_to_full_charge"])), ""));
            }
        }
        battery.push(("flag", "Charge Limit", format!("{:.0}%", num(&charge["charge_limit_soc"])), ""));
        let mut warmth: Vec<Line> = vec![("temperature", "Climate", on(&climate["is_climate_on"]).into(), if climate["is_climate_on"] == true { "green" } else { "gray" })];
        for (title, key) in [("Inside", "inside_temp"), ("Outside", "outside_temp")] {
            warmth.extend(self.warmth(&climate[key]).map(|value| ("temperature", title, value, "")));
        }
        let locked = state["locked"] == true;
        let open = openings(state);
        let sentry = state["sentry_mode"] == true;
        let wheels = [("Front Left", "front_left"), ("Front Right", "front_right"), ("Rear Left", "rear_left"), ("Rear Right", "rear_right")];
        let version = text(state, "car_version").split(' ').next().unwrap_or_default().to_owned();
        let mut system: Vec<Line> = vec![("gear", "Software", if version.is_empty() { "Unknown".into() } else { format!("v{version}") }, "")];
        let update = kit::title_case(text(&state["software_update"], "status"));
        if !update.is_empty() {
            system.push(("download", "Software Update", update, "orange"));
        }
        system.push(("clock", "Last Updated", ago(&state["timestamp"]), ""));
        vec![
            ("Overview", vec![
                ("circle", "Status", status, shown),
                ("car", "Activity", activity, ""),
                ("gauge", "Odometer", format!("{} {}", grouped(self.far(num(&state["odometer"]))), self.unit()), ""),
            ]),
            ("Battery and Charging", battery),
            ("Climate", warmth),
            ("Security", vec![
                ("lock", "Lock", if locked { "Locked" } else { "Unlocked" }.into(), if locked { "green" } else { "red" }),
                ("eye", "Sentry Mode", on(&state["sentry_mode"]).into(), if sentry { "green" } else { "gray" }),
                ("warning", "Openings", if open.is_empty() { "All closed".into() } else { format!("Open: {}", open.join(", ")) }, if open.is_empty() { "" } else { "orange" }),
            ]),
            ("Tires", if tires.is_object() {
                wheels.into_iter().map(|(title, key)| ("circle", title, psi(&tires[key]), "")).collect()
            } else {
                vec![("circle", "Tire Pressure", "Unavailable".into(), "")]
            }),
            ("System", system),
        ]
    }

    fn view_car(&self, screen: &Value, view: &mut View) -> Page {
        let car = &screen["car"];
        let (charge, state) = (&car["charge_state"], &car["vehicle_state"]);
        let name = kit::show(&car["display_name"]);
        let name = if name.is_empty() { "My Tesla" } else { &name };
        let (mut model, mut color) = own_look(&car["vehicle_config"]);
        if let (Some(chosen), Some(paint)) = (screen["picture"]["model"].as_str(), screen["picture"]["color"].as_str()) {
            (model, color) = (chosen.into(), paint.into());
        }
        let markdown = format!(
            "# {}\n\n{} v{}\n\n![Car]({})\n",
            ui::escape_markdown(name),
            ui::escape_markdown(&model_name(text(&car["vehicle_config"], "car_type"))),
            ui::escape_markdown(&ui::clean_line(text(state, "car_version"), 60)),
            drawing(&model, &color),
        );
        let charging = if text(charge, "charging_state") == "Charging" {
            let minutes = num(&charge["minutes_to_full_charge"]).clamp(0.0, 100_000.0);
            let full = Local::now() + chrono::Duration::minutes(minutes as i64);
            format!("Charging, full in {} at {}", span(minutes), full.format("%H:%M"))
        } else {
            kit::show(&charge["charging_state"])
        };
        let climate = &car["climate_state"];
        let inside = self.warmth(&climate["inside_temp"]).map_or_else(String::new, |t| format!(", {t} inside"));
        let facts = [
            ("Status", capital(text(car, "state"))),
            ("Battery", format!("{:.0}%, {:.0} {}", num(&charge["battery_level"]), self.far(num(&charge["battery_range"])), self.unit())),
            ("Battery Status", charging),
            ("Climate", format!("{}{inside}", on(&climate["is_climate_on"]))),
            ("Security", format!("{}, sentry mode {}", if state["locked"] == true { "Locked" } else { "Unlocked" }, on(&state["sentry_mode"]).to_lowercase())),
            ("Odometer", format!("{} {}", grouped(self.far(num(&state["odometer"]))), self.unit())),
        ];
        let mut actions = vec![];
        if let Some(control) = self.control {
            actions.push(view.action(&format!("{} Again", control.title), "control", control.command));
        }
        actions.push(kit::refresh(view));
        actions.push(view.action("Change Car Picture", "push", json!({"kind": "image"})));
        let mut page = Page::new(name, kit::detail(&markdown, &facts, actions));
        page.poll = self.control.is_none().then_some(POLL);
        page
    }

    fn charges(&self, screen: &Value, view: &mut View) -> Page {
        let refresh = kit::refresh(view);
        let rows = kit::array(&screen["rows"]);
        let items = rows
            .iter()
            .enumerate()
            .map(|(index, charge)| {
                let title = format!("{:.0}% – {:.0}%, {:.0} {} added", num(&charge["starting_battery"]), num(&charge["ending_battery"]), self.far(num(&charge["miles_added"])), self.unit());
                let cost = match kit::number(&charge["cost"]) {
                    None => kit::note("Cost unknown"),
                    Some(0.0) => kit::tag("Free", "green"),
                    Some(cost) => kit::tag(format!("${cost:.2}"), "green"),
                };
                let time = (seconds(&charge["ended_at"]) - seconds(&charge["started_at"])).max(0) as f64 / 60.0;
                Row {
                    id: &format!("charge-{index}"),
                    title: &title,
                    subtitle: &span(time),
                    icon: kit::icon("bolt", "green"),
                    accessories: vec![
                        kit::note(local(&charge["started_at"], "%b %-d, %H:%M")),
                        if charge["is_supercharger"] == true { kit::tag("Supercharger", "red") } else { Value::Null },
                        cost,
                    ],
                    keywords: vec![kit::show(&charge["saved_location"]), kit::show(&charge["location"])],
                    actions: vec![refresh.clone()],
                }
                .build()
            })
            .collect();
        listed("Charges", "No Charges Yet", "Tessie has not recorded a charge of this car.", items, refresh, false)
    }

    fn drives(&self, screen: &Value, view: &mut View) -> Page {
        let refresh = kit::refresh(view);
        let items = kit::array(&screen["rows"])
            .iter()
            .enumerate()
            .map(|(index, drive)| {
                let place = |side: &str| {
                    let saved = kit::show(&drive[format!("{side}_saved_location")]);
                    if saved.is_empty() { kit::show(&drive[format!("{side}_location")]) } else { saved }
                };
                let (first, last) = (num(&drive["starting_battery"]), num(&drive["ending_battery"]));
                let (driven, used) = (num(&drive["odometer_distance"]), num(&drive["rated_range_used"]));
                let per_hour = if self.kilometers { "km/h" } else { "mph" };
                let minutes = (seconds(&drive["ended_at"]) - seconds(&drive["started_at"])).max(0) as f64 / 60.0;
                let facts = [
                    ("Time", format!("{} – {}", local(&drive["started_at"], "%H:%M"), local(&drive["ended_at"], "%H:%M"))),
                    ("Duration", span(minutes)),
                    ("From", place("starting")),
                    ("To", place("ending")),
                    ("Distance", format!("{:.1} {}", self.far(driven), self.unit())),
                    ("Battery", format!("{first:.0}% – {last:.0}% ({:.0}% used)", first - last)),
                    ("Speed", format!("{:.0} {per_hour} on average, {:.0} {per_hour} at most", self.far(num(&drive["average_speed"])), self.far(num(&drive["max_speed"])))),
                    ("Odometer", format!("{} {}", grouped(self.far(num(&drive["ending_odometer"]))), self.unit())),
                    ("Range Used", format!("{:.1} {}", self.far(used), self.unit())),
                    ("Efficiency", if used > 0.0 { format!("{:.0}%", driven / used * 100.0) } else { String::new() }),
                ];
                let mut item = Row {
                    id: &format!("drive-{index}"),
                    title: &local(&drive["started_at"], "%b %-d, %Y %H:%M"),
                    icon: kit::icon("car", "blue"),
                    keywords: vec![place("starting"), place("ending")],
                    actions: vec![refresh.clone()],
                    ..Row::default()
                }
                .build();
                kit::aside(&mut item, "", &facts);
                item
            })
            .collect();
        listed("Drives", "No Drives Yet", "Tessie has not recorded a drive of this car.", items, refresh, true)
    }
}

fn openings(state: &Value) -> Vec<&'static str> {
    let any = |keys: &[&str]| keys.iter().any(|key| num(&state[key]) != 0.0);
    [
        ("doors", any(&["df", "dr", "pf", "pr"])),
        ("windows", any(&["fd_window", "fp_window", "rd_window", "rp_window"])),
        ("front trunk", any(&["ft"])),
        ("rear trunk", any(&["rt"])),
    ]
    .into_iter()
    .filter_map(|(name, open)| open.then_some(name))
    .collect()
}

fn listed(title: &str, nothing: &str, why: &str, items: Vec<Value>, refresh: String, side: bool) -> Page {
    if items.is_empty() {
        return Page::new(title, kit::list(vec![ui::empty("List.EmptyView", nothing, why, &[refresh])], json!({})));
    }
    Page::new(title, kit::list(items, json!({"isShowingDetail": side, "searchBarPlaceholder": format!("Filter {}", title.to_lowercase())})))
}

fn pictures(screen: &Value, view: &mut View) -> Page {
    let chosen = &screen["picture"];
    let sections = MODELS
        .iter()
        .map(|(model, name)| {
            let paints = if *model == "cybertruck" { &[("steel", "Steel", "")][..] } else { &COLORS[..] };
            let items = paints
                .iter()
                .map(|(color, paint, _)| {
                    let action = view.action("Use This Picture", "image", json!({"model": model, "color": color}));
                    let used = chosen["model"] == *model && chosen["color"] == *color;
                    ui::node("Grid.Item", json!({
                        "id": format!("{model}-{color}"), "title": paint, "subtitle": if used { "In use" } else { "" },
                        "content": drawing(model, color), "keywords": [name], "actionIds": [action],
                    }), vec![])
                })
                .collect();
            ui::node("Grid.Section", json!({"title": name}), items)
        })
        .collect();
    Page::new("Change Car Picture", ui::node("Grid", json!({"columns": 5, "searchBarPlaceholder": "Filter models and colors"}), sections))
}

impl App for Car {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.kind})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "status" => {
                let (car, tires) = tokio::join!(self.get("state"), self.get("tire_pressure"));
                screen["car"] = car?;
                screen["tires"] = tires.unwrap_or(Value::Null);
            }
            "tires" => screen["tires"] = self.get("tire_pressure").await?,
            kind @ ("charges" | "drives") => {
                let path = if kind == "drives" {
                    "drives"
                } else {
                    "charges?distance_format=mi&format=json&superchargers_only=false&exclude_origin=true&timezone=UTC"
                };
                let found = self.get(path).await?;
                screen["rows"] = kit::array(&found["results"]).iter().take(kit::ROWS).cloned().collect();
            }
            "image" => screen["picture"] = sdk::read_store(ctx, STORE).await?,
            _ => {
                screen["car"] = self.get("state").await?;
                screen["picture"] = sdk::read_store(ctx, STORE).await?;
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "status" => {
                let refresh = kit::refresh(view);
                let sections = self
                    .overview(&screen["car"], &screen["tires"])
                    .into_iter()
                    .map(|(name, lines)| {
                        let rows = lines
                            .into_iter()
                            .map(|(icon, title, value, color)| {
                                let copy = kit::copy(view, "Copy Value", &value, "Value Copied");
                                Row {
                                    id: title, title, icon: kit::icon(icon, if color.is_empty() { "gray" } else { color }),
                                    accessories: vec![if color.is_empty() { kit::note(value) } else { kit::tag(value, color) }],
                                    actions: vec![refresh.clone(), copy],
                                    ..Row::default()
                                }
                                .build()
                            })
                            .collect();
                        ui::section(name, rows)
                    })
                    .collect();
                let name = kit::show(&screen["car"]["display_name"]);
                Page::new(if name.is_empty() { "Car Status" } else { &name }, kit::list(sections, json!({"searchBarPlaceholder": "Filter status"})))
            }
            "tires" => {
                let refresh = kit::refresh(view);
                let tires = &screen["tires"];
                let rows = [("Front Left", "front_left"), ("Front Right", "front_right"), ("Rear Left", "rear_left"), ("Rear Right", "rear_right")]
                    .into_iter()
                    .map(|(title, key)| {
                        Row { id: key, title, subtitle: &psi(&tires[key]), icon: kit::icon("circle", "blue"), accessories: vec![kit::note(ago(&tires["timestamp"]))], actions: vec![refresh.clone()], ..Row::default() }.build()
                    })
                    .collect();
                Page::new("Tire Pressure", kit::list(rows, json!({})))
            }
            "charges" => self.charges(screen, view),
            "drives" => self.drives(screen, view),
            "image" => pictures(screen, view),
            _ => self.view_car(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        match verb {
            "image" => {
                sdk::update_store(ctx, STORE, move |store| {
                    *store = data;
                    Ok(())
                })
                .await?;
                Ok(After::Done("Picture Changed".into(), "View Car shows it".into()))
            }
            "control" => {
                let Some(control) = self.control.filter(|control| data == control.command) else { return Ok(After::Redraw) };
                Ok(if self.command(ctx, control).await? { After::Changed(control.done.into(), String::new()) } else { After::Redraw })
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preference = |name: &str| text(&payload["preferences"], name).trim().to_owned();
    let car = Car {
        kind: match command {
            "carStatus" => "status",
            "viewCharges" => "charges",
            "viewDrives" => "drives",
            "changeImage" => "image",
            "tires" => "tires",
            _ => "car",
        },
        control: CONTROLS.iter().find(|control| control.command == command),
        key: preference("tessieApiKey"),
        vin: preference("VIN"),
        fahrenheit: preference("temperature") == "fahrenheit",
        kilometers: preference("distance") == "km",
    };
    let Some(control) = car.control.filter(|_| op == "extension:run-command") else {
        return kit::serve(&car, ctx, op, payload, state).await;
    };
    // Only opening the command sends it. Refreshing the view that follows never does.
    let outcome = car.command(ctx, control).await;
    if outcome.as_ref().is_err_and(|fault| fault.settings) {
        // The view explains what is missing.
        return kit::serve(&car, ctx, op, payload, state).await;
    }
    let mut reply = kit::serve(&car, ctx, op, payload, state).await?;
    let (title, message, done) = match outcome {
        Ok(true) => (control.done.to_owned(), String::new(), true),
        Ok(false) => ("Nothing Was Sent".into(), String::new(), true),
        Err(fault) => (fault.title, fault.message, false),
    };
    reply = kit::with_toast(reply, &title, &message, done);
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn car(kilometers: bool) -> Car {
        Car { kind: "car", control: None, key: "k".into(), vin: "V1".into(), fahrenheit: !kilometers, kilometers }
    }

    #[test]
    fn values_follow_the_chosen_units() {
        assert_eq!(car(true).warmth(&json!(21.4)), Some("21°C".into()));
        assert_eq!(car(false).warmth(&json!(20)), Some("68°F".into()));
        assert_eq!(car(false).warmth(&json!(null)), None);
        assert_eq!(car(true).far(100.0).round(), 161.0);
        assert_eq!((grouped(1_234_567.4), grouped(999.0), grouped(-1000.0)), ("1,234,567".into(), "999".into(), "-1,000".into()));
        assert_eq!((span(59.0), span(125.0), psi(&json!(2.9)), psi(&json!(null))), ("59 min".into(), "2 h 5 min".into(), "42 PSI".into(), "Unknown".into()));
    }

    #[test]
    fn names_and_openings() {
        assert_eq!((model_name("modely"), model_name("models2"), model_name("cybertruck"), model_name("")), ("Model Y".into(), "Model S".into(), "Cybertruck".into(), "".into()));
        assert_eq!(openings(&json!({"df": 1, "rt": 16, "fp_window": 0})), ["doors", "rear trunk"]);
        assert!(openings(&json!(null)).is_empty());
        assert_eq!(own_look(&json!({"car_type": "modelx", "exterior_color": "DeepBlue"})), ("x".into(), "blue".into()));
        assert_eq!(own_look(&json!({})), ("3".into(), "gray".into()));
    }

    #[test]
    fn a_vin_or_key_that_cannot_be_right_is_not_sent() {
        assert!(car(true).ready().is_ok());
        for (key, vin) in [("", "V"), ("k", ""), ("k y", "V"), ("ключ", "V"), ("k", "../x"), ("k", "🚗")] {
            let fault = Car { key: key.into(), vin: vin.into(), ..car(true) }.ready().unwrap_err();
            assert!(fault.settings);
        }
    }

    #[test]
    fn every_picture_is_different() {
        let all: std::collections::HashSet<String> = MODELS.iter().flat_map(|(m, _)| COLORS.iter().map(|(c, _, _)| drawing(m, c))).collect();
        assert_eq!(all.len(), 21, "one steel truck and four cars in five colours");
    }

    #[test]
    fn an_empty_answer_still_has_an_overview() {
        let sections = car(true).overview(&json!({}), &Value::Null);
        assert_eq!(sections.len(), 6);
        assert_eq!(sections[4].1[0].2, "Unavailable");
        let charging = car(true).overview(&json!({"charge_state": {"charging_state": "Charging", "charger_power": 11, "minutes_to_full_charge": 70}}), &json!({}));
        assert!(charging[1].1.iter().any(|line| line.2 == "1 h 10 min") && charging[1].1.iter().any(|line| line.2 == "11 kW"));
    }

    #[test]
    fn controls_are_unique() {
        let names: std::collections::HashSet<_> = CONTROLS.iter().flat_map(|c| [c.command, c.api]).collect();
        assert_eq!(names.len(), CONTROLS.len() * 2 - 1, "only honk has the same name on both sides");
    }
}
