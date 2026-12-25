//! Control D: profiles, their filters, the known addresses of a device and the DNS status.
use crate::kit::{self, array, id, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use std::net::IpAddr;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Reply, Request}};

const SERVICE: &str = "Control D";
const API: &str = "https://api.controld.com";
/// Field, title, address of the list below a profile.
const FILTERS: [(&str, &str, &str); 2] = [("nativeFilters", "Native Filters", "filters"), ("3rdPartyFilters", "3rd-Party Filters", "filters/external")];

struct ControlD {
    command: String,
    key: String,
}

/// Refusals come with a sentence of the service, also under other codes than 401.
fn judge(reply: Reply) -> Result<Value, Fault> {
    let error = reply.json().ok().map(|answer| answer["error"].clone()).filter(Value::is_object);
    let status = reply.status;
    let fault = match kit::judge(reply, SERVICE) {
        Ok(answer) if answer["success"] != false => return Ok(answer["body"].clone()),
        Ok(_) => Fault::titled("Request Refused", "Control D refused this request."),
        Err(fault) => fault,
    };
    let said = error.as_ref().map(|e| kit::short(text(e, "message"), 200)).filter(|s| !s.is_empty() && status != 429);
    let message = said.map_or(fault.message.clone(), |said| format!("Control D says: {said}"));
    let key = matches!(status, 401 | 403) || error.is_some_and(|e| e["code"].as_i64().is_some_and(|c| (40001..=40003).contains(&c)));
    Err(Fault { message: if key { format!("{message} Check the API key in the extension settings.") } else { message }, settings: key, ..fault })
}

/// One of the own addresses. This host gets no key.
async fn own_address(version: u8) -> Option<Value> {
    let reply = Request::get(format!("https://api-v{version}.controld.com/ip")).timeout(6).send().await.ok()?;
    let body = judge(reply).ok()?;
    text(&body, "ip").parse::<IpAddr>().ok()?;
    Some(body)
}

impl ControlD {
    fn request(&self, method: reqwest::Method, path: &str) -> Request {
        Request::new(method, format!("{API}/{path}")).bearer(&self.key)
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        judge(kit::read(|| self.request(reqwest::Method::GET, path)).await?)
    }

    async fn change(&self, method: reqwest::Method, path: &str, fields: Vec<(&str, String)>) -> Result<Value, Fault> {
        let fields = fields.into_iter().map(|(name, value)| (name.to_owned(), value)).collect();
        judge(kit::write(self.request(method, path).body(Body::Form(fields))).await?)
    }

    /// `[{id, name, about}]`
    async fn profiles(&self) -> Result<Vec<Value>, Fault> {
        let body = self.get("profiles").await?;
        let row = |profile: &Value| {
            let id = id(&profile["PK"]);
            let count = |name: &str| profile["profile"][name]["count"].as_u64().unwrap_or(0);
            let about = [("Filters", "flt"), ("Custom Filters", "cflt"), ("IP Filters", "ipflt"), ("Rules", "rule"), ("Services", "svc"), ("Groups", "grp")]
                .map(|(label, name)| format!("{label} {}", count(name)));
            (!id.is_empty()).then(|| json!({"id": id, "name": kit::short(text(profile, "name"), 200), "about": about.join(" · ")}))
        };
        Ok(array(&body["profiles"]).iter().filter_map(row).collect())
    }

    /// Reads the filters of the chosen profile as the service has them.
    async fn filters(&self, screen: &mut Value) -> Result<(), Fault> {
        let profile = sdk::encode_component(text(screen, "profile"));
        let paths = FILTERS.map(|(_, _, path)| format!("profiles/{profile}/{path}"));
        let (native, external) = tokio::try_join!(self.get(&paths[0]), self.get(&paths[1]))?;
        for ((field, _, _), body) in FILTERS.iter().zip([native, external]) {
            let filter = |filter: &Value| {
                let id = id(&filter["PK"]);
                let on = filter["status"] == 1 || filter["status"] == true;
                (!id.is_empty()).then(|| json!({"id": id, "name": kit::short(text(filter, "name"), 200), "on": on}))
            };
            let rows: Vec<Value> = array(&body["filters"]).iter().filter_map(filter).collect();
            screen["picked"][*field] = rows.iter().filter(|f| f["on"] == true).map(|f| f["id"].clone()).collect();
            screen["filters"][*field] = json!(rows);
        }
        Ok(())
    }

