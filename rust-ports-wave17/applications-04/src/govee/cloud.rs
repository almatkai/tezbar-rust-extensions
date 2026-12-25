//! Govee's cloud, for lights without "LAN Control" and for what only the cloud can do.
//!
//! It takes ten commands per light and minute. They are counted here, also across restarts, so that
//! the service does not have to refuse one.
use super::{colors::Rgb, State};
use crate::kit::{array, change, Fault};
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui::{clean_line, text}, web::{Reply, Request}};

const API: &str = "https://openapi.api.govee.com/router/api/v1";
const LIMITS: &str = "limits";
const PER_MINUTE: usize = 10;
const MINUTE: u64 = 60_000;
/// App groups. They are no lights of their own.
const GROUPS: [&str; 3] = ["BaseGroup", "SameModelGroup", "SameModeGroup"];

pub enum Trouble {
    /// The light has to wait this many milliseconds for its next command.
    Limit(u64),
    Other(Fault),
}

impl From<Fault> for Trouble {
    fn from(fault: Fault) -> Self {
        Self::Other(fault)
    }
}

impl From<Trouble> for Fault {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::Limit(wait) => Fault::titled("Too Many Commands", format!("Govee takes 10 commands per light and minute. Try again in {} seconds.", wait.div_ceil(1000))),
            Trouble::Other(fault) => fault,
        }
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as u64)
}

/// Counts one command of a light, or says how long it has to wait.
fn count(entry: &mut Value, now: u64) -> Result<(), u64> {
    let mut sent: Vec<u64> = array(&entry["sent"]).iter().filter_map(Value::as_u64).filter(|time| *time <= now && now - time < MINUTE).collect();
    let refused = entry["until"].as_u64().map_or(0, |until| until.saturating_sub(now)).min(MINUTE + 5000);
    let full = if sent.len() < PER_MINUTE { 0 } else { sent[sent.len() - PER_MINUTE] + MINUTE - now };
    let wait = refused.max(full);
    if wait == 0 {
        sent.push(now);
    }
    *entry = json!({"sent": sent, "until": if refused > 0 { now + refused } else { 0 }});
    if wait > 0 { Err(wait) } else { Ok(()) }
}

/// The service says when it takes commands again: as a date in seconds or milliseconds, or as the
/// seconds that are left.
fn reset(header: Option<&str>, now: u64) -> u64 {
    let Some(value) = header.and_then(|value| value.trim().parse::<f64>().ok()).filter(|value| *value > 0.0) else { return MINUTE };
    let now = now as f64;
    let left = if value > 1e12 { value - now } else if value > 1e9 { value * 1000.0 - now } else { value * 1000.0 };
    (left + 500.0).clamp(1000.0, 65_000.0) as u64
}

#[derive(Clone)]
pub struct Cloud {
    key: String,
}

impl Cloud {
    pub fn new(key: &str) -> Option<Self> {
        let key = key.trim();
        (!key.is_empty()).then(|| Self { key: key.to_owned() })
    }

    fn judge(&self, reply: &Reply) -> Result<Value, Trouble> {
        let body = reply.json().unwrap_or_default();
        let code = body["code"].as_u64().filter(|code| *code != 200);
        let status = if reply.ok() { code } else { Some(reply.status.into()) };
        let said = clean_line([text(&body, "message"), text(&body, "msg")].into_iter().find(|said| !said.is_empty()).unwrap_or_default(), 300).replace(&self.key, "…");
        Err(match status {
            None if body.is_object() => return Ok(body),
            None => Fault::titled("Unreadable Answer", "The Govee cloud sent something that is not valid JSON. Try again later.").into(),
            Some(401) => Fault::setup("Govee API Key Not Accepted", "Check the key in the extension settings.").into(),
            Some(429) => Trouble::Limit(reset(reply.header("API-RateLimit-Reset"), now())),
            Some(status) if said.is_empty() => Fault::titled("Govee Cloud Trouble", format!("The Govee cloud answered with code {status}. Try again later.")).into(),
            Some(_) => Fault::titled("Govee Cloud Refused", said).into(),
        })
    }

