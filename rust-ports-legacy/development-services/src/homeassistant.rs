mod menus;

pub use menus::Menus;

use crate::{
    clipboard, confirm, http, launch, open, rows, text,
    ui::{self, View},
    Port, REFRESH, RUN, SEARCH,
};
use chrono::{Duration, Utc};
use reqwest::{Client, Method};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use url::Url;

const FILE: &str = "entity-settings";

struct Home<'a> {
    client: &'a Client,
    base: Url,
    token: &'a str,
}

impl<'a> Home<'a> {
    fn new(client: &'a Client, prefs: &'a Value) -> Result<Self, String> {
        let address = text(prefs, "instance").trim();
        let token = text(prefs, "token").trim();
        if address.is_empty() || token.is_empty() {
            return Err(
                "Set your Home Assistant URL and access token in extension preferences.".into(),
            );
        }
        Ok(Self {
            client,
            base: http::base(address)?,
            token,
        })
    }

    async fn get(&self, path: &[&str]) -> CoreResult {
        http::request(
            self.client,
            Method::GET,
            http::endpoint(&self.base, path),
            self.token,
            None,
            None,
        )
        .await
    }

    async fn post(&self, path: &[&str], data: &Value) -> CoreResult {
        http::request(
            self.client,
            Method::POST,
            http::endpoint(&self.base, path),
            self.token,
            Some(data),
            None,
        )
        .await
    }

    async fn states(&self) -> Result<Vec<Value>, String> {
        let result = self.get(&["api", "states"]).await?;
        Ok(rows(&result)?.to_owned())
    }

    async fn calendar(&self, id: &str) -> CoreResult {
        let now = Utc::now();
        let mut url = http::endpoint(&self.base, &["api", "calendars", id]);
        url.query_pairs_mut()
            .append_pair("start", &now.to_rfc3339())
            .append_pair("end", &(now + Duration::days(7)).to_rfc3339());
        http::request(self.client, Method::GET, url, self.token, None, None).await
    }
}

fn title(command: &str) -> &'static str {
    static MANIFEST: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    let manifest = MANIFEST.get_or_init(|| {
        serde_json::from_str(include_str!("../homeassistant/extension.json"))
            .expect("bundled Home Assistant manifest")
    });
    manifest["commands"]
        .as_array()
        .and_then(|commands| commands.iter().find(|item| item["name"] == command))
        .map(|item| text(item, "title"))
        .unwrap_or("Home Assistant")
}

pub async fn handle(
    port: &Port,
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if operation == SEARCH {
        return Ok(sdk::unchanged());
    }
    if menus::interval(command).is_some() {
        if !matches!(operation, RUN | REFRESH) {
            return Ok(sdk::unchanged());
        }
        port.menus
            .activate(ctx, &port.client, command, &payload["preferences"])
            .await?;
        return Ok(sdk::no_view("Home Assistant menu enabled."));
    }
    if command == "toggle-ac-menu" {
        let enabled = port
            .menus
            .toggle_ac(ctx, &port.client, &payload["preferences"])
            .await?;
        return Ok(sdk::no_view(if enabled {
            "AC menu shown."
        } else {
            "AC menu hidden."
        }));
    }
    if operation == RUN {
        state["prefs"] = payload["preferences"].clone();
    }
    let prefs = state["prefs"].clone();
    if command == "dashboard" {
        let address = text(&prefs, "instance").trim();
        if address.is_empty() {
            return Err("Set the Home Assistant URL in extension preferences.".into());
        }
        let base = http::base(address)?;
        let url = dashboard_url(&base, text(&prefs, "dashboardpath"))?;
        open(ctx, &url).await?;
        return Ok(sdk::no_view("Opened Home Assistant."));
    }
    let api = Home::new(&port.client, &prefs)?;
    if command == "runService" {
        let spec = &payload["launchContext"];
        if spec.is_null() || spec.as_object().is_some_and(|data| data.is_empty()) {
            launch(ctx, "services", Value::Null).await?;
            return Ok(sdk::no_view("Opened Home Assistant Services."));
        }
        let completed = call_service(
            &api,
            ctx,
            text(spec, "domain"),
            text(spec, "service"),
            &spec["data"],
        )
        .await?;
        return Ok(sdk::no_view(if completed {
            "Home Assistant service called."
        } else {
            "Service call cancelled."
        }));
    }
    if command == "attributes" && operation == RUN {
        let id = text(&payload["launchContext"], "entityId");
        if !id.is_empty() {
            let settings = sdk::read_store(ctx, FILE).await?;
            return entity_detail(&api, state, command, id, &settings).await;
        }
    }
    let verb = text(route, "verb");
    let data = &route["data"];
    let values = &payload["formValues"];
    match verb {
        "copy" => return clipboard(ctx, data.as_str().unwrap_or_default(), false).await,
        "dashboard" => return open(ctx, &api.base).await,
        _ => {}
    }
    match command {
        "connection" => {
            let result = api.get(&["api", "config"]).await?;
            let mut view = View::default();
            view.global("Open Dashboard", "dashboard", Value::Null);
            view.global("Refresh", "refresh", Value::Null);
            let message = format!(
                "Connected to {}\nHome Assistant {}\n{}",
                api.base,
                text(&result, "version"),
                text(&result, "location_name")
            );
            Ok(view.detail(state, title(command), &message))
        }
        "assist" => assist(&api, state, verb, values).await,
        "services" => services(&api, ctx, state, verb, data, values).await,
        "calendar" => calendar(&api, state, verb, data).await,
        _ => entities(&api, ctx, command, state, &prefs, route, values).await,
    }
}

