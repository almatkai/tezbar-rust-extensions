//! NextDNS: allowlist, denylist and logs of one profile, and whether this device uses NextDNS.
use crate::kit::{self, array, copy, danger, icon, note, refresh, show, stamp, tag, text, After, Api, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{web, web::Body};

const ACCOUNT: (&str, &str) = ("Open Account", "https://my.nextdns.io/account");
/// A long name would fill the action list.
const LEVELS: usize = 5;

struct NextDns {
    command: String,
    preferences: Value,
}

fn hex(id: &str) -> String {
    id.bytes().map(|byte| format!("{byte:02x}")).collect()
}

/// `a.b.example.com` with every parent that can go on a list. A lone ending is left out.
fn parents(domain: &str) -> Vec<&str> {
    let mut found = vec![];
    let mut rest = domain;
    while rest.contains('.') {
        found.push(rest);
        rest = rest.split_once('.').map_or("", |(_, rest)| rest);
    }
    // The shortest ones are the most useful.
    found.split_off(found.len().saturating_sub(LEVELS))
}

/// A domain as NextDNS wants it, or nothing if it is none.
fn domain(raw: &str) -> Option<String> {
    let bare = raw.trim().trim_start_matches("*.").trim_end_matches('.');
    // Writes international names the way the DNS does.
    let host = url::Url::parse(&format!("https://{bare}/")).ok()?;
    let name = host.domain()?.to_owned();
    let label = |part: &str| (1..=63).contains(&part.len()) && !part.starts_with('-') && !part.ends_with('-');
    let good = name.contains('.') && name.len() <= 253 && name.split('.').all(label) && !bare.contains(['/', ':', '@', '?', '#', '%', '\\']);
    good.then_some(name)
}

fn explain(code: &str) -> Option<&'static str> {
    Some(match code {
        "authRequired" | "forbidden" => "NextDNS does not accept this API key. Check it in the extension settings.",
        "notFound" => "NextDNS knows no profile with this ID. Check it in the extension settings.",
        "duplicate" => "This domain is already on the list.",
        "invalid" => "NextDNS does not accept this domain.",
        _ => return None,
    })
}

