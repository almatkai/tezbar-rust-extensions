//! What the data points of Tuya devices mean, and which device and change a sentence asks for.
use crate::kit::{array, number, text};
use serde_json::{json, Value};
use tezbar_port_kit::ui;

pub const LEVELS: [i32; 11] = [1, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100];
pub const BRIGHTNESS: [&str; 2] = ["bright_value_v2", "bright_value"];
pub const WARMTH: [&str; 2] = ["temp_value_v2", "temp_value"];
const LOW_BATTERY: &str = "Low battery";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Control,
    Sensor,
    Lock,
}

/// Data for the Tuya app only: codes for locks, records and other things nobody can read.
fn noise(point: &Value) -> bool {
    const CODES: [&str; 13] = [
        "unlock_method_create", "unlock_method_delete", "unlock_method_modify", "lock_record", "synch_method", "remote_no_dp_key",
        "record", "check_code_set", "ble_unlock_check", "remote_pd_setkey_check", "temporary_password_creat", "password", "rtc_lock",
    ];
    let code = text(point, "code");
    let timer = code.strip_prefix("countdown").is_some_and(|rest| rest.is_empty() || rest.strip_prefix('_').is_some_and(|n| n.parse::<u32>().is_ok()));
    CODES.contains(&code) || (timer && point["value"] == 0) || point["value"].as_str().is_some_and(encoded)
}

fn encoded(value: &str) -> bool {
    let body = value.strip_suffix("==").or(value.strip_suffix('=')).unwrap_or(value);
    body.len() >= 12 && body.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
}

pub fn is_switch(point: &Value) -> bool {
    point["value"].is_boolean() && text(point, "code").to_ascii_lowercase().starts_with("switch")
}

pub fn switches(device: &Value) -> Vec<&Value> {
    array(&device["status"]).iter().filter(|point| is_switch(point)).collect()
}

pub fn point<'a>(device: &'a Value, code: &str) -> &'a Value {
    array(&device["status"]).iter().find(|point| point["code"] == code).unwrap_or(&Value::Null)
}

pub fn first<'a>(device: &'a Value, codes: &[&str]) -> Option<&'a Value> {
    codes.iter().map(|code| point(device, code)).find(|point| !point.is_null())
}

pub fn readable(device: &Value) -> Vec<&Value> {
    array(&device["status"]).iter().filter(|point| !noise(point)).collect()
}

/// The choices of a data point that takes one of several words.
pub fn options(point: &Value) -> Vec<String> {
    let range = serde_json::from_str::<Value>(text(point, "values")).unwrap_or_default();
    array(&range["range"]).iter().filter_map(|o| Some(o.as_str()?.to_owned())).filter(|o| !o.is_empty()).take(60).collect()
}

/// What can be set, apart from how it is shown.
pub fn controls(device: &Value) -> Vec<&Value> {
    readable(device).into_iter().filter(|point| point["value"].is_boolean() || point["value"].is_number() || !options(point).is_empty()).collect()
}

/// Smallest, largest and step of a number.
fn range(point: &Value) -> (f64, f64, f64) {
    let given = serde_json::from_str::<Value>(text(point, "values")).unwrap_or_default();
    let (min, max) = (given["min"].as_f64().unwrap_or(0.0), given["max"].as_f64().unwrap_or(1000.0));
    if max > min { (min, max, given["step"].as_f64().filter(|step| *step > 0.0).unwrap_or(1.0)) } else { (0.0, 1000.0, 1.0) }
}

/// The value for a level, as a whole number the device takes.
pub fn level(point: &Value, percent: i32) -> Value {
    let (min, max, step) = range(point);
    let steps = ((max - min) * f64::from(percent) / 100.0 / step).round();
    let raw = (min + steps * step).round().clamp(min, max);
    format!("{raw:.0}").parse::<i64>().map_or(Value::Null, |raw| json!(raw))
}

pub fn percent(point: &Value) -> Option<f64> {
    let (min, max, _) = range(point);
    Some(((point["value"].as_f64()? - min) / (max - min) * 100.0).round().clamp(0.0, 100.0))
}

