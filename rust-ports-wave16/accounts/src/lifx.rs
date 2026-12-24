//! LIFX lamps through the LIFX cloud.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Request}};

const API: &str = "https://api.lifx.com/v1";
const SERVICE: &str = "LIFX";
const TOKENS: (&str, &str) = ("Open LIFX Tokens", "https://cloud.lifx.com/settings");
const COOLEST: f64 = 9000.0;
const WARMEST: f64 = 1500.0;
const COLORS: [(&str, &str); 14] = [
    ("Red", "#ff0000"), ("Orange", "#ff8000"), ("Amber", "#ffbf00"), ("Yellow", "#ffff00"), ("Lime", "#80ff00"),
    ("Green", "#00ff00"), ("Mint", "#00ff99"), ("Cyan", "#00ffff"), ("Sky Blue", "#0099ff"), ("Blue", "#0000ff"),
    ("Violet", "#7f00ff"), ("Magenta", "#ff00ff"), ("Pink", "#ff4da6"), ("White", "#ffffff"),
];
const WHITES: [(u32, &str); 7] =
    [(2500, "Candle"), (2700, "Warm"), (3200, "Soft"), (4000, "Neutral"), (5000, "Cool"), (6500, "Daylight"), (9000, "Blue Ice")];

struct Lifx<'a> {
    token: &'a str,
    command: &'a str,
    /// Seconds one round of the Move effect takes.
    period: f64,
}

/// How many lamps did what was asked, and what the others said.
#[derive(Debug, PartialEq)]
struct Outcome {
    done: usize,
    failed: Vec<String>,
}

fn outcome(answer: &Value) -> Outcome {
    let (mut done, mut failed) = (0, vec![]);
    for result in kit::array(&answer["results"]) {
        match text(result, "status") {
            "ok" => done += 1,
            status => {
                let label = ui::clean_line(text(result, "label"), 80);
                let why = match status {
                    "offline" => "is offline",
                    "timed_out" => "did not answer in time",
                    _ => "did not accept this",
                };
                failed.push(format!("{} {why}", if label.is_empty() { "A light" } else { &label }));
            }
        }
    }
    Outcome { done, failed }
}

impl Lifx<'_> {
    fn check(&self, status: u16) -> Result<(), Fault> {
        if self.token.is_empty() {
            return Err(Fault::setup("Add Your LIFX Token", "Create a token in the LIFX Cloud settings and paste it in the extension settings.", Some(TOKENS)));
        }
        if status == 401 {
            return Err(Fault::setup("Token Refused", "LIFX did not accept the token. Check it in the extension settings.", Some(TOKENS)));
        }
        Ok(())
    }

    async fn get(&self, path: &str) -> Result<Vec<Value>, Fault> {
        self.check(0)?;
        let url = format!("{API}{path}");
        let reply = kit::read(|| Request::get(url.as_str()).bearer(self.token)).await?;
        self.check(reply.status)?;
        Ok(kit::judge(reply, SERVICE)?.as_array().cloned().unwrap_or_default())
    }

    async fn change(&self, method: Method, path: &str, body: Value) -> Result<Outcome, Fault> {
        self.check(0)?;
        let request = Request::new(method, format!("{API}{path}")).body(Body::Json(body)).bearer(self.token);
        let reply = kit::write(request).await?;
        self.check(reply.status)?;
        if reply.status == 404 {
            return Err(Fault::titled("No Lights", "LIFX found no light for this. Refresh to see the current lights."));
        }
        let done = outcome(&kit::judge(reply, SERVICE)?);
        if done.done == 0 {
            let why = if done.failed.is_empty() { "No light answered.".to_owned() } else { format!("{}.", done.failed.join(", ")) };
            return Err(Fault::titled("Nothing Changed", why));
        }
        Ok(done)
    }

    async fn state(&self, id: &str, body: Value) -> Result<Outcome, Fault> {
        self.change(Method::PUT, &format!("/lights/{}/state", selector(id)), body).await
    }

    async fn power(&self, on: bool) -> Result<String, Fault> {
        let done = self.state("all", json!({"power": if on { "on" } else { "off" }})).await?;
        let mut said = format!("Turned {} {} light{}", if on { "on" } else { "off" }, done.done, if done.done == 1 { "" } else { "s" });
        if !done.failed.is_empty() {
            said.push_str(&format!("; {}", done.failed.join(", ")));
        }
        Ok(said)
    }
}