fn dashboard_url(base: &Url, path: &str) -> Result<Url, String> {
    let path = path.trim().trim_matches('/');
    if path.is_empty() {
        return Ok(base.clone());
    }
    if path.contains(['\\', '?', '#', ':', '%'])
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(
            "Enter a dashboard path relative to the configured Home Assistant instance.".into(),
        );
    }
    Ok(http::endpoint(base, &path.split('/').collect::<Vec<_>>()))
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn entity_id(id: &str) -> bool {
    id.split_once('.')
        .is_some_and(|(domain, object)| identifier(domain) && identifier(object))
}

fn instance_label(row: &Value, settings: &Value) -> String {
    let id = text(row, "entity_id");
    let alias = text(&settings[id], "alias");
    let friendly_name = text(&row["attributes"], "friendly_name");
    let name = if !alias.is_empty() {
        alias
    } else if !friendly_name.is_empty() {
        friendly_name
    } else {
        id
    };
    ui::clean(name, 150)
}

fn status(row: &Value) -> String {
    let state = text(row, "state");
    let unit = text(&row["attributes"], "unit_of_measurement");
    if unit.is_empty() {
        state.to_owned()
    } else {
        format!("{state} {unit}")
    }
}

fn glob(pattern: &str, value: &str) -> bool {
    let pattern = pattern.as_bytes();
    let value = value.as_bytes();
    let (mut pi, mut vi, mut star, mut until) = (0, 0, None, 0);
    while vi < value.len() {
        match pattern.get(pi) {
            Some(b'*') => {
                star = Some(pi);
                pi += 1;
                until = vi;
            }
            Some(ch) if *ch == b'?' || *ch == value[vi] => {
                pi += 1;
                vi += 1;
            }
            _ => {
                let Some(position) = star else {
                    return false;
                };
                until += 1;
                vi = until;
                pi = position + 1;
            }
        }
    }
    pattern[pi..].iter().all(|ch| *ch == b'*')
}

fn pattern_match(patterns: &str, id: &str) -> bool {
    patterns
        .split(',')
        .map(str::trim)
        .filter(|pattern| !pattern.is_empty() && pattern.len() < 256)
        .take(50)
        .any(|pattern| glob(pattern, id))
}