pub fn kind(device: &Value) -> Kind {
    const LOCKS: [&str; 9] = ["ms", "jtmspro", "videolock", "photolock", "bxx", "gyms", "hotelms", "mk", "small_lock"];
    const SIGNS: [&str; 5] = ["alarm_lock", "lock_motor_state", "manual_lock", "unlock_fingerprint", "reverse_lock"];
    if !switches(device).is_empty() {
        return Kind::Control;
    }
    let category = text(device, "category").to_lowercase();
    if LOCKS.contains(&category.as_str()) || category.contains("lock") || first(device, &SIGNS).is_some() { Kind::Lock } else { Kind::Sensor }
}

pub fn battery(device: &Value) -> Option<f64> {
    let codes = ["battery_percentage", "residual_electricity", "battery_percentage_1"];
    codes.iter().find_map(|code| point(device, code)["value"].as_f64().filter(|level| *level > 0.0)).or(match text(point(device, "battery_state"), "value") {
        "high" => Some(100.0),
        "middle" => Some(50.0),
        "low" => Some(10.0),
        _ => None,
    })
}

/// What needs attention. A lock keeps an old battery alarm, so the level of the battery decides.
pub fn alarms(device: &Value) -> Vec<&'static str> {
    let mut alarms = vec![];
    for point in array(&device["status"]) {
        match (text(point, "code"), text(point, "value")) {
            ("alarm_lock", "low_battery") if battery(device).is_none() => alarms.push(LOW_BATTERY),
            ("alarm_lock", "door_unclosed") => alarms.push("Door not closed"),
            ("alarm_lock", "sos") => alarms.push("SOS"),
            ("hijack", _) if point["value"] == true => alarms.push("Duress alarm"),
            _ => {}
        }
    }
    if battery(device).is_some_and(|level| level <= 20.0) {
        alarms.push(LOW_BATTERY);
    }
    alarms
}

pub fn attention(device: &Value) -> bool {
    !alarms(device).is_empty() || point(device, "doorcontact_state")["value"] == true
}