    async fn delete(&self, ctx: &ExtensionContext, profile: &Value) -> Result<After, Fault> {
        let name = text(profile, "name");
        if !kit::confirm(ctx, "Delete Profile?", &format!("“{name}” is deleted for good, with its filters and rules."), "Delete").await? {
            return Ok(After::Redraw);
        }
        self.change(reqwest::Method::DELETE, &format!("profiles/{}", sdk::encode_component(text(profile, "id"))), vec![]).await?;
        Ok(After::Changed("Profile Deleted".into(), name.into()))
    }

    async fn rename(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (profile, name) = (kit::entered(payload, "profile").to_owned(), ui::clean_line(kit::entered(payload, "name"), 200));
        let mut wrong = vec![];
        if profile.is_empty() {
            wrong.push(("profile", "Choose a profile".to_owned()));
        }
        if name.is_empty() {
            wrong.push(("name", "Enter a name".to_owned()));
        }
        if !wrong.is_empty() {
            return Err(kit::invalid(screen, payload, &wrong));
        }
        kit::typed(screen, payload);
        self.change(reqwest::Method::PUT, &format!("profiles/{}", sdk::encode_component(&profile)), vec![("name", name.clone())]).await?;
        screen["profile"] = json!(profile);
        Ok(After::Changed("Profile Renamed".into(), format!("It is called “{name}” now")))
    }

    async fn apply(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let profile = text(screen, "profile").to_owned();
        if kit::entered(payload, "profile") != profile {
            return Err(Fault::titled("Profile Changed", "The filters shown belong to another profile. Look at them and submit again."));
        }
        let mut changes: Vec<(bool, String)> = vec![];
        for (field, _, _) in FILTERS {
            let picked = kit::picked(payload, field);
            screen["picked"][field] = json!(picked);
            for filter in array(&screen["filters"][field]) {
                let wanted = picked.iter().any(|id| *id == filter["id"]);
                if wanted != (filter["on"] == true) {
                    changes.push((wanted, text(filter, "id").to_owned()));
                }
            }
        }
        if changes.is_empty() {
            return Ok(After::Said("Nothing to Change".into(), "The filters are already like this".into()));
        }
        // What is switched on comes first, so that there is never less protection than necessary.
        changes.sort_by_key(|(on, _)| !on);
        for (done, (on, filter)) in changes.iter().enumerate() {
            let path = format!("profiles/{}/filters/filter/{}", sdk::encode_component(&profile), sdk::encode_component(filter));
            if let Err(fault) = self.change(reqwest::Method::PUT, &path, vec![("status", u8::from(*on).to_string())]).await {
                // Show what the service has now instead of what was wished for.
                let _ = self.filters(screen).await;
                return Err(Fault { message: format!("{done} of {} changes were made. {}", changes.len(), fault.message), ..fault });
            }
        }
        Ok(After::Changed("Filters Updated".into(), kit::count(changes.len(), "change")))
    }

    async fn learn(&self, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let device = kit::entered(payload, "device").to_owned();
        if device.is_empty() {
            return Err(kit::invalid(screen, payload, &[("device", "Choose a device".into())]));
        }
        kit::typed(screen, payload);
        let (four, six) = tokio::join!(own_address(4), own_address(6));
        let found: Vec<String> = [four, six].into_iter().flatten().map(|body| text(&body, "ip").to_owned()).collect();
        if found.is_empty() {
            return Err(Fault::titled("No Address Found", "Control D could not tell the address of this computer. Nothing was sent."));
        }
        let fields = std::iter::once(("device_id", device)).chain(found.iter().map(|ip| ("ips[]", ip.clone()))).collect();
        self.change(reqwest::Method::POST, "access", fields).await?;
        Ok(After::Said("IP Learned".into(), found.join(", ")))
    }
}