fn filter(command: &str, row: &Value, prefs: &Value, settings: &Value) -> bool {
    let id = text(row, "entity_id");
    let Some((domain, _)) = id.split_once('.').filter(|_| entity_id(id)) else {
        return false;
    };
    if command != "entity-settings" && settings[id]["hidden"] == true {
        return false;
    }
    let included = text(prefs, "includedEntities").trim();
    if (!included.is_empty() && !pattern_match(included, id))
        || pattern_match(text(prefs, "excludedEntities"), id)
    {
        return false;
    }
    let device = text(&row["attributes"], "device_class");
    let state = text(row, "state");
    match command {
        "customentities" => !included.is_empty(),
        "covers" | "coversmenu" => domain == "cover",
        "fans" => domain == "fan",
        "lights" | "lightsmenu" => domain == "light",
        "persons" => domain == "person",
        "sensors" => domain == "sensor",
        "binarysensors" => domain == "binary_sensor",
        "mediaplayers" | "mediaplayermenu" => domain == "media_player",
        "automations" => domain == "automation",
        "climate" => domain == "climate",
        "acmenu" => {
            domain == "climate"
                && row["attributes"]["hvac_modes"]
                    .as_array()
                    .is_some_and(|modes| {
                        modes
                            .iter()
                            .any(|mode| matches!(mode.as_str(), Some("cool" | "dry" | "heat_cool")))
                    })
        }
        "batteries" | "batteriesmenu" => {
            let threshold = text(prefs, "excludeHigher")
                .parse::<f64>()
                .ok()
                .filter(|number| *number > 0.0);
            device == "battery"
                && matches!(domain, "sensor" | "binary_sensor")
                && threshold.is_none_or(|limit| {
                    state
                        .parse::<f64>()
                        .map_or(true, |battery| battery <= limit)
                })
        }
        "motions" => domain == "binary_sensor" && matches!(device, "motion" | "occupancy"),
        "vacuums" => domain == "vacuum",
        "cameras" => domain == "camera",
        "scripts" => domain == "script",
        "buttons" => matches!(domain, "button" | "input_button"),
        "scenes" => domain == "scene",
        "switches" => domain == "switch",
        "helpers" => {
            domain.starts_with("input_") || matches!(domain, "counter" | "timer" | "schedule")
        }
        "updates" => domain == "update",
        "doors" => {
            domain == "binary_sensor" && matches!(device, "door" | "garage_door" | "opening")
        }
        "weather" => domain == "weather",
        "weathermenu" => {
            if text(prefs, "entity").is_empty() {
                domain == "weather"
            } else {
                id == text(prefs, "entity")
            }
        }
        "windows" => domain == "binary_sensor" && device == "window",
        "zones" => domain == "zone",
        "notificationmenu" => {
            domain == "persistent_notification"
                || (prefs["indicatorUpdates"] != false && domain == "update" && state == "on")
        }
        "entitymenu01" | "entitymenu02" | "entitymenu03" => id == text(prefs, "entity"),
        _ => true,
    }
}

fn controls(domain: &str) -> &'static [(&'static str, &'static str)] {
    match domain {
        "automation" | "fan" | "light" | "switch" | "input_boolean" => &[("Toggle", "toggle")],
        "cover" => &[
            ("Open Cover", "open_cover"),
            ("Close Cover", "close_cover"),
            ("Stop Cover", "stop_cover"),
        ],
        "script" | "scene" => &[("Run", "turn_on")],
        "button" | "input_button" => &[("Press Button", "press")],
        "media_player" => &[
            ("Play/Pause", "media_play_pause"),
            ("Next Track", "media_next_track"),
        ],
        "climate" => &[("Turn On", "turn_on"), ("Turn Off", "turn_off")],
        "vacuum" => &[
            ("Start Cleaning", "start"),
            ("Return to Base", "return_to_base"),
        ],
        "update" => &[("Install Update", "install")],
        _ => &[],
    }
}

async fn entities(
    api: &Home<'_>,
    ctx: &ExtensionContext,
    command: &str,
    state: &mut Value,
    prefs: &Value,
    route: &Value,
    values: &Value,
) -> CoreResult {
    let verb = text(route, "verb");
    let data = &route["data"];
    let id = data.as_str().unwrap_or_default();
    let mut settings = sdk::read_store(ctx, FILE).await?;
    match verb {
        "controls" | "detail" => return entity_detail(api, state, command, id, &settings).await,
        "edit-entity" => {
            if !entity_id(id) {
                return Err("Invalid Home Assistant entity ID.".into());
            }
            state["selected"] = json!(id);
            let mut view = View::default();
            view.global("Back", "back", Value::Null);
            return Ok(view.form(state,title(command),vec![
                ui::input("alias","Custom Display Name",text(&settings[id],"alias"),false),
                ui::node("Form.Checkbox",json!({"id":"hidden","label":"Hide this entity","defaultValue":settings[id]["hidden"]==true}),vec![]),
            ],"Save Entity Settings","save-entity"));
        }
        "save-entity" => {
            let id = text(state, "selected");
            if !entity_id(id) {
                return Err("Invalid Home Assistant entity ID.".into());
            }
            let id = id.to_owned();
            let alias = ui::clean(text(values, "alias").trim(), 150);
            let hidden = values["hidden"] == true;
            settings = sdk::update_store(ctx, FILE, move |settings| {
                let entities = settings.as_object_mut().ok_or("Invalid entity settings.")?;
                if alias.is_empty() && !hidden {
                    entities.remove(&id);
                } else {
                    if entities.len() >= 2048 && !entities.contains_key(&id) {
                        return Err("The entity settings limit is 2,048.".into());
                    }
                    entities.insert(id, json!({"alias":alias,"hidden":hidden}));
                }
                Ok(())
            })
            .await?;
        }
        "entity-service" => {
            let id = text(data, "id");
            let (domain, _) = id
                .split_once('.')
                .filter(|_| entity_id(id))
                .ok_or("Invalid entity ID.")?;
            let service = text(data, "service");
            if !controls(domain).iter().any(|(_, value)| *value == service) {
                return Err("This operation is unavailable for the entity.".into());
            }
            if !call_service(api, ctx, domain, service, &json!({"entity_id":id})).await? {
                return Ok(sdk::unchanged());
            }
            return entity_detail(api, state, command, id, &settings).await;
        }
        _ => {}
    }
    let mut entities = api.states().await?;
    entities.retain(|row| filter(command, row, prefs, &settings));
    entities.sort_by_cached_key(|row| instance_label(row, &settings).to_lowercase());
    let mut view = View::default();
    let mut result = Vec::new();
    for row in entities.iter().take(500) {
        let id = text(row, "entity_id");
        let primary = if command == "entity-settings" {
            view.action("Edit Entity", "edit-entity", json!(id))
        } else {
            view.action("Show Attributes", "detail", json!(id))
        };
        let copy = view.action("Copy Entity ID", "copy", json!(id));
        let description = if command == "entity-settings" && settings[id]["hidden"] == true {
            format!("Hidden / {id}")
        } else {
            format!("{} / {id}", status(row))
        };
        result.push(view.row(
            &instance_label(row, &settings),
            &description,
            vec![primary, copy],
        ));
    }
    view.global("Refresh", "refresh", Value::Null);
    view.global("Open Dashboard", "dashboard", Value::Null);
    Ok(view.list(
        state,
        title(command),
        None,
        result,
        "No matching Home Assistant entities",
    ))
}