fn selector(id: &str) -> String {
    if id == "all" { id.into() } else { format!("id:{}", sdk::encode_component(id)) }
}

/// `#rrggbb` from what the user typed.
fn hex_color(raw: &str) -> Option<String> {
    let digits = raw.trim().trim_start_matches('#').to_lowercase();
    let valid = matches!(digits.len(), 3 | 6) && digits.bytes().all(|b| b.is_ascii_hexdigit());
    valid.then(|| if digits.len() == 3 { format!("#{}", digits.chars().flat_map(|c| [c, c]).collect::<String>()) } else { format!("#{digits}") })
}

fn brightness_after(now: &Value, step: f64) -> f64 {
    ((kit::number(now).unwrap_or_default() + step).clamp(0.01, 1.0) * 100.0).round() / 100.0
}

/// The next color temperature inside what this lamp can do.
fn kelvin_after(light: &Value, step: f64) -> f64 {
    let able = &light["product"]["capabilities"];
    let low = kit::number(&able["min_kelvin"]).unwrap_or(2500.0).clamp(WARMEST, COOLEST);
    let high = kit::number(&able["max_kelvin"]).unwrap_or(COOLEST).clamp(low, COOLEST);
    (kit::number(&light["color"]["kelvin"]).unwrap_or(3500.0) + step).clamp(low, high).round()
}

/// The color of the lamp for its icon.
fn tint(light: &Value) -> String {
    if light["power"] != "on" || light["connected"] == false {
        return "secondary".into();
    }
    let saturation = kit::number(&light["color"]["saturation"]).unwrap_or_default().clamp(0.0, 1.0);
    let hue = kit::number(&light["color"]["hue"]).unwrap_or_default().rem_euclid(360.0);
    let channel = |shift: f64| {
        let place = (shift + hue / 60.0).rem_euclid(6.0);
        let full = (1.0 - saturation * place.min(4.0 - place).clamp(0.0, 1.0)) * 255.0;
        full.round() as u8
    };
    format!("#{:02x}{:02x}{:02x}", channel(5.0), channel(3.0), channel(1.0))
}