/// `va_temperature` as `Temperature`
fn words(code: &str) -> String {
    let words: Vec<&str> = code.split(['_', ' ']).filter(|word| !word.is_empty() && !word.eq_ignore_ascii_case("va")).collect();
    let line = ui::clean_line(&words.join(" "), 100);
    let mut letters = line.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

pub fn option_label(code: &str, option: &str) -> String {
    let label = match (code, option) {
        ("relay_status", "power_off") => "Stays off",
        ("relay_status", "power_on") => "Turns on",
        ("relay_status", "last" | "memory") => "Like before",
        ("battery_state", "middle") => "Medium",
        ("beep_volume", "mute") => "Muted",
        ("temp_unit_convert", "c") => "Celsius",
        ("temp_unit_convert", "f") => "Fahrenheit",
        ("alarm_lock", "wrong_finger") => "Wrong fingerprint",
        ("alarm_lock", "hijack") => "Duress alarm",
        ("alarm_lock", "doorbell") => "Doorbell rang",
        ("alarm_lock", "door_unclosed") => "Door not closed",
        ("alarm_lock", "sos") => "SOS",
        _ => return words(option),
    };
    label.into()
}

/// The name of a data point: the user's or the one of the maker, if there is a good one.
pub fn label(point: &Value) -> String {
    let (name, code) = (text(point, "name"), text(point, "code"));
    if !name.is_empty() && name != code {
        return name.into();
    }
    let label = match code {
        "residual_electricity" | "battery_percentage" | "battery_state" => "Battery",
        "va_temperature" | "temp_current" => "Temperature",
        "humidity_value" | "va_humidity" => "Humidity",
        "doorcontact_state" => "Contact",
        "lock_motor_state" => "Lock",
        "alarm_lock" => "Last Alarm",
        "relay_status" => "After Power Outage",
        "anti_lock_outside" => "Anti-Lock",
        "unlock_fingerprint" => "Fingerprint Unlocks",
        "unlock_password" => "Password Unlocks",
        "unlock_card" => "Card Unlocks",
        "unlock_ble" => "Bluetooth Unlocks",
        "unlock_app" => "App Unlocks",
        "unlock_phone_remote" => "Remote Unlocks",
        "unlock_temporary" => "Temporary Unlocks",
        "unlock_dynamic" => "Dynamic Unlocks",
        "unlock_request" => "Unlock Requests",
        "hijack" => "Duress",
        "beep_volume" => "Beep Volume",
        "manual_lock" => "Manual Lock",
        "reverse_lock" => "Reverse Lock",
        _ => return words(code),
    };
    label.into()
}

/// Whether to show degrees Fahrenheit. The setting wins over the device.
pub fn fahrenheit(device: &Value, setting: &str) -> bool {
    match setting {
        "c" | "f" => setting == "f",
        _ => point(device, "temp_unit_convert")["value"] == "f",
    }
}

pub fn shown(point: &Value, fahrenheit: bool) -> String {
    let (code, value) = (text(point, "code"), &point["value"]);
    if let Some(on) = value.as_bool() {
        let (yes, no) = match code {
            "doorcontact_state" => ("Open", "Closed"),
            "lock_motor_state" => ("Unlocked", "Locked"),
            "reverse_lock" | "anti_lock_outside" | "manual_lock" => ("Engaged", "Released"),
            "hijack" => ("Triggered", "Normal"),
            _ => ("On", "Off"),
        };
        return if on { yes } else { no }.into();
    }
    if let Some(option) = value.as_str() {
        return option_label(code, option);
    }
    let Some(amount) = value.as_f64() else { return String::new() };
    let plain = |amount: f64, unit: &str| if amount.fract() == 0.0 { format!("{amount:.0}{unit}") } else { format!("{amount:.1}{unit}") };
    match code {
        "va_temperature" | "temp_current" if fahrenheit => format!("{:.1}°F", amount / 10.0 * 1.8 + 32.0),
        "va_temperature" | "temp_current" => plain(amount / 10.0, "°C"),
        "va_humidity" | "humidity_value" | "battery_percentage" | "residual_electricity" => plain(amount, "%"),
        "cur_power" => plain(amount / 10.0, " W"),
        "cur_voltage" => plain(amount / 10.0, " V"),
        "cur_current" => plain(amount, " mA"),
        _ => value.to_string(),
    }
}

/// The state of a device in a few words.
pub fn summary(device: &Value, setting: &str) -> String {
    let unit = fahrenheit(device, setting);
    match kind(device) {
        Kind::Control => match switches(device).as_slice() {
            [only] => shown(only, unit),
            many => format!("{}/{} on", many.iter().filter(|point| point["value"] == true).count(), many.len()),
        },
        Kind::Lock => Some(shown(point(device, "lock_motor_state"), unit)).filter(|state| !state.is_empty()).unwrap_or("Locked".into()),
        Kind::Sensor => {
            let codes = ["doorcontact_state", "va_temperature", "temp_current", "humidity_value", "va_humidity"];
            codes.iter().map(|code| shown(point(device, code), unit)).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
        }
    }
}

/// Everything worth knowing in one line, for the menu.
pub fn line(device: &Value, setting: &str) -> String {
    let mut parts = vec![alarms(device).join(", "), summary(device, setting)];
    parts.extend(battery(device).map(|level| format!("{level:.0}%")));
    if device["online"] != true {
        parts.push("Offline".into());
    }
    parts.retain(|part| !part.is_empty());
    parts.join(" · ")
}

pub fn wanted(device: &Value, filter: &str) -> bool {
    let any = |on: bool| switches(device).iter().any(|point| point["value"] == on);
    match filter {
        "online" => device["online"] == true,
        "offline" => device["online"] != true,
        "on" => any(true),
        "off" => any(false),
        _ => true,
    }
}

/// Many products carry Chinese names for their functions; a label made of the code says more.
fn usable(name: &str) -> bool {
    !name.trim().is_empty() && !name.chars().any(|c| matches!(c, '\u{3400}'..='\u{9fff}' | '\u{3040}'..='\u{30ff}'))
}

/// A device as the cloud reports it, with the functions known for it and what the user gave it.
/// Keys and addresses are left out.
pub fn merge(new: &Value, old: &Value, functions: &[Value]) -> Value {
    let status = |new: &Value| {
        let code = text(new, "code");
        let function = functions.iter().find(|f| f["code"] == code).unwrap_or(&Value::Null);
        let old = point(old, code);
        let either = |field: &str| [function, new, old].iter().map(|from| &from[field]).find(|value| value.is_string()).cloned().unwrap_or_default();
        let name = [old, function].iter().map(|from| ui::clean_line(text(from, "name"), 200)).find(|name| usable(name));
        json!({"code": code, "value": new["value"], "type": either("type"), "values": either("values"), "name": name})
    };
    json!({
        "id": text(new, "id"),
        "name": Some(ui::clean_line(text(new, "name"), 200)).filter(|name| !name.is_empty()).unwrap_or("Unnamed Device".into()),
        "online": new["online"] == true,
        "category": ui::clean_line(text(new, "category"), 60),
        "product": ui::clean_line(text(new, "product_name"), 200),
        "added": number(&new["active_time"]),
        "pinned": old["pinned"] == true,
        "status": array(&new["status"]).iter().filter(|point| !text(point, "code").is_empty()).take(200).map(status).collect::<Vec<_>>(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Intent {
    On,
    Off,
    Stop,
    Toggle,
}

/// Longer phrases stand before their parts.
const PHRASES: [(&str, Intent); 20] = [
    ("switch off", Intent::Off), ("deactivate", Intent::Off), ("switch on", Intent::On), ("power off", Intent::Off),
    ("turn off", Intent::Off), ("power on", Intent::On), ("activate", Intent::On), ("turn on", Intent::On),
    ("disable", Intent::Off), ("enable", Intent::On), ("toggle", Intent::Toggle), ("start", Intent::On),
    ("close", Intent::Off), ("pause", Intent::Stop), ("open", Intent::On), ("shut", Intent::Off),
    ("stop", Intent::Stop), ("flip", Intent::Toggle), ("off", Intent::Off), ("on", Intent::On),
];

fn plain(value: &str) -> String {
    ui::clean_line(value, 300).to_lowercase()
}

/// One way to read the request: what to do with which name, and whether the name has to fit exactly.
pub type Reading = (Intent, String, bool);

/// The ways to read a request, the likeliest first.
pub fn read(query: &str, action: &str) -> Result<Vec<Reading>, String> {
    let (name, action) = (plain(query), plain(action));
    if name.is_empty() {
        return Err("Name a device to control".into());
    }
    if !action.is_empty() {
        let intent = PHRASES.iter().find(|(phrase, _)| *phrase == action).map(|(_, intent)| *intent);
        return intent.map(|intent| vec![(intent, name, false)]).ok_or_else(|| format!("“{action}” is not an action. Use on, off, stop or toggle."));
    }
    for (phrase, intent) in PHRASES {
        let front = name.strip_prefix(phrase).and_then(|rest| rest.strip_prefix(' '));
        let back = || name.strip_suffix(phrase).and_then(|rest| rest.strip_suffix(' '));
        if let Some(rest) = front.or_else(back).map(str::trim).filter(|rest| !rest.is_empty()) {
            // A device may be called “Pump Off Valve” or “Open Kitchen”.
            return Ok(vec![(Intent::Toggle, name.clone(), true), (intent, rest.to_owned(), false), (Intent::Toggle, name.clone(), false)]);
        }
    }
    Ok(vec![(Intent::Toggle, name, false)])
}

/// The first of several ways to compare that fits anything.
fn tier<'a, T>(all: &[&'a T], ways: &[&dyn Fn(&T) -> bool]) -> Vec<&'a T> {
    ways.iter().map(|way| all.iter().copied().filter(|one| way(one)).collect::<Vec<_>>()).find(|found| !found.is_empty()).unwrap_or_default()
}

fn devices_named<'a>(devices: &'a [Value], name: &str, exact: bool) -> Vec<&'a Value> {
    let called = |device: &Value| plain(text(device, "name"));
    let ways: [&dyn Fn(&Value) -> bool; 5] = [
        &|device| text(device, "id").eq_ignore_ascii_case(name),
        &|device| called(device) == name,
        &|device| called(device).starts_with(name),
        &|device| called(device).contains(name),
        &|device| name.contains(&called(device)),
    ];
    tier(&devices.iter().collect::<Vec<_>>(), if exact { &ways[..2] } else { &ways })
}