    async fn ask(&self, path: &str, body: Option<Value>) -> Result<Value, Trouble> {
        if !self.key.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(Fault::setup("Govee API Key Not Accepted", "The key contains characters that no key has. Paste it again in the extension settings.").into());
        }
        let url = format!("{API}{path}");
        let request = match body {
            Some(body) => Request::post(url, body),
            None => Request::get(url),
        };
        let reply = request.header("Govee-API-Key", &self.key).send().await.map_err(|error| Fault::titled("Govee Cloud Not Reached", error))?;
        self.judge(&reply)
    }

    pub async fn lights(&self) -> Result<Vec<Value>, Fault> {
        let answer = self.ask("/user/devices", None).await.map_err(|trouble| match trouble {
            Trouble::Limit(wait) => Fault::titled("Govee Cloud Is Busy", format!("Govee limits how often it can be asked. Try again in {} seconds.", wait.div_ceil(1000))),
            Trouble::Other(fault) => fault,
        })?;
        Ok(array(&answer["data"]).iter().filter_map(light).take(300).collect())
    }

    fn order(light: &Value, capability: Option<Value>) -> Value {
        let mut payload = json!({"sku": light["model"], "device": light["cloud"]});
        if let Some(capability) = capability {
            payload["capability"] = capability;
        }
        json!({"requestId": super::token(), "payload": payload})
    }

    pub async fn state(&self, light: &Value) -> Result<State, Fault> {
        Ok(state(&self.ask("/device/state", Some(Self::order(light, None))).await?))
    }

    async fn control(&self, ctx: &ExtensionContext, light: &Value, kind: &str, instance: &str, value: Value) -> Result<(), Trouble> {
        let id = text(light, "id").to_lowercase();
        let entry = id.clone();
        let counted = change(ctx, LIMITS, move |limits| {
            // Lights that rested for a minute need no entry.
            let time = now();
            if let Some(limits) = limits.as_object_mut() {
                limits.retain(|_, entry| entry["until"].as_u64().is_some_and(|until| until > time) || array(&entry["sent"]).iter().filter_map(Value::as_u64).any(|sent| time.saturating_sub(sent) < MINUTE));
            }
            Ok(count(&mut limits[entry], time))
        });
        counted.await.map_err(Fault::from)?.map_err(Trouble::Limit)?;
        let capability = json!({"type": format!("devices.capabilities.{kind}"), "instance": instance, "value": value});
        let answer = self.ask("/device/control", Some(Self::order(light, Some(capability)))).await;
        if let Err(Trouble::Limit(wait)) = answer {
            change(ctx, LIMITS, move |limits| {
                limits[id]["until"] = json!(now() + wait);
                Ok(())
            })
            .await
            .map_err(Fault::from)?;
        }
        answer.map(drop)
    }

    pub async fn power(&self, ctx: &ExtensionContext, light: &Value, on: bool) -> Result<(), Trouble> {
        self.control(ctx, light, "on_off", "powerSwitch", json!(u8::from(on))).await
    }

    pub async fn brightness(&self, ctx: &ExtensionContext, light: &Value, percent: u8) -> Result<(), Trouble> {
        self.control(ctx, light, "range", "brightness", json!(percent)).await
    }

    pub async fn color(&self, ctx: &ExtensionContext, light: &Value, color: Rgb) -> Result<(), Trouble> {
        self.control(ctx, light, "color_setting", "colorRgb", json!(color)).await
    }

    pub async fn white(&self, ctx: &ExtensionContext, light: &Value, kelvin: u32) -> Result<(), Trouble> {
        self.control(ctx, light, "color_setting", "colorTemperatureK", json!(kelvin)).await
    }

    pub async fn snapshot(&self, ctx: &ExtensionContext, light: &Value, value: Value) -> Result<(), Trouble> {
        self.control(ctx, light, "dynamic_scene", "snapshot", value).await
    }

    pub async fn music(&self, ctx: &ExtensionContext, light: &Value, mode: Value, sensitivity: u64) -> Result<(), Trouble> {
        self.control(ctx, light, "music_setting", "musicMode", json!({"musicMode": mode, "sensitivity": sensitivity})).await
    }

    pub async fn paint(&self, ctx: &ExtensionContext, light: &Value, color: Rgb, segments: &[u64]) -> Result<(), Trouble> {
        self.control(ctx, light, "segment_color_setting", "segmentedColorRgb", json!({"segment": segments, "rgb": color})).await
    }
}