async fn entity_detail(
    api: &Home<'_>,
    state: &mut Value,
    command: &str,
    id: &str,
    settings: &Value,
) -> CoreResult {
    let (domain, _) = id
        .split_once('.')
        .filter(|_| entity_id(id))
        .ok_or("Invalid entity ID.")?;
    let entity = api.get(&["api", "states", id]).await?;
    let name = instance_label(&entity, settings);
    let mut view = View::default();
    view.global("Copy Entity ID", "copy", json!(id));
    if command != "attributes" && !matches!(text(&entity, "state"), "unknown" | "unavailable") {
        for (label, service) in controls(domain) {
            view.global(label, "entity-service", json!({"id":id,"service":service}));
        }
    }
    view.global("Back", "back", Value::Null);
    let attributes = serde_json::to_string_pretty(&entity["attributes"]).unwrap_or_default();
    let detail = format!("{id}\n{}\n\n{attributes}", status(&entity));
    Ok(view.detail(state, &name, &detail))
}

async fn call_service(
    api: &Home<'_>,
    ctx: &ExtensionContext,
    domain: &str,
    service: &str,
    data: &Value,
) -> Result<bool, String> {
    if !identifier(domain) || !identifier(service) {
        return Err("Invalid Home Assistant service identifier.".into());
    }
    if !(data.is_null() || data.is_object()) || data.to_string().len() > 16_000 {
        return Err("Service data must be a JSON object within 16 KB.".into());
    }
    let body = if data.is_null() {
        json!({})
    } else {
        data.clone()
    };
    let display = ui::clean(&body.to_string(), 160);
    if !confirm(
        ctx,
        "Call Home Assistant Service",
        &format!("Run {domain}.{service} on the configured instance?\n{display}"),
    )
    .await?
    {
        return Ok(false);
    }
    api.post(&["api", "services", domain, service], &body)
        .await?;
    Ok(true)
}

