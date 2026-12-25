//! Finding lights, on the network first and in the cloud for the rest, and giving them orders.
//!
//! A light is a JSON object: what it is (see `cloud::light`) plus `ip` when it was found on the
//! network, `paint` when its segments can be coloured there, and its state.
use super::{cloud::{Cloud, Trouble}, colors::{self, Rgb}, lan, State};
use crate::kit::{array, Fault};
use serde_json::{json, Value};
use std::{collections::BTreeMap, net::IpAddr, sync::{atomic::{AtomicU64, Ordering}, Mutex, MutexGuard}, time::{Duration, Instant}};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui::text;
use tokio::{task::JoinSet, time::sleep};

/// How long an order counts more than what is reported: the light and the cloud take a moment.
const LAN_PATIENCE: Duration = Duration::from_secs(2);
const CLOUD_PATIENCE: Duration = Duration::from_secs(15);

/// The last known states by id, and when an order changed them.
static KNOWN: Mutex<BTreeMap<String, (State, Option<Instant>)>> = Mutex::new(BTreeMap::new());

fn known() -> MutexGuard<'static, BTreeMap<String, (State, Option<Instant>)>> {
    KNOWN.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn key(light: &Value) -> String {
    text(light, "id").to_lowercase()
}

pub fn state(light: &Value) -> State {
    known().get(&key(light)).map(|(state, _)| *state).unwrap_or_default()
}

fn learn(id: &str, state: State, patience: Duration) {
    let mut known = known();
    let entry = known.entry(id.to_lowercase()).or_default();
    if entry.1.is_none_or(|ordered| ordered.elapsed() >= patience) {
        *entry = (state, None);
    }
}

fn ordered(light: &Value, change: impl FnOnce(&mut State)) {
    let mut known = known();
    let entry = known.entry(key(light)).or_default();
    change(&mut entry.0);
    entry.1 = Some(Instant::now());
}

fn ip(light: &Value) -> Option<IpAddr> {
    light["ip"].as_str()?.parse().ok()
}

/// Writes the known states into the lights.
pub fn show(lights: &mut Value) {
    for light in lights.as_array_mut().into_iter().flatten() {
        let state = state(light);
        light["on"] = json!(state.on);
        light["brightness"] = json!(state.brightness);
        light["color"] = json!(colors::hex(state.shown()));
        light["kelvin"] = json!(if state.color == 0 { state.kelvin } else { 0 });
    }
}

/// Adds what was found on the network to the lights the cloud knows.
fn attach(lights: &mut Vec<Value>, found: Vec<lan::Found>) {
    for found in found {
        let place = lights.iter().position(|light| text(light, "id").eq_ignore_ascii_case(&found.id)).unwrap_or_else(|| {
            lights.push(json!({"id": found.id, "name": found.model, "model": found.model, "segments": [], "snapshots": [], "music": []}));
            lights.len() - 1
        });
        let light = &mut lights[place];
        light["ip"] = json!(found.ip.to_string());
        light["levels"] = json!(true);
        light["group"] = json!(false);
        if !light["white"].is_array() {
            light["white"] = json!([2000, 9000]);
        }
        if let Some(count) = lan::segments(&found.model) {
            if array(&light["segments"]).is_empty() {
                light["segments"] = (0..count).collect();
            }
            light["paint"] = json!(array(&light["segments"]).iter().all(|segment| segment.as_u64().is_some_and(|segment| segment < 15)));
        }
        if let Some(state) = found.state {
            learn(&found.id, state, LAN_PATIENCE);
        }
    }
    lights.sort_by_cached_key(|light| text(light, "name").to_lowercase());
}

fn on_network(lights: &[Value]) -> Vec<lan::Found> {
    lights.iter().filter_map(|light| Some(lan::Found { id: text(light, "id").to_owned(), model: text(light, "model").to_owned(), ip: ip(light)?, state: None })).collect()
}

/// All lights, and what went wrong on the way.
pub async fn discover(cloud: Option<&Cloud>, wait: Duration) -> (Vec<Value>, Option<Fault>) {
    let from_cloud = async {
        match cloud {
            Some(cloud) => cloud.lights().await,
            None => Ok(vec![]),
        }
    };
    // With a cloud the first list need not wait for the network: lights that answer later switch over.
    let longest = if cloud.is_some() { wait.min(Duration::from_millis(1500)) } else { wait };
    let (from_cloud, from_lan) = tokio::join!(from_cloud, lan::look(vec![], longest, Duration::from_millis(700)));
    let (mut lights, mut trouble) = match from_cloud {
        Ok(lights) => (lights, None),
        Err(fault) => (vec![], Some(fault)),
    };
    match from_lan {
        Ok(found) => attach(&mut lights, found),
        Err(reason) if lights.is_empty() && trouble.is_none() => trouble = Some(Fault::titled("Network Search Failed", reason)),
        Err(_) => attach(&mut lights, vec![]),
    }
    if let Some(cloud) = cloud {
        read(cloud, lights.iter().filter(|light| light["ip"].is_null()).cloned().collect()).await;
    }
    (lights, trouble)
}

