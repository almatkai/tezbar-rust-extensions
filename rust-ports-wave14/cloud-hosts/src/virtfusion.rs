//! VirtFusion: servers and SSH keys of the panels a user has an account on.
use crate::{
    kit::{self, array, copy, danger, icon, note, refresh, show, stamp, tag, text, After, App, Fault, Page, Row, View},
    secret,
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "panels";

struct Panel {
    url: String,
    token: String,
}

fn said(body: &Value) -> String {
    let errors = array(&body["errors"]).iter().map(show).collect::<Vec<_>>().join("; ");
    if errors.is_empty() { show(&body["message"]) } else { errors }
}

fn refused(fault: Fault) -> Fault {
    if fault.settings {
        return Fault::titled("Token Refused", "The panel refused the API token. Remove the panel and add it again with a valid token.");
    }
    fault
}

impl Panel {
    async fn find(ctx: &ExtensionContext, id: &Value) -> Result<Self, Fault> {
        let store = sdk::read_store(ctx, STORE).await?;
        let saved = array(&store["list"]).iter().find(|p| p["id"] == *id).ok_or("This panel was removed")?;
        let token = secret::recall(saved).ok_or("The saved token cannot be read on this account. Remove the panel and add it again.")?;
        Ok(Self { url: text(saved, "url").into(), token })
    }

    fn request(&self, method: Method, path: &str) -> web::Request {
        kit::reach(web::Request::new(method, format!("{}/api/{path}", self.url))).bearer(&self.token).header("Accept", "application/json").timeout(20)
    }

    async fn page(&self, path: &str, screen: &mut Value) -> Result<(), Fault> {
        let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
        let reply = kit::read(|| self.request(Method::GET, &format!("{path}?page={page}"))).await?;
        let body = kit::accepted(reply, said).map_err(refused)?.json()?;
        screen["page"] = json!(page);
        screen["more"] = json!(body["next_page_url"].is_string());
        kit::collect(screen, array(&body["data"]).to_vec());
        Ok(())
    }

    async fn send(&self, request: web::Request) -> Result<(), Fault> {
        kit::accepted(kit::write(request).await?, said).map_err(refused).map(|_| ())
    }
}

/// The boot order the other way round, with the names the panel expects.
fn flipped(server: &Value) -> Vec<&str> {
    array(&server["bootOrder"]).iter().rev().filter_map(Value::as_str).map(|d| if d == "hd" { "hdd" } else { d }).collect()
}

fn drive_name(index: usize) -> String {
    char::from_u32('A' as u32 + index as u32).filter(char::is_ascii_uppercase).map_or_else(|| format!("Drive {}", index + 1), |c| format!("Drive {c}"))
}

fn addresses(server: &Value) -> Vec<String> {
    let primary = &server["network"]["primary"];
    let v4 = array(&primary["ipv4"]).iter().map(|ip| show(&ip["address"]));
    let v6 = array(&primary["ipv6"]).iter().flat_map(|ip| array(&ip["addresses"]).iter().map(show));
    v4.chain(v6).filter(|a| !a.is_empty()).collect()
}

struct VirtFusion;

impl VirtFusion {
    fn draw_panels(screen: &Value, view: &mut View) -> Page {
        let add = view.action("Add Panel", "push", json!({"name": "panel-form"}));
        kit::key(view, "n");
        let mut children = vec![];
        for panel in array(&screen["rows"]) {
            let (id, title, url) = (text(panel, "id"), text(panel, "title"), text(panel, "url"));
            let actions = vec![
                view.action("Show Servers", "push", json!({"name": "servers", "panel": panel})),
                view.action("Show SSH Keys", "push", json!({"name": "keys", "panel": panel})),
                view.action("Open Panel", "open", url),
                add.clone(),
                danger(view, "Remove Panel", "panel-remove", panel.clone()),
            ];
            children.push(Row { id, title, subtitle: url, icon: icon("harddrive", "blue"), actions, ..Row::default() }.build());
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Panels", "Add the VirtFusion panel of your hosting provider.", &[add]));
        }
        Page::new("VirtFusion Panels", kit::list(children, json!({})))
    }

    fn draw_servers(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let mut children = vec![];
        for server in array(&screen["rows"]) {
            let (id, name) = (kit::id(&server["id"]), text(server, "name"));
            let ips = addresses(server);
            let mut actions = vec![view.action("Show Details", "push", json!({"name": "server", "panel": screen["panel"], "server": server}))];
            if let Some(ip) = ips.first() {
                actions.push(copy(view, "Copy IP Address", ip, "Address copied"));
            }
            actions.push(again.clone());
            let accessories = vec![
                note(show(&server["memory"])),
                note(show(&server["cpu"])),
                note(show(&server["storage"][0]["capacity"])),
                note(Some(show(&server["network"]["primary"]["limit"])).filter(|l| !l.is_empty()).map(|l| format!("{l} traffic")).unwrap_or_default()),
                tag(ips.first().cloned().unwrap_or_default(), "blue"),
            ];
            children.push(Row { id: &id, title: name, icon: icon("harddrive", "blue"), accessories, keywords: ips, actions, ..Row::default() }.build());
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No Servers", "This account has no servers on the panel.", &[again]));
        }
        Page::new(format!("Servers on {}", text(&screen["panel"], "title")), kit::list(children, json!({"pagination": {"hasMore": screen["more"] == true}})))
    }

    fn draw_server(screen: &Value, view: &mut View) -> Page {
        let (server, again) = (&screen["server"], refresh(view));
        let primary = &server["network"]["primary"];
        let order: Vec<String> = array(&server["bootOrder"]).iter().map(show).collect();
        let mut actions = vec![];
        if order.len() > 1 {
            actions.push(view.action("Flip Boot Order", "flip", Value::Null));
        }
        actions.push(again.clone());
        let boot = Row { id: "boot", title: "Boot Order", icon: icon("repeat", "blue"), accessories: vec![note(order.join(", "))], actions, ..Row::default() }.build();
        let drives: Vec<Value> = array(&server["storage"])
            .iter()
            .enumerate()
            .map(|(index, drive)| {
                let state = if drive["primary"] == true { tag("Primary", "yellow") } else if drive["enabled"] == true { tag("Ready", "blue") } else { note("") };
                Row { id: &format!("drive-{index}"), title: &drive_name(index), subtitle: &show(&drive["capacity"]), icon: icon("harddrive", "blue"), accessories: vec![state], actions: vec![again.clone()], ..Row::default() }.build()
            })
            .collect();
        let mut network = vec![];
        for (index, ip) in array(&primary["ipv4"]).iter().enumerate() {
            let address = text(ip, "address");
            let actions = vec![copy(view, "Copy Address", address, "Address copied"), again.clone()];
            let with = |label: &str, key: &str| note(Some(show(&ip[key])).filter(|v| !v.is_empty()).map(|v| format!("{label} {v}")).unwrap_or_default());
            network.push(Row { id: &format!("ip4-{index}"), title: address, icon: icon("network", "blue"), accessories: vec![with("Gateway", "gateway"), with("Netmask", "netmask")], actions, ..Row::default() }.build());
        }
        for (index, address) in array(&primary["ipv6"]).iter().flat_map(|ip| array(&ip["addresses"])).map(show).enumerate() {
            let actions = vec![copy(view, "Copy Address", &address, "Address copied"), again.clone()];
            network.push(Row { id: &format!("ip6-{index}"), title: &address, icon: icon("network", "blue"), actions, ..Row::default() }.build());
        }
        let tasks: Vec<Value> = array(&screen["rows"])
            .iter()
            .enumerate()
            .map(|(index, task)| {
                let status = text(task, "status");
                let color = match status { "complete" => "green", "failed" | "error" => "red", _ => "yellow" };
                Row { id: &format!("task-{index}"), title: &kit::title_case(text(task, "action")), subtitle: &stamp(&task["started"]), icon: icon("document", "blue"), accessories: vec![tag(kit::title_case(status), color)], actions: vec![again.clone()], ..Row::default() }.build()
            })
            .collect();
        let children = [("Media", vec![boot]), ("Storage", drives), ("Network", network), ("Tasks", tasks)]
            .into_iter()
            .filter(|(_, rows)| !rows.is_empty())
            .map(|(title, rows)| ui::section(title, rows))
            .collect();
        Page::new(text(server, "name"), kit::list(children, json!({"pagination": {"hasMore": screen["more"] == true}})))
    }

    fn draw_keys(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let mut children = vec![];
        for key in array(&screen["rows"]) {
            let (id, name, public) = (kit::id(&key["id"]), text(key, "name"), text(key, "publicKey"));
            let mut actions = vec![];
            if !public.is_empty() {
                actions.push(copy(view, "Copy Public Key", public, "Public key copied"));
            }
            actions.push(again.clone());
            actions.push(danger(view, "Delete SSH Key", "key-delete", json!({"id": id, "title": name})));
            let state = if key["enabled"] == true { tag("Enabled", "green") } else { tag("Disabled", "red") };
            children.push(Row { id: &id, title: name, subtitle: text(key, "type"), icon: icon("key", "blue"), accessories: vec![note(stamp(&key["created"])), state], actions, ..Row::default() }.build());
        }
        if children.is_empty() {
            children.push(ui::empty("List.EmptyView", "No SSH Keys", "This account has no SSH keys on the panel.", &[again]));
        }
        Page::new(format!("SSH Keys on {}", text(&screen["panel"], "title")), kit::list(children, json!({"pagination": {"hasMore": screen["more"] == true}})))
    }

    fn draw_form(screen: &Value, view: &mut View) -> Page {
        let fields = vec![
            kit::field("TextField", "title", "Name", screen, json!(""), json!({"placeholder": "Optional; the address otherwise"})),
            kit::field("TextField", "virtfusion_url", "Panel Address", screen, json!(""), json!({"placeholder": "https://cp.example.com", "required": true})),
            kit::field("PasswordField", "api_token", "API Token", screen, json!(""), json!({"required": true, "info": "Made in your account on the panel."})),
        ];
        let actions = vec![view.submit("Add Panel", "panel-add", Value::Null)];
        Page::new("Add Panel", kit::form(fields, actions))
    }

    async fn add(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let (address, token) = (kit::server_address(text(form, "virtfusion_url")), text(form, "api_token").trim().to_owned());
        let mut errors = vec![];
        if let Err(error) = address {
            errors.push(("virtfusion_url", error.to_owned()));
        }
        if token.is_empty() || !kit::sendable(&token) {
            errors.push(("api_token", "Enter the API token".into()));
        }
        let Some(url) = address.ok().filter(|_| errors.is_empty()) else {
            return Err(kit::invalid(screen, payload, &errors));
        };
        kit::typed(screen, payload);
        let panel = Panel { url, token };
        let reply = kit::read(|| panel.request(Method::GET, "connect")).await?;
        kit::accepted(reply, said).map_err(|fault| if fault.settings { Fault::titled("Token Refused", "The panel refused this API token.") } else { fault })?;
        let name = ui::clean_line(text(form, "title"), 100);
        let name = if name.is_empty() { panel.url.split_once("://").map_or(panel.url.as_str(), |(_, host)| host).to_owned() } else { name };
        let mut entry = json!({"id": format!("p{}", chrono::Utc::now().timestamp_micros()), "title": name, "url": panel.url});
        secret::keep(&mut entry, &panel.token)?;
        kit::edit_list(ctx, STORE, move |list| {
            list.push(entry);
            Ok(())
        })
        .await?;
        Ok(After::Done("Panel Added".into(), name))
    }
}

impl App for VirtFusion {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "panels"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let name = text(screen, "name").to_owned();
        if name == "panels" {
            screen["rows"] = array(&sdk::read_store(ctx, STORE).await?["list"]).iter().map(secret::without).collect();
        }
        if !matches!(name.as_str(), "servers" | "server" | "keys") {
            return Ok(());
        }
        let panel = Panel::find(ctx, &screen["panel"]["id"]).await?;
        let path = match name.as_str() {
            "servers" => "server".to_owned(),
            "keys" => "account/sshKeys".into(),
            _ => format!("server/{}/tasks/", enc(&kit::id(&screen["server"]["id"]))),
        };
        panel.page(&path, screen).await
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "servers" => Self::draw_servers(screen, view),
            "server" => Self::draw_server(screen, view),
            "keys" => Self::draw_keys(screen, view),
            "panel-form" => Self::draw_form(screen, view),
            _ => Self::draw_panels(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let title = text(&data, "title").to_owned();
        match verb {
            "panel-add" => Self::add(ctx, payload, screen).await,
            "panel-remove" => {
                if !kit::confirm(ctx, &format!("Remove {title}?"), "Only the entry and its token in this extension are removed. Nothing changes on the panel.", "Remove").await? {
                    return Ok(After::Stay);
                }
                kit::edit_list(ctx, STORE, move |list| {
                    list.retain(|p| p["id"] != data["id"]);
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Panel Removed".into(), title))
            }
            "key-delete" => {
                if !kit::confirm(ctx, &format!("Delete the SSH key {title}?"), "It is deleted from your account on the panel. This cannot be undone.", "Delete").await? {
                    return Ok(After::Stay);
                }
                let panel = Panel::find(ctx, &screen["panel"]["id"]).await?;
                panel.send(panel.request(Method::DELETE, &format!("account/sshKeys/{}", enc(text(&data, "id"))))).await?;
                Ok(After::Changed("SSH Key Deleted".into(), title))
            }
            "flip" => {
                let server = screen["server"].clone();
                let order = flipped(&server);
                let name = text(&server, "name");
                if !kit::confirm(ctx, &format!("Change the boot order of {name}?"), &format!("From the next start it boots from {}.", order.join(", then ")), "Change").await? {
                    return Ok(After::Stay);
                }
                let panel = Panel::find(ctx, &screen["panel"]["id"]).await?;
                let path = format!("server/{}/bootOrder", enc(&kit::id(&server["id"])));
                panel.send(panel.request(Method::POST, &path).body(web::Body::Json(json!({"order": order.join(",")})))).await?;
                // The panel has no request for a single server, so the accepted order is shown.
                screen["server"]["bootOrder"] = array(&server["bootOrder"]).iter().rev().cloned().collect();
                Ok(After::Changed("Boot Order Changed".into(), name.into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&VirtFusion, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_boot_order_is_turned_round() {
        assert_eq!(flipped(&json!({"bootOrder": ["hd", "cdrom"]})), ["cdrom", "hdd"]);
        assert_eq!(flipped(&json!({"bootOrder": ["cdrom", "hd"]})), ["hdd", "cdrom"]);
        assert!(flipped(&json!({})).is_empty());
    }

    #[test]
    fn drives_and_addresses_read_well() {
        assert_eq!((drive_name(0), drive_name(25), drive_name(26)), ("Drive A".into(), "Drive Z".into(), "Drive 27".into()));
        let server = json!({"network": {"primary": {"ipv4": [{"address": "192.0.2.1"}], "ipv6": [{"addresses": ["2001:db8::1"]}, {}]}}});
        assert_eq!(addresses(&server), ["192.0.2.1", "2001:db8::1"]);
        assert!(addresses(&json!({"network": null})).is_empty());
    }

    #[test]
    fn errors_name_the_reason() {
        assert_eq!(said(&json!({"errors": ["нет доступа", "x"]})), "нет доступа; x");
        assert_eq!(said(&json!({"message": "Unauthenticated."})), "Unauthenticated.");
    }
}