fn chooser(id: &str, title: &str, rows: &Value, screen: &Value, extra: Value) -> Value {
    let mut extra = extra;
    extra["options"] = array(rows).iter().map(|row| json!([row["id"], row["name"]])).collect();
    kit::field("Dropdown", id, title, screen, screen[id].clone(), extra)
}

fn status(screen: &Value, view: &mut View) -> Page {
    let connected = screen["connected"] == true;
    let refresh = kit::refresh(view);
    let row = |id: &str, title: &str, value: &str, icon: Value| Row { id, title, subtitle: value, icon, actions: vec![refresh.clone()], ..Row::default() }.build();
    let mark = if connected { kit::icon("checkmark", "green") } else { kit::icon("xmark", "red") };
    let mut children = vec![row("connection", "Connection Status", if connected { "Connected" } else { "Disconnected" }, mark)];
    for version in ["IPv4", "IPv6"] {
        let facts = &screen[version];
        let value = |name: &str| Some(kit::short(text(facts, name), 200)).filter(|v| !v.is_empty()).unwrap_or("N/A".into());
        children.push(ui::section(version, vec![
            row(&format!("{version}-ip"), version, &value("ip"), kit::icon("globe", "secondarytext")),
            row(&format!("{version}-org"), "Organization", &value("org"), kit::icon("person", "secondarytext")),
            row(&format!("{version}-country"), "Country", &value("country"), kit::icon("circle", "secondarytext")),
        ]));
    }
    Page::new("Check DNS Status", kit::list(children, json!({})))
}