/// Asks the cloud for the state of these lights. One that does not answer keeps what is known.
async fn read(cloud: &Cloud, lights: Vec<Value>) {
    let (mut waiting, mut running) = (lights.into_iter(), JoinSet::new());
    loop {
        while running.len() < 6 {
            let Some(light) = waiting.next() else { break };
            let cloud = cloud.clone();
            running.spawn(async move { (cloud.state(&light).await, light) });
        }
        match running.join_next().await {
            Some(Ok((Ok(state), light))) => learn(text(&light, "id"), state, CLOUD_PATIENCE),
            Some(_) => {}
            None => return,
        }
    }
}

/// Asks the lights on the network again. `search` also gives new ones time to answer.
pub async fn update(lights: &mut Vec<Value>, search: bool) {
    let known = on_network(lights);
    if known.is_empty() && !search {
        return;
    }
    let quiet = Duration::from_millis(if search { 600 } else { 0 });
    // Without an answer the lights stay as they were.
    if let Ok(found) = lan::look(known, Duration::from_millis(800), quiet).await {
        attach(lights, found);
    }
}

pub enum Order {
    Power(bool),
    Brightness(u8),
    Color(Rgb),
    /// Slowly on the network, at once in the cloud.
    Fade(Rgb),
    White(u32),
    Snapshot(Value),
    Music(Value, u64),
}

fn need<'a>(cloud: Option<&'a Cloud>, light: &Value) -> Result<&'a Cloud, Fault> {
    cloud.filter(|_| light["cloud"].is_string()).ok_or_else(|| Fault::setup("Govee API Key Needed", "Only the Govee cloud can do this with this light. Enter an API key in the extension settings."))
}

/// Sends one order, once.
pub async fn send(ctx: &ExtensionContext, cloud: Option<&Cloud>, light: &Value, order: Order) -> Result<(), Fault> {
    let near = ip(light);
    let percent = |percent: u8| percent.clamp(1, 100);
    match (&order, near) {
        (Order::Power(on), Some(ip)) => lan::power(ip, *on).await?,
        (Order::Brightness(level), Some(ip)) => lan::brightness(ip, percent(*level)).await?,
        (Order::Color(color), Some(ip)) => lan::color(ip, *color).await?,
        (Order::Fade(color), Some(ip)) => lan::fade(ip, state(light).shown(), *color).await?,
        (Order::White(kelvin), Some(ip)) => lan::white(ip, *kelvin).await?,
        (Order::Power(on), None) => need(cloud, light)?.power(ctx, light, *on).await?,
        (Order::Brightness(level), None) => need(cloud, light)?.brightness(ctx, light, percent(*level)).await?,
        (Order::Color(color) | Order::Fade(color), None) => need(cloud, light)?.color(ctx, light, *color).await?,
        (Order::White(kelvin), None) => need(cloud, light)?.white(ctx, light, *kelvin).await?,
        (Order::Snapshot(value), _) => need(cloud, light)?.snapshot(ctx, light, value.clone()).await?,
        (Order::Music(mode, sensitivity), _) => need(cloud, light)?.music(ctx, light, mode.clone(), *sensitivity).await?,
    }
    ordered(light, |state| {
        match order {
            Order::Power(on) => state.on = on,
            Order::Brightness(level) => state.brightness = percent(level),
            Order::Color(color) | Order::Fade(color) => (state.color, state.kelvin) = (color, 0),
            Order::White(kelvin) => (state.color, state.kelvin) = (0, kelvin),
            Order::Snapshot(_) | Order::Music(..) => {}
        }
        // Everything but switching and dimming turns a light on.
        state.on |= near.is_none() && !matches!(order, Order::Power(_) | Order::Brightness(_)) || matches!(order, Order::Snapshot(_) | Order::Music(..));
    });
    Ok(())
}

/// Reads the state first, because the light may have been switched elsewhere.
pub async fn toggle(ctx: &ExtensionContext, cloud: Option<&Cloud>, light: &Value) -> Result<bool, Fault> {
    let mut one = vec![light.clone()];
    if light["ip"].is_string() {
        update(&mut one, false).await;
    } else if let Some(cloud) = cloud {
        read(cloud, one.clone()).await;
    }
    // The search may have found other lights as well, or a new address of this one.
    let light = one.iter().find(|found| key(found) == key(light)).unwrap_or(light);
    let on = !state(light).on;
    send(ctx, cloud, light, Order::Power(on)).await?;
    Ok(on)
}

/// Colouring segments through the cloud takes a while: one command for each colour.
#[derive(Clone)]
struct Job {
    number: u64,
    name: String,
    note: String,
    running: bool,
}

static JOBS: Mutex<BTreeMap<String, Job>> = Mutex::new(BTreeMap::new());

fn jobs() -> MutexGuard<'static, BTreeMap<String, Job>> {
    JOBS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// How far the colouring of a light is.
pub fn progress(light: &Value) -> Value {
    jobs().get(&key(light)).map(|job| json!(job.note)).unwrap_or_default()
}

/// Whether any light is still being coloured, and the lines for them.
pub fn running() -> Vec<String> {
    jobs().values().filter(|job| job.running).map(|job| format!("{}: {}", job.name, job.note)).collect()
}