async fn services(
    api: &Home<'_>,
    ctx: &ExtensionContext,
    state: &mut Value,
    verb: &str,
    data: &Value,
    values: &Value,
) -> CoreResult {
    if matches!(verb, "service-form" | "service-call") {
        let (domain, service) = if verb == "service-form" {
            (text(data, "domain"), text(data, "service"))
        } else {
            (
                text(&state["service"], "domain"),
                text(&state["service"], "service"),
            )
        };
        let label = format!("{domain}.{service}");
        if verb == "service-call" {
            let raw = text(values, "data").trim();
            if raw.len() > 16_000 {
                return Err("Service data exceeds 16 KB.".into());
            }
            let args = if raw.is_empty() {
                json!({})
            } else {
                serde_json::from_str(raw).map_err(|_| "Service data must be a JSON object.")?
            };
            if !call_service(api, ctx, domain, service, &args).await? {
                return Ok(sdk::unchanged());
            }
            let mut view = View::default();
            view.global("Back", "back", Value::Null);
            return Ok(view.detail(state, title("services"), &format!("Called {label}.")));
        }
        state["service"] = data.clone();
        let mut view = View::default();
        view.global("Back", "back", Value::Null);
        let fields = vec![ui::area("data", "Service Data (JSON object)", "{}", true)];
        return Ok(view.form(state, &label, fields, "Call Service", "service-call"));
    }
    let result = api.get(&["api", "services"]).await?;
    let mut view = View::default();
    let mut items = Vec::new();
    for group in rows(&result)? {
        let domain = text(group, "domain");
        if !identifier(domain) {
            continue;
        }
        let Some(group) = group["services"].as_object() else {
            continue;
        };
        for (service, meta) in group {
            if !identifier(service) || items.len() >= 500 {
                continue;
            }
            let edit = view.action(
                "Enter Service Data",
                "service-form",
                json!({"domain":domain,"service":service}),
            );
            items.push(view.row(
                &format!("{domain}.{service}"),
                text(meta, "description"),
                vec![edit],
            ));
        }
    }
    view.global("Refresh", "refresh", Value::Null);
    Ok(view.list(
        state,
        title("services"),
        None,
        items,
        "No services available",
    ))
}

async fn assist(api: &Home<'_>, state: &mut Value, verb: &str, values: &Value) -> CoreResult {
    let mut view = View::default();
    if verb == "assist-send" {
        let input = text(values, "prompt").trim();
        if input.is_empty() || input.len() > 8000 {
            return Err("Enter an Assist message within 8 KB.".into());
        }
        let mut payload = json!({"text":input});
        if let Some(id) = state["conversationId"].as_str() {
            payload["conversation_id"] = json!(id);
        }
        let result = api
            .post(&["api", "conversation", "process"], &payload)
            .await?;
        let response = text(&result["response"]["speech"]["plain"], "speech");
        if response.is_empty() {
            return Err("Assist returned no text response.".into());
        }
        state["conversationId"] = result["conversation_id"].clone();
        view.global("Continue Conversation", "back", Value::Null);
        view.global("New Conversation", "assist-clear", Value::Null);
        view.global(
            "Copy Response",
            "copy",
            json!(response.chars().take(32_000).collect::<String>()),
        );
        return Ok(view.detail(state, title("assist"), response));
    }
    if verb == "assist-clear" {
        state["conversationId"] = Value::Null;
    }
    Ok(view.form(
        state,
        title("assist"),
        vec![ui::area("prompt", "Message", "", true)],
        "Send to Assist",
        "assist-send",
    ))
}

async fn calendar(api: &Home<'_>, state: &mut Value, verb: &str, data: &Value) -> CoreResult {
    let mut view = View::default();
    let mut items = Vec::new();
    if verb == "calendar-open" {
        let id = data
            .as_str()
            .filter(|id| entity_id(id) && id.starts_with("calendar."))
            .ok_or("Invalid calendar ID.")?;
        let schedule = api.calendar(id).await?;
        for event in rows(&schedule)?.iter().take(300) {
            let name = text(event, "summary");
            let date = event_date(event);
            let event = json!({"summary":name,"date":date,"description":text(event,"description"),"location":text(event,"location"),"calendar":id});
            let detail = view.action("Show Event", "calendar-detail", event);
            items.push(view.row(name, date, vec![detail]));
        }
        view.global("Back", "back", Value::Null);
        return Ok(view.list(state, id, None, items, "No events in the next seven days"));
    }
    if verb == "calendar-detail" {
        view.global("Back to Events", "calendar-open", data["calendar"].clone());
        let content = format!(
            "{}\n{}\n\n{}",
            text(data, "date"),
            text(data, "location"),
            text(data, "description")
        );
        return Ok(view.detail(state, text(data, "summary"), &content));
    }
    for item in rows(&api.get(&["api", "calendars"]).await?)?
        .iter()
        .take(200)
    {
        let id = text(item, "entity_id");
        if !entity_id(id) || !id.starts_with("calendar.") {
            continue;
        }
        let action = view.action("Show Upcoming Events", "calendar-open", json!(id));
        items.push(view.row(text(item, "name"), id, vec![action]));
    }
    view.global("Refresh", "refresh", Value::Null);
    Ok(view.list(
        state,
        title("calendar"),
        None,
        items,
        "No Home Assistant calendars",
    ))
}

fn event_date(event: &Value) -> &str {
    event["start"]["dateTime"]
        .as_str()
        .unwrap_or_else(|| text(&event["start"], "date"))
}