impl NextDns {
    fn list_name(&self) -> &'static str {
        if self.command == "denylist" { "denylist" } else { "allowlist" }
    }

    fn api(&self) -> Result<Api, Fault> {
        let key = kit::setting(&self.preferences, "nextdns_api_key", "NextDNS API key", Some(ACCOUNT))?;
        let profile = kit::setting(&self.preferences, "nextdns_profile_id", "NextDNS profile ID", Some(("Open NextDNS", "https://my.nextdns.io")))?;
        Ok(Api::new(format!("https://api.nextdns.io/profiles/{}", kit::part(&profile)?)).signed("X-Api-Key", "", &key))
    }

    /// Problems come as a list of codes, sometimes with a status that says all is well.
    fn answer(api: &Api, reply: web::Reply) -> Result<Value, Fault> {
        let body = reply.json().unwrap_or_default();
        if let Some(error) = array(&body["errors"]).first() {
            let code = text(error, "code");
            let why = explain(code).map(str::to_owned).unwrap_or_else(|| api.censored(&format!("NextDNS refused: {} {}", code, show(&error["detail"]))));
            return Err(match code {
                "authRequired" | "forbidden" | "notFound" => Fault::setup("Access Refused", why, Some(ACCOUNT)),
                _ => Fault::titled("NextDNS Refused", why.trim()),
            });
        }
        let reply = api.accepted(reply)?;
        // A change is answered with nothing.
        if reply.body.is_empty() { Ok(Value::Null) } else { api.json(&reply) }
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        let api = self.api()?;
        Self::answer(&api, kit::read(|| api.request(Method::GET, path)).await?)
    }

    async fn change(&self, method: Method, path: &str, body: Body) -> Result<(), Fault> {
        let api = self.api()?;
        Self::answer(&api, api.send_once(method, path, body).await?).map(drop)
    }

    fn draw_list(&self, screen: &Value, view: &mut View) -> Page {
        let list = self.list_name();
        let (again, add) = (refresh(view), view.action("Add Domain", "push", json!({"name": "form", "rows": screen["rows"]})));
        kit::key(view, "n");
        let window = kit::window(screen, array(&screen["rows"]), |d| text(d, "id").to_owned());
        let mut rows = vec![];
        for entry in &window.rows {
            let (id, active) = (text(entry, "id"), entry["active"] == true);
            let actions = vec![
                view.action(if active { "Deactivate Domain" } else { "Activate Domain" }, "toggle", json!({"id": id, "active": !active})),
                add.clone(),
                copy(view, "Copy Domain", id, "Domain copied"),
                again.clone(),
                danger(view, "Delete Domain", "delete", id.into()),
            ];
            let state = if active { tag("Active", "green") } else { tag("Inactive", "red") };
            let title = format!("*.{id}");
            rows.push(Row { id, title: &title, icon: icon("globe", "blue"), accessories: vec![state], actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Domains", &format!("The {list} is empty."), &[add, again]));
        }
        let title = if list == "denylist" { "Denylist" } else { "Allowlist" };
        Page::new(format!("{title} of {}", text(screen, "profile")), window.list(&format!("Search the {list}"), rows, json!({})))
    }

    fn draw_form(&self, screen: &Value, view: &mut View) -> Page {
        let about = if self.list_name() == "denylist" {
            "The domain and everything below it is blocked."
        } else {
            "The domain and everything below it is allowed, even if a security rule would block it."
        };
        let fields = vec![
            kit::field("TextField", "domain", "Domain", screen, json!(""), json!({"placeholder": "example.com", "required": true})),
            kit::describe("", about),
        ];
        let actions = vec![view.submit("Add Domain", "add", Value::Null)];
        Page::new("Add Domain", kit::form(fields, actions))
    }

    fn draw_logs(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let named = !kit::ticked(&self.preferences, "hideDeviceNames");
        let device = |log: &Value| if named { show(&log["device"]["name"]) } else { String::new() };
        let window = kit::window(screen, array(&screen["rows"]), |l| format!("{} {} {}", text(l, "domain"), text(l, "status"), device(l)));
        let mut rows = vec![];
        for (index, log) in window.rows.iter().enumerate() {
            let name = text(log, "domain");
            let mut actions = vec![copy(view, "Copy Domain", name, "Domain copied"), again.clone()];
            for (list, verb) in [("allowlist", "Allow"), ("denylist", "Deny")] {
                for parent in parents(name) {
                    actions.push(view.action(&format!("{verb} *.{parent}"), "list", json!({"list": list, "id": parent})));
                }
            }
            let status = match text(log, "status") {
                "blocked" => tag("Blocked", "red"),
                "allowed" => tag("Allowed", "green"),
                _ => Value::Null,
            };
            let accessories = vec![status, note(device(log)), note(stamp(text(log, "timestamp")))];
            rows.push(Row { id: &index.to_string(), title: name, icon: icon("globe", "blue"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Logs", "NextDNS has recorded nothing, or logging is off for this profile.", &[again]));
        }
        Page::new("Logs", window.list("Search the loaded logs", rows, json!({})))
    }

    /// NextDNS itself sees which way the question came.
    async fn status() -> Result<String, Fault> {
        let ask = || web::Request::get("https://test.nextdns.io").header("User-Agent", "curl").follow();
        let body = kit::read(ask).await?.success()?.json()?;
        if body["status"] != "ok" {
            return Ok("This device is not using NextDNS".into());
        }
        let device = Some(show(&body["deviceName"])).filter(|d| !d.is_empty()).unwrap_or_else(|| "This device".into());
        let protocol = show(&body["protocol"]);
        Ok(if protocol.is_empty() { format!("{device} is using NextDNS") } else { format!("{device} is using NextDNS over {protocol}") })
    }
}

impl App for NextDns {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": self.command})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "name") {
            "form" => {}
            "logs" => {
                let appending = screen["appending"] == true;
                let from = if appending { format!("&cursor={}", enc(text(screen, "cursor"))) } else { String::new() };
                let mut body = self.get(&format!("/logs?limit=50{from}")).await?;
                let new = kit::rows(&mut body, "/data", "NextDNS answered without logs")?;
                kit::keep(screen, new);
                let cursor = kit::take(&mut body, "/meta/pagination/cursor");
                screen["more"] = json!(cursor.as_str().is_some_and(|c| !c.is_empty()));
                screen["cursor"] = cursor;
            }
            _ => {
                let rows = self.get(&format!("/{}", self.list_name())).await?;
                let profile = self.get("").await?;
                screen["rows"] = json!(rows["data"].as_array().ok_or("NextDNS answered without a list")?);
                let name = show(&profile["data"]["name"]);
                screen["profile"] = json!(if name.is_empty() { text(&self.preferences, "nextdns_profile_id").to_owned() } else { name });
            }
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "form" => self.draw_form(screen, view),
            "logs" => self.draw_logs(screen, view),
            _ => self.draw_list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let list = self.list_name();
        match verb {
            "add" => {
                let wrong = |screen: &mut Value, why: &str| Err(kit::invalid(screen, payload, &[("domain", why.into())]));
                let Some(name) = domain(text(&payload["formValues"], "domain")) else {
                    return wrong(screen, "Enter a domain such as example.com");
                };
                if array(&screen["rows"]).iter().any(|d| d["id"] == name) {
                    return wrong(screen, "This domain is already on the list");
                }
                kit::typed(screen, payload);
                self.change(Method::POST, &format!("/{list}"), Body::Json(json!({"id": name, "active": true}))).await?;
                Ok(After::Done("Domain Added".into(), name))
            }
            "list" => {
                let (list, id) = (text(&data, "list"), text(&data, "id"));
                self.change(Method::POST, &format!("/{list}"), Body::Json(json!({"id": id, "active": true}))).await?;
                Ok(After::Said(format!("Added to the {list}"), format!("*.{id}")))
            }
            "toggle" => {
                let (id, active) = (text(&data, "id"), data["active"] == true);
                self.change(Method::PATCH, &format!("/{list}/hex:{}", hex(id)), Body::Json(json!({"active": active}))).await?;
                Ok(After::Changed(if active { "Domain Activated" } else { "Domain Deactivated" }.into(), id.into()))
            }
            "delete" => {
                let id = data.as_str().unwrap_or_default();
                if !kit::confirm(ctx, &format!("Delete {id}?"), &format!("It is removed from the {list}."), "Delete").await? {
                    return Ok(After::Stay);
                }
                self.change(Method::DELETE, &format!("/{list}/hex:{}", hex(id)), Body::Empty).await?;
                Ok(After::Changed("Domain Deleted".into(), id.into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "status" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        return NextDns::status().await.map(|said| sdk::no_view(&said)).map_err(|fault| fault.message);
    }
    let app = NextDns { command: command.to_owned(), preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_offered_with_its_parents() {
        assert_eq!(parents("a.b.example.com"), ["a.b.example.com", "b.example.com", "example.com"]);
        assert!(parents("localhost").is_empty() && parents("").is_empty());
        assert_eq!(parents("1.2.3.4.5.6.example.com").len(), LEVELS);
        assert_eq!(parents("1.2.3.4.5.6.example.com").last(), Some(&"example.com"));
        assert_eq!(hex("a.ы"), "612ed18b");
    }

    #[test]
    fn domains_are_checked() {
        assert_eq!(domain(" *.Example.COM. ").as_deref(), Some("example.com"));
        assert_eq!(domain("пример.рф").as_deref(), Some("xn--e1afmkfd.xn--p1ai"));
        for bad in ["", "example", "https://example.com", "example.com/x", "a b.com", "-a.com", "1.2.3.4", "a..com", "me@example.com"] {
            assert_eq!(domain(bad), None, "{bad}");
        }
        assert_eq!(domain(&format!("{}.com", "a".repeat(64))), None);
    }

    #[test]
    fn a_refusal_is_found_whatever_the_status() {
        let api = Api::new("https://a.example").signed("X-Api-Key", "", "s3cret");
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.as_bytes().to_vec() };
        let fault = NextDns::answer(&api, reply(200, r#"{"errors": [{"code": "authRequired"}]}"#)).unwrap_err();
        assert!(fault.settings);
        let fault = NextDns::answer(&api, reply(400, r#"{"errors": [{"code": "odd", "detail": "s3cret"}]}"#)).unwrap_err();
        assert_eq!(fault.message, "NextDNS refused: odd …");
        assert!(NextDns::answer(&api, reply(500, "<html>")).unwrap_err().message.contains("500"));
        assert_eq!(NextDns::answer(&api, reply(204, "")), Ok(Value::Null));
    }
}