/// The device meant, and what to do with it. It has to be the only one that fits.
pub fn find<'a>(devices: &'a [Value], readings: &[Reading]) -> Result<(&'a Value, Intent), String> {
    for (intent, name, exact) in readings {
        if let [only] = devices_named(devices, name, *exact)[..] {
            return Ok((only, *intent));
        }
    }
    let name = readings.iter().find(|(_, _, exact)| !exact).map_or("", |(_, name, _)| name);
    let found = devices_named(devices, name, false);
    if found.is_empty() {
        return Err(format!("There is no device called “{name}”"));
    }
    let names: Vec<&str> = found.iter().take(4).map(|device| text(device, "name")).collect();
    let more = if found.len() > 4 { format!(" and {} more", found.len() - 4) } else { String::new() };
    Err(format!("“{name}” fits {} devices: {}{more}. Be more specific.", found.len(), names.join(", ")))
}

/// The data point to change and its new value, or why there is none.
pub fn resolve(device: &Value, intent: Intent, which: &str) -> Result<(String, Value), String> {
    let (name, switches, which) = (text(device, "name"), switches(device), plain(which));
    if switches.is_empty() {
        return resolve_option(device, intent);
    }
    let named = |points: &[&Value]| points.iter().map(|point| label(point)).collect::<Vec<_>>().join(", ");
    let found = match (switches.len(), which.is_empty()) {
        (1, true) => switches.clone(),
        (_, true) => return Err(format!("{name} has {} switches: {}. Say which one.", switches.len(), named(&switches))),
        _ => tier(&switches, &[
            &|point| plain(&label(point)) == which,
            &|point| text(point, "code").eq_ignore_ascii_case(&which),
            &|point| plain(&label(point)).contains(&which),
            &|point| text(point, "code").to_lowercase().contains(&which),
        ]),
    };
    let on = match (intent, &found[..]) {
        (Intent::Stop, _) => return Err(format!("{name} can only be turned on or off")),
        (_, []) => return Err(format!("{name} has no switch “{which}”. It has: {}.", named(&switches))),
        (_, [_, _, ..]) => return Err(format!("“{which}” fits {} switches of {name}: {}", found.len(), named(&found))),
        (Intent::Toggle, [only]) => only["value"] != true,
        (intent, _) => intent == Intent::On,
    };
    Ok((text(found[0], "code").into(), json!(on)))
}