/// `[name, value]` of the choices a light offers.
fn choices(options: &Value) -> Value {
    let choice = |option: &Value| Some(json!([clean_line(text(option, "name"), 200), option["value"]])).filter(|choice| choice[0] != "" && !choice[1].is_null());
    array(options).iter().filter_map(choice).take(200).collect()
}

/// What the extension needs to know about a light. Things without a switch or a colour are no lights.
fn light(raw: &Value) -> Option<Value> {
    let part = |instance: &str| array(&raw["capabilities"]).iter().find(|part| part["instance"] == instance).map_or(&Value::Null, |part| &part["parameters"]);
    let has = |instance: &str| array(&raw["capabilities"]).iter().any(|part| part["instance"] == instance);
    let field = |instance: &str, name: &str| array(&part(instance)["fields"]).iter().find(|field| field["fieldName"] == name).cloned().unwrap_or_default();
    let (id, model) = (text(raw, "device"), clean_line(text(raw, "sku"), 40));
    if id.is_empty() || id.len() > 200 || model.is_empty() || !(has("powerSwitch") || has("colorRgb")) {
        return None;
    }
    let group = GROUPS.contains(&model.as_str()) || model.starts_with("DreamView");
    let segment = field("segmentedColorRgb", "segment");
    let segments: Vec<u64> = match (segment["elementRange"]["min"].as_u64(), segment["elementRange"]["max"].as_u64()) {
        (Some(first), Some(last)) => (first..=last).take(200).collect(),
        _ => array(&segment["options"]).iter().filter_map(|option| option["value"].as_u64()).take(200).collect(),
    };
    let range = &part("colorTemperatureK")["range"];
    let white = range["min"].as_u64().zip(range["max"].as_u64()).filter(|(min, max)| min <= max && *max <= 40_000);
    let name = clean_line(text(raw, "deviceName"), 200);
    Some(json!({
        "id": id, "cloud": id, "name": if name.is_empty() { &model } else { &name }, "model": model, "group": group,
        "levels": !group && has("brightness") && has("colorRgb"),
        "segments": segments, "white": white,
        "snapshots": choices(&part("snapshot")["options"]), "music": choices(&field("musicMode", "musicMode")["options"]),
    }))
}