impl App for ControlD {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.command})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.command == "status" {
            let verify = async { Request::get("https://verify.controld.com/ip").timeout(6).send().await.is_ok_and(|reply| reply.ok()) };
            let (connected, four, six) = tokio::join!(verify, own_address(4), own_address(6));
            if !connected && four.is_none() && six.is_none() {
                return Err(Fault::titled("Could Not Check", "Control D did not answer. Check the internet connection, then try again."));
            }
            screen["connected"] = json!(connected);
            screen["IPv4"] = json!(four);
            screen["IPv6"] = json!(six);
            return Ok(());
        }
        if self.key.trim().is_empty() {
            return Err(Fault::setup("API Key Missing", "Create an API key in the Control D dashboard under Preferences, then enter it in the extension settings.")
                .link("Open Control D Dashboard", "https://controld.com/dashboard/api"));
        }
        if self.command == "learn-my-ip" {
            let body = self.get("devices").await?;
            let device = |device: &Value| Some(json!({"id": id(&device["PK"]), "name": kit::short(text(device, "name"), 200)})).filter(|d| d["id"] != "");
            screen["devices"] = array(&body["devices"]).iter().filter_map(device).collect();
            return Ok(());
        }
        let profiles = self.profiles().await?;
        let known = profiles.iter().find(|p| p["id"] == screen["profile"]).or(profiles.first()).cloned().unwrap_or_default();
        screen["profile"] = json!(text(&known, "id"));
        screen["name"] = json!(text(&known, "name"));
        screen["profiles"] = json!(profiles);
        screen["values"] = Value::Null;
        if self.command == "change-filters" && !text(&known, "id").is_empty() {
            self.filters(screen).await?;
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let empty = |list: &str| array(&screen[list]).is_empty();
        match self.command.as_str() {
            "status" => status(screen, view),
            "learn-my-ip" if empty("devices") => {
                let actions = [kit::refresh(view)];
                Page::new("Learn My IP", kit::nothing("No Devices", "Add a device in the Control D dashboard first.", &actions))
            }
            "learn-my-ip" => {
                let actions = vec![view.submit("Learn", "learn", Value::Null), kit::refresh(view)];
                Page::new("Learn My IP", kit::form(vec![chooser("device", "Device", &screen["devices"], screen, json!({}))], actions))
            }
            _ if empty("profiles") => {
                let actions = [kit::refresh(view)];
                Page::new("Profiles", kit::nothing("No Profiles", "This Control D account has no profiles.", &actions))
            }
            "list-profiles" => {
                let rows = array(&screen["profiles"]).iter().take(kit::ROWS).map(|profile| {
                    let actions = vec![kit::danger(view, "Delete", "delete", profile.clone()), kit::refresh(view)];
                    Row { id: text(profile, "id"), title: text(profile, "name"), subtitle: text(profile, "about"), actions, ..Row::default() }.build()
                });
                Page::new("Profiles", kit::list(rows.collect(), json!({})))
            }
            "modify-profile" => {
                let changed = view.callback("choose", Value::Null);
                let fields = vec![
                    chooser("profile", "Profile", &screen["profiles"], screen, json!({"actionId": changed, "value": screen["profile"]})),
                    kit::field("TextField", "name", "New Name", screen, screen["name"].clone(), json!({"value": screen["name"]})),
                ];
                let actions = vec![view.submit("Submit", "rename", Value::Null), kit::refresh(view)];
                Page::new("Modify Profile", kit::form(fields, actions))
            }
            _ => {
                let changed = view.callback("choose", Value::Null);
                let mut fields = vec![chooser("profile", "Profile", &screen["profiles"], screen, json!({"actionId": changed, "value": screen["profile"]}))];
                for (field, title, _) in FILTERS {
                    // With a callback the app always shows `value`. Otherwise choices made for one
                    // profile could stay in the field when another one is chosen.
                    let extra = json!({"actionId": view.callback("pick", field), "value": screen["picked"][field]});
                    let options: Value = array(&screen["filters"][field]).iter().map(|f| json!([f["id"], f["name"]])).collect();
                    let mut node = kit::field("TagPicker", field, title, screen, json!([]), json!({"options": options}));
                    for (name, value) in extra.as_object().into_iter().flatten() {
                        node["props"][name] = value.clone();
                    }
                    fields.push(node);
                }
                let actions = vec![view.submit("Submit", "apply", Value::Null), kit::refresh(view)];
                Page::new("Change Filters", kit::form(fields, actions))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "delete" => self.delete(ctx, &data).await,
            "rename" => self.rename(payload, screen).await,
            "learn" => self.learn(payload, screen).await,
            "apply" => self.apply(payload, screen).await,
            "pick" => {
                if let Some(field) = data.as_str() {
                    screen["picked"][field] = json!(kit::picked(payload, "value"));
                }
                Ok(After::Redraw)
            }
            "choose" => {
                let chosen = kit::choice(payload);
                let known = array(&screen["profiles"]).iter().find(|p| p["id"] == chosen).cloned();
                let Some(known) = known else { return Ok(After::Redraw) };
                if self.command == "change-filters" {
                    // Change nothing on the screen when the filters cannot be read.
                    let mut next = screen.clone();
                    next["profile"] = known["id"].clone();
                    self.filters(&mut next).await?;
                    *screen = next;
                }
                screen["profile"] = known["id"].clone();
                screen["name"] = known["name"].clone();
                screen["values"] = Value::Null;
                screen["errors"] = Value::Null;
                Ok(After::Redraw)
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:run-command" {
        *state = json!({});
    }
    let key = text(&payload["preferences"], "api-key").to_owned();
    kit::serve(&ControlD { command: command.into(), key }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_name_the_reason() {
        let reply = |status, body: Value| Reply { status, headers: Default::default(), body: body.to_string().into() };
        let missing = judge(reply(400, json!({"success": false, "error": {"message": "No session token provided", "code": 40001}}))).unwrap_err();
        assert!(missing.settings && missing.message.contains("No session token provided"), "{missing:?}");
        let other = judge(reply(400, json!({"error": {"message": "Name\u{0} taken", "code": 40010}}))).unwrap_err();
        assert!(!other.settings && other.message == "Control D says: Name taken", "{other:?}");
        assert!(judge(reply(200, json!({"success": false}))).is_err());
        assert_eq!(judge(reply(200, json!({"success": true, "body": {"a": 1}}))).unwrap(), json!({"a": 1}));
    }
}