/// Curtains and the like take words instead of on and off.
fn resolve_option(device: &Value, intent: Intent) -> Result<(String, Value), String> {
    let name = text(device, "name");
    let wanted: &[&str] = match intent {
        Intent::On => &["open", "on"],
        Intent::Off => &["close", "off"],
        Intent::Stop => &["stop", "pause"],
        Intent::Toggle => &[],
    };
    let points: Vec<&Value> = controls(device).into_iter().filter(|point| point["value"].is_string()).collect();
    for word in wanted {
        if let Some(point) = points.iter().find(|point| options(point).iter().any(|option| option == word)) {
            return Ok((text(point, "code").into(), json!(word)));
        }
    }
    let all: Vec<String> = points.iter().flat_map(|point| options(point).into_iter().map(|option| option_label(text(point, "code"), &option))).collect();
    Err(match (all.is_empty(), intent) {
        (true, _) => format!("{name} has nothing that can be switched like this"),
        (_, Intent::Toggle) => format!("{name} needs to be told what to do: {}", all.join(", ")),
        _ => format!("{name} cannot do that. It takes: {}", all.join(", ")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, category: &str, status: &[(&str, Value)]) -> Value {
        let status: Vec<Value> = status.iter().map(|(code, value)| json!({"code": code, "value": value})).collect();
        json!({"id": format!("id-{name}"), "name": name, "category": category, "online": true, "status": status})
    }

    #[test]
    fn kinds_and_summaries() {
        let plug = device("Plug", "cz", &[("switch_1", json!(true)), ("switch_2", json!(false)), ("cur_power", json!(125)), ("cur_voltage", json!(2300))]);
        assert_eq!((kind(&plug), summary(&plug, "")), (Kind::Control, "1/2 on".into()));
        assert_eq!((shown(point(&plug, "cur_power"), false), shown(point(&plug, "cur_voltage"), false)), ("12.5 W".into(), "230 V".into()));
        let climate = device("Climate", "wsdcg", &[("va_temperature", json!(215)), ("va_humidity", json!(40)), ("battery_state", json!("low"))]);
        assert_eq!((kind(&climate), line(&climate, "")), (Kind::Sensor, "Low battery · 21.5°C · 40% · 10%".into()));
        assert_eq!(summary(&climate, "f"), "70.7°F · 40%");
        let door = device("Door", "mcs", &[("doorcontact_state", json!(true))]);
        assert!(attention(&door) && alarms(&door).is_empty());
        let lock = device("Lock", "ms", &[("residual_electricity", json!(80)), ("alarm_lock", json!("low_battery")), ("lock_motor_state", json!(false))]);
        assert_eq!((kind(&lock), line(&lock, "")), (Kind::Lock, "Locked · 80%".into()));
        assert_eq!((kind(&json!(null)), summary(&json!({"status": [1, null]}), "")), (Kind::Sensor, String::new()));
    }

    #[test]
    fn secrets_and_noise_are_hidden() {
        let lock = device("Lock", "ms", &[("password", json!("1234")), ("countdown_1", json!(0)), ("countdown_1", json!(5)), ("scene", json!("AAAAAAAAAAAAAA==")), ("mode", json!("white"))]);
        assert_eq!(readable(&lock).iter().map(|p| shown(p, false)).collect::<Vec<_>>(), ["5", "White"]);
    }

    #[test]
    fn labels() {
        assert_eq!(["va_temperature", "switch_1", "va_humidity", "fan_speed"].map(|c| label(&json!({"code": c}))), ["Temperature", "Switch 1", "Humidity", "Fan speed"]);
        assert_eq!(label(&json!({"code": "switch_1", "name": "Desk"})), "Desk");
        let functions = [json!({"code": "a", "name": "开关", "values": "{}"}), json!({"code": "b", "name": "Mode", "type": "Enum"})];
        let old = json!({"pinned": true, "status": [{"code": "b", "name": "Mine"}]});
        let new = merge(&json!({"id": "x", "name": " A \n B", "local_key": "SECRET", "ip": "10.0.0.1", "status": [{"code": "a", "value": 1}, {"code": "b", "value": "x"}, 5]}), &old, &functions);
        assert_eq!((text(&new, "name"), &new["pinned"], &new["status"][0]["name"], &new["status"][1]["name"]), ("A B", &json!(true), &Value::Null, &json!("Mine")));
        assert!(!new.to_string().contains("SECRET") && !new.to_string().contains("10.0.0.1"));
        // Without the functions the ones known before stay.
        assert_eq!(merge(&json!({"status": [{"code": "b", "value": 1}]}), &new, &[])["status"][0]["type"], "Enum");
    }

    #[test]
    fn levels_follow_the_range_of_the_device() {
        let lamp = json!({"value": 505, "values": "{\"min\":10,\"max\":1000,\"scale\":0,\"step\":1}"});
        assert_eq!([1, 50, 100].map(|p| level(&lamp, p)), [json!(20), json!(505), json!(1000)]);
        assert_eq!(percent(&lamp), Some(50.0));
        assert_eq!(level(&json!({"values": "{\"min\":0,\"max\":100,\"step\":25}"}), 30), json!(25));
        for odd in ["", "junk", "{\"min\":5,\"max\":5}", "{\"step\":0}"] {
            assert_eq!(level(&json!({"values": odd}), 50), json!(500), "{odd}");
        }
    }

    #[test]
    fn sentences() {
        assert!(PHRASES.windows(2).all(|pair| pair[0].0.len() >= pair[1].0.len()));
        let lead = |query: &str| read(query, "").unwrap().into_iter().find(|(_, _, exact)| !exact).map(|(intent, name, _)| (intent, name)).unwrap();
        assert_eq!(lead("Turn ON  Kitchen Lamp"), (Intent::On, "kitchen lamp".into()));
        assert_eq!(lead("lamp off"), (Intent::Off, "lamp".into()));
        assert_eq!(lead("activate fan"), (Intent::On, "fan".into()));
        assert_eq!(lead("deactivate fan"), (Intent::Off, "fan".into()));
        assert_eq!(lead("lamp"), (Intent::Toggle, "lamp".into()));
        assert_eq!(lead("on"), (Intent::Toggle, "on".into()));
        assert_eq!(read("open door", "off").unwrap(), [(Intent::Off, "open door".into(), false)]);
        assert!(read(" ", "").is_err() && read("lamp", "explode").unwrap_err().contains("explode"));
    }

    #[test]
    fn only_one_device_may_fit() {
        let devices = ["Lamp", "Lamp Desk", "Open Kitchen", "Fan A", "Fan B"].map(|name| device(name, "", &[("switch", json!(false))]));
        let found = |query: &str| find(&devices, &read(query, "").unwrap()).map(|(device, intent)| (text(device, "name").to_owned(), intent));
        assert_eq!(found("turn on lamp"), Ok(("Lamp".into(), Intent::On)));
        assert_eq!(found("desk off"), Ok(("Lamp Desk".into(), Intent::Off)));
        assert_eq!(found("open kitchen"), Ok(("Open Kitchen".into(), Intent::Toggle)));
        assert_eq!(found("id-Fan A"), Ok(("Fan A".into(), Intent::Toggle)));
        assert!(found("fan on").unwrap_err().contains("Fan A, Fan B"));
        assert!(found("turn on garage").unwrap_err().contains("“garage”"));
    }

    #[test]
    fn requests_become_one_change() {
        let one = device("Lamp", "", &[("switch_led", json!(true)), ("bright_value", json!(5))]);
        assert_eq!(resolve(&one, Intent::Toggle, ""), Ok(("switch_led".into(), json!(false))));
        assert_eq!(resolve(&one, Intent::On, ""), Ok(("switch_led".into(), json!(true))));
        assert!(resolve(&one, Intent::Stop, "").is_err());
        let two = device("Strip", "", &[("switch_1", json!(true)), ("switch_2", json!(false))]);
        assert_eq!(resolve(&two, Intent::On, "Switch 2"), Ok(("switch_2".into(), json!(true))));
        for which in ["", "switch", "lamp"] {
            assert!(resolve(&two, Intent::On, which).unwrap_err().contains("Switch 1, Switch 2"), "{which}");
        }
        let mut curtain = device("Curtain", "cl", &[("control", json!("stop"))]);
        assert!(resolve(&curtain, Intent::On, "").is_err());
        curtain["status"][0]["values"] = json!("{\"range\":[\"open\",\"stop\",\"close\"]}");
        assert_eq!(resolve(&curtain, Intent::Off, ""), Ok(("control".into(), json!("close"))));
        assert!(resolve(&curtain, Intent::Toggle, "").unwrap_err().contains("Open, Stop, Close"));
    }
}