fn state(answer: &Value) -> State {
    let mut state = State::default();
    for part in array(&answer["payload"]["capabilities"]) {
        let Some(value) = part["state"]["value"].as_u64().and_then(|value| u32::try_from(value).ok()) else { continue };
        match text(part, "instance") {
            "powerSwitch" => state.on = value == 1,
            "brightness" => state.brightness = value.min(100) as u8,
            "colorRgb" => state.color = value & 0xFF_FFFF,
            "colorTemperatureK" => state.kelvin = value,
            _ => {}
        }
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_commands_a_minute() {
        let (mut entry, start) = (Value::Null, 1_000_000);
        for number in 0..10 {
            assert_eq!(count(&mut entry, start + number), Ok(()));
        }
        assert_eq!(count(&mut entry, start + 1000), Err(59_000));
        assert_eq!(count(&mut entry, start + 60_000), Ok(()), "the first one is a minute old");
        assert_eq!(count(&mut entry, start + 60_000), Err(1));
        // The clock was set back.
        assert_eq!(count(&mut entry, 5), Ok(()));
    }

    #[test]
    fn a_refusal_blocks_until_its_time() {
        let mut entry = json!({"until": 9000});
        assert_eq!(count(&mut entry, 1000), Err(8000));
        assert_eq!(count(&mut entry, 9000), Ok(()));
        assert_eq!(count(&mut json!({"until": u64::MAX}), 0), Err(65_000), "never longer than that");
        assert_eq!(count(&mut json!({"sent": "x", "until": []}), 0), Ok(()));
    }

    #[test]
    fn every_way_to_name_the_reset_is_read() {
        let now = 1_700_000_000_000;
        assert_eq!(reset(Some("1700000020000"), now), 20_500);
        assert_eq!(reset(Some("1700000020"), now), 20_500);
        assert_eq!(reset(Some("7"), now), 7500);
        assert_eq!((reset(None, now), reset(Some("soon"), now), reset(Some("-3"), now)), (60_000, 60_000, 60_000));
        assert_eq!((reset(Some("1600000000"), now), reset(Some("9999"), now), reset(Some("inf"), now)), (1000, 65_000, 65_000));
    }

    #[test]
    fn answers_become_reasons() {
        let cloud = Cloud::new(" secret ").unwrap();
        let judge = |status, body: &str| cloud.judge(&Reply { status, headers: Default::default(), body: body.into() });
        let fault = |status, body: &str| Fault::from(judge(status, body).err().unwrap());
        assert!(judge(200, r#"{"code":200}"#).is_ok());
        assert!(fault(401, "").settings && fault(200, r#"{"code":401}"#).settings);
        assert_eq!(fault(200, r#"{"code":400,"msg":"no secret here"}"#).message, "no … here");
        assert!(fault(500, "<html>").message.contains("500") && fault(200, "<html>").message.contains("JSON"));
        assert!(fault(429, "").message.contains("60 seconds"));
        assert!(Cloud::new("  ").is_none());
    }

    #[test]
    fn lights_are_read_from_their_abilities() {
        let raw = json!({"sku": "H6072", "device": "AA", "deviceName": "Lamp", "capabilities": [
            {"instance": "powerSwitch"}, {"instance": "brightness"}, {"instance": "colorRgb"},
            {"instance": "colorTemperatureK", "parameters": {"range": {"min": 2000, "max": 6500}}},
            {"instance": "segmentedColorRgb", "parameters": {"fields": [{"fieldName": "segment", "elementRange": {"min": 0, "max": 3}}]}},
            {"instance": "snapshot", "parameters": {"options": [{"name": "Red", "value": 7}, {"name": ""}]}},
            {"instance": "musicMode", "parameters": {"fields": [{"fieldName": "musicMode", "options": [{"name": "Calm", "value": 2}]}]}},
        ]});
        let known = light(&raw).unwrap();
        assert_eq!((&known["segments"], &known["white"], &known["levels"]), (&json!([0, 1, 2, 3]), &json!([2000, 6500]), &json!(true)));
        assert_eq!((&known["snapshots"], &known["music"]), (&json!([["Red", 7]]), &json!([["Calm", 2]])));
        assert!(light(&json!({"sku": "H5179", "device": "BB", "capabilities": [{"instance": "sensorTemperature"}]})).is_none());
        let group = light(&json!({"sku": "SameModelGroup", "device": "7", "capabilities": raw["capabilities"]})).unwrap();
        assert_eq!((&group["levels"], &group["name"]), (&json!(false), &json!("SameModelGroup")));
        assert!(light(&json!(5)).is_none());
        let endless = json!({"sku": "X", "device": "1", "capabilities": [{"instance": "powerSwitch"}, {"instance": "segmentedColorRgb", "parameters": {"fields": [{"fieldName": "segment", "elementRange": {"min": 0, "max": u64::MAX}}]}}]});
        assert_eq!(array(&light(&endless).unwrap()["segments"]).len(), 200);
    }

    #[test]
    fn states_are_read() {
        let parts = json!({"payload": {"capabilities": [{"instance": "powerSwitch", "state": {"value": 1}}, {"instance": "brightness", "state": {"value": 40}}, {"instance": "colorRgb", "state": {"value": 0xFF0000}}, {"instance": "online", "state": {"value": true}}]}});
        let state = state(&parts);
        assert_eq!((state.on, state.brightness, state.color, state.kelvin), (true, 40, 0xFF0000, 0));
    }
}