impl App for Lifx<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.command, "details": false})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "index" => {
                let mut lights = self.get("/lights/all").await?;
                lights.truncate(kit::ROWS);
                screen["lights"] = json!(lights);
            }
            "viewScenes" => {
                let mut scenes = self.get("/scenes").await?;
                scenes.truncate(kit::ROWS);
                screen["scenes"] = json!(scenes);
            }
            "viewEffects" => self.check(0)?,
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "viewScenes" => scenes(screen, view),
            "viewEffects" => effects(view),
            "brightness" | "color" | "white" => choices(screen, view),
            "custom" => {
                let submit = view.submit("Set Color", "custom", Value::Null);
                let field = kit::field("TextField", "hex", "Color", screen, json!(""), json!({"required": true, "placeholder": "#ff8800"}));
                Page::new("Custom Color", kit::form(vec![field], vec![submit]))
            }
            _ => lights(screen, view),
        }
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let id = text(&data, "id");
        let label = text(&data, "label").to_owned();
        match verb {
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                Ok(After::Redraw)
            }
            "toggle" => {
                self.change(Method::POST, &format!("/lights/{}/toggle", selector(id)), json!({"duration": 1})).await?;
                Ok(After::Changed("Light Switched".into(), label))
            }
            "clean" => {
                self.change(Method::POST, &format!("/lights/{}/clean", selector(id)), json!({})).await?;
                Ok(After::Changed("Cleaning Started".into(), label))
            }
            "state" => {
                self.state(id, data["body"].clone()).await?;
                let said = text(&data, "said").to_owned();
                // A choice was made on its own screen; the list is below it.
                Ok(if data["picked"] == true { After::Done(said, label) } else { After::Changed(said, label) })
            }
            "custom" => {
                let Some(color) = hex_color(text(&payload["formValues"], "hex")) else {
                    return Err(kit::invalid(screen, payload, &[("hex", "Enter a color such as #ff8800".into())]));
                };
                kit::typed(screen, payload);
                self.state(text(&screen["light"], "id"), json!({"color": color})).await?;
                Ok(After::Said("Color Set".into(), color))
            }
            "effect" => {
                let direction = text(&data, "direction");
                let (path, body) = if direction == "off" {
                    ("off", json!({"power_off": false}))
                } else {
                    ("move", json!({"direction": direction, "period": self.period, "power_on": true}))
                };
                let done = self.change(Method::POST, &format!("/lights/{}/effects/{path}", selector(id)), body).await?;
                Ok(After::Said(if path == "off" { "Effect Stopped" } else { "Effect Started" }.into(), done.failed.join(", ")))
            }
            "scene" => {
                let done = self.change(Method::PUT, &format!("/scenes/scene_id:{}/activate", sdk::encode_component(id)), json!({"duration": 3})).await?;
                let said = if done.failed.is_empty() { label } else { format!("{label}; {}", done.failed.join(", ")) };
                Ok(After::Said("Scene Set".into(), said))
            }
            _ => Ok(After::Redraw),
        }
    }
}

fn effect_actions(id: &str, label: &str, view: &mut View) -> Vec<String> {
    [("Move Forward", "forward"), ("Move Backward", "backward"), ("Turn Off Effect", "off")]
        .map(|(title, direction)| view.action(title, "effect", json!({"id": id, "label": label, "direction": direction})))
        .into()
}

fn lights(screen: &Value, view: &mut View) -> Page {
    let details = screen["details"] == true;
    let refresh = kit::refresh(view);
    let all = kit::array(&screen["lights"]);
    if all.is_empty() {
        let empty = ui::empty("List.EmptyView", "No Lights", "This LIFX account has no lights. Add them in the LIFX app first.", &[refresh]);
        return Page::new("Lights", kit::list(vec![empty], json!({})));
    }
    let toggle = view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null);
    let rows = all.iter().map(|light| lamp(light, details, [&toggle, &refresh], view)).collect();
    Page::new("Lights", kit::list(rows, json!({"isShowingDetail": details, "searchBarPlaceholder": "Search lights"})))
}