/// Tells how a job is doing. `false` when a newer one has replaced it.
fn note(ctx: &ExtensionContext, id: &str, number: u64, note: String, running: bool) -> bool {
    let current = jobs().get_mut(id).filter(|job| job.number == number).map(|job| (job.note, job.running) = (note, running)).is_some();
    let _ = ctx.invalidate();
    current
}

async fn paint(ctx: &ExtensionContext, cloud: &Cloud, light: &Value, groups: &[(Rgb, Vec<u64>)], (label, number): (&str, u64)) -> Option<()> {
    let id = key(light);
    let say = |line: String, running: bool| note(ctx, &id, number, line, running).then_some(());
    let (mut done, mut waits) = (0, 0);
    while let Some((color, segments)) = groups.get(done) {
        say(format!("{label}: {done} of {} colors sent", groups.len()), true)?;
        match cloud.paint(ctx, light, *color, segments).await {
            Ok(()) => {
                done += 1;
                // Strips lose commands that come in a burst.
                sleep(Duration::from_millis(250)).await;
            }
            Err(Trouble::Limit(wait)) if waits < 2 => {
                waits += 1;
                let end = Instant::now() + Duration::from_millis(wait);
                loop {
                    let left = end.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    say(format!("{label}: {} of {} colors wait for Govee's limit, {} s", groups.len() - done, groups.len(), left.as_millis().div_ceil(1000)), true)?;
                    sleep(left.min(Duration::from_secs(5))).await;
                }
            }
            Err(trouble) => {
                let fault = Fault::from(trouble);
                return say(format!("{label} stopped after {done} of {} colors. {}", groups.len(), fault.message), false);
            }
        }
    }
    say(format!("{label} applied"), false)
}

/// Colours the segments of a light. The answer is `true` when the cloud is still at it.
pub async fn color_segments(ctx: &ExtensionContext, cloud: Option<&Cloud>, light: &Value, name: &str, (colors, blend): (&[Rgb], bool)) -> Result<bool, Fault> {
    static NUMBER: AtomicU64 = AtomicU64::new(1);
    let segments: Vec<u64> = array(&light["segments"]).iter().filter_map(Value::as_u64).collect();
    let plan = |most: usize| {
        let colors = &colors[..colors.len().min(most)];
        colors::groups(&if blend { colors::gradient(segments.len(), colors, most) } else { colors::split(segments.len(), colors) }, &segments)
    };
    let id = key(light);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    // From here on an older job for this light stops.
    jobs().insert(id.clone(), Job { number, name: name.to_owned(), note: String::new(), running: false });
    if let Some(ip) = ip(light).filter(|_| light["paint"] == true) {
        match lan::paint(ip, &plan(segments.len())).await {
            Ok(()) => return Ok(false),
            Err(_) if cloud.is_some() && light["cloud"].is_string() => {}
            Err(reason) => return Err(reason.into()),
        }
    }
    let cloud = need(cloud, light)?.clone();
    let (work, light, groups) = (ctx.clone(), light.clone(), plan(colors::MOST_BANDS));
    ctx.spawn(async move {
        let label = if blend { "Gradient" } else { "Split" };
        let _ = paint(&work, &cloud, &light, &groups, (label, number)).await;
    })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(id: &str, model: &str, state: Option<State>) -> lan::Found {
        lan::Found { id: id.into(), model: model.into(), ip: [10, 0, 0, 7].into(), state }
    }

    #[test]
    fn a_light_on_the_network_keeps_what_the_cloud_knows() {
        let mut lights = vec![json!({"id": "AA:01", "cloud": "AA:01", "name": "Desk", "model": "H61A2", "segments": [0, 1], "white": [2700, 6500], "snapshots": [["Red", 1]]})];
        let on = State { on: true, brightness: 30, color: 0, kelvin: 3000 };
        attach(&mut lights, vec![found("aa:01", "H61A2", Some(on)), found("BB:02", "H6072", None)]);
        assert_eq!(lights.len(), 2);
        assert_eq!((&lights[0]["name"], &lights[0]["ip"], &lights[0]["white"], &lights[0]["paint"]), (&json!("Desk"), &json!("10.0.0.7"), &json!([2700, 6500]), &json!(true)));
        assert_eq!((&lights[1]["name"], array(&lights[1]["segments"]).len(), &lights[1]["white"]), (&json!("H6072"), 8, &json!([2000, 9000])));
        let mut shown = json!(lights);
        show(&mut shown);
        assert_eq!((&shown[0]["on"], &shown[0]["kelvin"], &shown[1]["on"]), (&json!(true), &json!(3000), &json!(false)));
        assert_ne!(shown[0]["color"], "#000000", "a white light is not black");
    }

    #[test]
    fn an_order_counts_more_than_an_old_report() {
        let light = json!({"id": "CC:03"});
        ordered(&light, |state| state.on = true);
        learn("cc:03", State::default(), CLOUD_PATIENCE);
        assert!(state(&light).on);
        learn("cc:03", State::default(), Duration::ZERO);
        assert!(!state(&light).on);
    }
}