fn lamp(light: &Value, details: bool, common: [&String; 2], view: &mut View) -> Value {
    let (id, label, group) = (text(light, "id"), text(light, "label"), text(&light["group"], "name"));
    let (on, online) = (light["power"] == "on", light["connected"] != false);
    let product = &light["product"];
    let able = |name: &str| product["capabilities"][name] == true;
    let set = |body: Value, said: &str| json!({"id": id, "label": label, "body": body, "said": said});
    let mut actions = vec![view.action(if on { "Turn Off" } else { "Turn On" }, "toggle", json!({"id": id, "label": label}))];
    let choose = |kind: &str| json!({"kind": kind, "light": {"id": id, "label": label}});
    actions.push(view.action("Set Brightness", "push", choose("brightness")));
    for (title, step) in [("Increase Brightness", 0.1), ("Decrease Brightness", -0.1)] {
        let next = brightness_after(&light["brightness"], step);
        actions.push(view.action(title, "state", set(json!({"brightness": next}), &format!("Brightness {:.0}%", next * 100.0))));
    }
    if able("has_color") {
        actions.push(view.action("Set Color", "push", choose("color")));
        actions.push(view.action("Set Custom Color", "push", choose("custom")));
    }
    if able("has_variable_color_temp") || able("has_color") {
        actions.push(view.action("Set Color Temperature", "push", choose("white")));
        for (title, step) in [("Make Cooler", 1000.0), ("Make Warmer", -1000.0)] {
            let next = kelvin_after(light, step);
            actions.push(view.action(title, "state", set(json!({"color": format!("kelvin:{next:.0}")}), &format!("Color Temperature {next:.0} K"))));
        }
    }
    if able("has_multizone") {
        actions.extend(effect_actions(id, label, view));
    }
    if able("has_hev") {
        actions.push(view.action("Start Cleaning", "clean", json!({"id": id, "label": label})));
    }
    actions.extend(common.map(String::to_owned));
    let bright = kit::number(&light["brightness"]).unwrap_or_default() * 100.0;
    let status = if !online { kit::tag("Offline", "red") } else if on { kit::tag("On", "green") } else { kit::tag("Off", "secondary") };
    let accessories = if details { vec![status] } else { vec![kit::note(format!("{bright:.0}%")), status] };
    let mut item = Row {
        id, title: label, subtitle: group, icon: kit::icon("light-bulb", &tint(light)), accessories,
        keywords: vec![group.to_owned(), text(product, "name").to_owned()], actions,
    }
    .build();
    if details {
        let color = &light["color"];
        let rows = [
            ("Model", text(product, "name").to_owned()),
            ("Power", if on { "On" } else { "Off" }.to_owned()),
            ("Brightness", format!("{bright:.0}%")),
            ("Hue", kit::number(&color["hue"]).map(|hue| format!("{hue:.0}°")).unwrap_or_default()),
            ("Saturation", kit::number(&color["saturation"]).map(|s| format!("{:.0}%", s * 100.0)).unwrap_or_default()),
            ("Color Temperature", kit::number(&color["kelvin"]).map(|k| format!("{k:.0} K")).unwrap_or_default()),
            ("Group", group.to_owned()),
            ("Location", text(&light["location"], "name").to_owned()),
            ("Last Seen", kit::moment(text(light, "last_seen"), "%-d %b %Y, %H:%M")),
            ("Connection", if online { "Online" } else { "Offline" }.to_owned()),
            ("ID", id.to_owned()),
        ];
        kit::aside(&mut item, "", &rows);
    }
    item
}

/// Brightness, color or white tone for one lamp.
fn choices(screen: &Value, view: &mut View) -> Page {
    let light = &screen["light"];
    let options: Vec<(String, Value, Value)> = match text(screen, "kind") {
        "brightness" => (1..=10).rev().map(|step| (format!("{}%", step * 10), json!({"brightness": f64::from(step) / 10.0}), kit::icon("sun", "yellow"))).collect(),
        "color" => COLORS.iter().map(|(name, hex)| ((*name).to_owned(), json!({"color": hex}), kit::icon("circle-filled", hex))).collect(),
        _ => WHITES.iter().map(|(kelvin, name)| (format!("{kelvin} K, {name}"), json!({"color": format!("kelvin:{kelvin}")}), kit::icon("temperature", "orange"))).collect(),
    };
    let rows = options
        .into_iter()
        .map(|(title, body, icon)| {
            let data = json!({"id": light["id"], "label": light["label"], "body": body, "said": format!("Set to {title}"), "picked": true});
            let actions = vec![view.action("Set", "state", data)];
            Row { id: &title, title: &title, icon, actions, ..Row::default() }.build()
        })
        .collect();
    Page::new(text(light, "label"), kit::list(rows, json!({})))
}

fn effects(view: &mut View) -> Page {
    let mut actions = effect_actions("all", "", view);
    let off = actions.split_off(2);
    let moving = [actions, off.clone()].concat();
    let rows = vec![
        Row { id: "move", title: "Move", subtitle: "Colors travel along light strips and beams", icon: kit::icon("arrow-right", "blue"), actions: moving, ..Row::default() }.build(),
        Row { id: "off", title: "Turn Off Effects", subtitle: "On all lights", icon: kit::icon("stop", "red"), actions: off, ..Row::default() }.build(),
    ];
    Page::new("Effects", kit::list(rows, json!({"searchBarPlaceholder": "Search effects"})))
}

fn scenes(screen: &Value, view: &mut View) -> Page {
    let refresh = kit::refresh(view);
    let mut rows: Vec<Value> = kit::array(&screen["scenes"])
        .iter()
        .map(|scene| {
            let (id, name) = (text(scene, "uuid"), text(scene, "name"));
            let count = kit::array(&scene["states"]).len();
            let actions = vec![view.action("Set Scene", "scene", json!({"id": id, "label": name})), refresh.clone()];
            let accessories = vec![kit::note(format!("{count} light{}", if count == 1 { "" } else { "s" }))];
            Row { id, title: name, icon: kit::icon("image", "purple"), accessories, actions, ..Row::default() }.build()
        })
        .collect();
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No Scenes", "Create scenes in the LIFX app, then refresh.", &[refresh]));
    }
    Page::new("Scenes", kit::list(rows, json!({"searchBarPlaceholder": "Search scenes"})))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let period = kit::number(&preferences["move_effect_period"]).filter(|seconds| *seconds > 0.0).unwrap_or(3.0).clamp(0.1, 3600.0);
    let app = Lifx { token: text(preferences, "lifx_token").trim(), command, period };
    if !matches!(command, "turnOnAllLights" | "turnOffAllLights") {
        return kit::serve(&app, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    Ok(sdk::no_view(&app.power(command == "turnOnAllLights").await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_are_counted() {
        let answer = json!({"results": [{"status": "ok"}, {"status": "offline", "label": "Кухня"}, {"status": "timed_out"}]});
        assert_eq!(outcome(&answer), Outcome { done: 1, failed: vec!["Кухня is offline".into(), "A light did not answer in time".into()] });
        assert_eq!(outcome(&json!("x")), Outcome { done: 0, failed: vec![] });
    }

    #[test]
    fn colors_can_be_typed() {
        assert_eq!((hex_color(" #FF8800 "), hex_color("f80")), (Some("#ff8800".into()), Some("#ff8800".into())));
        for bad in ["", "#", "red", "12345", "красный", "😀😀"] {
            assert_eq!(hex_color(bad), None, "{bad}");
        }
    }

    #[test]
    fn steps_stay_in_range() {
        assert_eq!((brightness_after(&json!(0.95), 0.1), brightness_after(&json!(0.05), -0.1), brightness_after(&json!(0.3), 0.1)), (1.0, 0.01, 0.4));
        let lamp = |kelvin: u32| json!({"color": {"kelvin": kelvin}, "product": {"capabilities": {"min_kelvin": 2700, "max_kelvin": 6500}}});
        assert_eq!((kelvin_after(&lamp(3000), -1000.0), kelvin_after(&lamp(6000), 1000.0), kelvin_after(&json!({}), 1000.0)), (2700.0, 6500.0, 4500.0));
        let odd = json!({"product": {"capabilities": {"min_kelvin": 9999, "max_kelvin": 1}}});
        assert_eq!(kelvin_after(&odd, 0.0), 9000.0);
    }

    #[test]
    fn the_icon_has_the_color_of_the_lamp() {
        let lamp = |hue: f64, saturation: f64| json!({"power": "on", "color": {"hue": hue, "saturation": saturation}});
        assert_eq!([tint(&lamp(0.0, 1.0)), tint(&lamp(120.0, 1.0)), tint(&lamp(240.0, 1.0)), tint(&lamp(77.0, 0.0))], ["#ff0000", "#00ff00", "#0000ff", "#ffffff"]);
        assert_eq!(tint(&json!({"power": "off"})), "secondary");
        assert_eq!((selector("all"), selector("a/b")), ("all".into(), "id:a%2Fb".into()));
    }
}
