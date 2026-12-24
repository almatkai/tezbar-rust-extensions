//! Fly.io: the apps of an account, their machines and addresses.
use crate::kit::{self, array, aside, copy, danger, icon, note, refresh, show, stamp, tag, text, words, After, Api, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::web::Body;

const TOKENS: (&str, &str) = ("How to Get a Token", "https://fly.io/docs/security/tokens/");
const PAGES: usize = 10;
const QUERY: &str = "query($after: String) { apps(first: 100, after: $after) { pageInfo { hasNextPage endCursor } nodes { \
    id name state hostname createdAt organization { name } regions { code } vmSize { name memoryMb } \
    autoscaling { enabled strategy minCount maxCount } currentRelease { imageRef createdAt status } \
    ipAddresses { nodes { address type } } machines(active: true) { nodes { id state region } } \
    volumes { nodes { name region sizeGb state } } } } }";

struct Fly {
    preferences: Value,
}

/// Newer tokens have a scheme of their own; older ones are bearer tokens.
fn scheme(token: &str) -> (&'static str, &str) {
    let bare = token.strip_prefix("FlyV1 ").unwrap_or(token).trim();
    let new = token.starts_with("FlyV1 ") || ["fm1", "fm2"].iter().any(|start| bare.starts_with(start));
    (if new { "FlyV1 " } else { "Bearer " }, bare)
}

fn names(list: &Value, field: &str) -> String {
    array(list).iter().map(|entry| show(&entry[field])).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
}

impl Fly {
    fn api(&self, base: &str) -> Result<Api, Fault> {
        let token = kit::setting(&self.preferences, "authToken", "Fly.io token", Some(TOKENS))?;
        let (scheme, token) = scheme(&token);
        Ok(Api::new(base).signed("Authorization", scheme, token))
    }

    async fn apps(&self) -> Result<(Vec<Value>, bool), Fault> {
        let (api, mut rows, mut after) = (self.api("https://api.fly.io")?, vec![], Value::Null);
        for _ in 0..PAGES {
            // This only reads, although it is a POST.
            let ask = || api.request(Method::POST, "/graphql").body(Body::Json(json!({"query": QUERY, "variables": {"after": after}})));
            let mut body = api.json(&api.accepted(kit::read(ask).await?)?)?;
            if let Some(error) = array(&body["errors"]).first() {
                let why = api.censored(&show(&error["message"]));
                return Err(match text(&error["extensions"], "code") {
                    "UNAUTHORIZED" => Fault::setup("Access Refused", "Fly.io does not accept this token. Enter a new one in the extension settings.", Some(TOKENS)),
                    _ => Fault::titled("Fly.io Refused", why),
                });
            }
            rows.append(&mut kit::rows(&mut body, "/data/apps/nodes", "Fly.io answered without a list of apps")?);
            after = kit::take(&mut body, "/data/apps/pageInfo/endCursor");
            if body["data"]["apps"]["pageInfo"]["hasNextPage"] != true || after.is_null() {
                return Ok((rows, false));
            }
        }
        Ok((rows, true))
    }

    fn row(app: &Value, view: &mut View, again: &str) -> Value {
        let (name, host, state) = (text(app, "name"), text(app, "hostname"), text(app, "state"));
        let page = format!("https://fly.io/apps/{}", enc(name));
        let machines: Vec<&str> = array(&app["machines"]["nodes"]).iter().map(|m| text(m, "id")).filter(|id| !id.is_empty()).collect();
        let image = text(&app["currentRelease"], "imageRef");
        let mut actions = vec![
            view.action("Open Dashboard", "open", page.as_str()),
            view.action("Open Monitoring", "open", format!("{page}/monitoring")),
            view.action("Open Metrics", "open", format!("{page}/metrics")),
        ];
        if !host.is_empty() {
            actions.push(view.action("Open App", "open", format!("https://{host}")));
            actions.push(copy(view, "Copy Host Name", host, "Host name copied"));
        }
        for address in array(&app["ipAddresses"]["nodes"]).iter().map(|ip| text(ip, "address")).filter(|a| !a.is_empty()) {
            actions.push(copy(view, &format!("Copy {address}"), address, "Address copied"));
        }
        if !image.is_empty() {
            actions.push(copy(view, "Copy Image of Current Release", image, "Image copied"));
        }
        actions.push(again.to_owned());
        if state == "DEPLOYED" && !machines.is_empty() {
            actions.push(danger(view, "Restart App", "restart", json!({"app": name, "machines": machines})));
        }
        let color = match state {
            "DEPLOYED" => "green",
            "SUSPENDED" => "yellow",
            "DESTROYED" => "red",
            _ => "secondarytext",
        };
        let organization = show(&app["organization"]["name"]);
        let accessories = vec![note(names(&app["regions"], "code")), tag(words(&state.to_lowercase()), color)];
        let mut item = Row { id: name, title: name, subtitle: &organization, icon: icon("box", "purple"), accessories, actions, ..Row::default() }.build();
        let memory = app["vmSize"]["memoryMb"].as_f64().map(|mb| if mb < 1024.0 { format!("{mb} MB") } else { format!("{} GB", mb / 1024.0) });
        let scaling = &app["autoscaling"];
        let scaled = scaling["enabled"] == true;
        aside(
            &mut item,
            "",
            &[
                ("State", words(&state.to_lowercase())),
                ("Organization", organization.clone()),
                ("Host Name", host.into()),
                ("Regions", names(&app["regions"], "code")),
                ("Machines", array(&app["machines"]["nodes"]).iter().map(|m| format!("{} ({}, {})", show(&m["id"]), show(&m["region"]), show(&m["state"]))).collect::<Vec<_>>().join(", ")),
                ("Machine Size", [show(&app["vmSize"]["name"]), memory.unwrap_or_default()].join(" ").trim().to_owned()),
                ("Autoscaling", if scaled { format!("{} to {}", show(&scaling["minCount"]), show(&scaling["maxCount"])) } else { String::new() }),
                ("Volumes", array(&app["volumes"]["nodes"]).iter().map(|v| format!("{} ({} GB, {})", show(&v["name"]), show(&v["sizeGb"]), show(&v["region"]))).collect::<Vec<_>>().join(", ")),
                ("Addresses", names(&app["ipAddresses"]["nodes"], "address")),
                ("Release", words(text(&app["currentRelease"], "status"))),
                ("Released", stamp(text(&app["currentRelease"], "createdAt"))),
                ("Image", image.into()),
                ("Created", stamp(text(app, "createdAt"))),
            ],
        );
        item
    }
}

impl App for Fly {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (rows, cut) = self.apps().await?;
        (screen["rows"], screen["cut"]) = (json!(rows), json!(cut));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let search = |app: &Value| [text(app, "name"), text(app, "hostname"), text(&app["organization"], "name"), &names(&app["regions"], "code")].join(" ");
        let window = kit::window(screen, array(&screen["rows"]), search);
        let mut rows: Vec<Value> = window.rows.iter().map(|app| Self::row(app, view, &again)).collect();
        let any = !rows.is_empty();
        if !any {
            rows.push(window.nothing("No Apps", "Apps of your Fly.io account appear here.", &[again]));
        }
        Page::new("Apps", window.list("Search apps", rows, json!({"isShowingDetail": any})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        if verb != "restart" {
            return Ok(After::Redraw);
        }
        let (app, machines) = (text(&data, "app"), array(&data["machines"]));
        let api = self.api("https://api.machines.dev/v1")?;
        let count = if machines.len() == 1 { "Its machine restarts".into() } else { format!("Its {} machines restart one after another", machines.len()) };
        if !kit::confirm(ctx, &format!("Restart {app}?"), &format!("{count}. The app may not answer in the meantime."), "Restart").await? {
            return Ok(After::Stay);
        }
        for (done, machine) in machines.iter().enumerate() {
            let path = format!("/apps/{}/machines/{}/restart", kit::part(app)?, kit::part(&show(machine))?);
            if let Err(fault) = api.write(Method::POST, &path, Body::Empty).await {
                let title = format!("Restarted {done} of {} Machines", machines.len());
                return Err(Fault::titled(&title, format!("{}: {}", show(machine), fault.message)));
            }
        }
        Ok(After::Changed("App Restarted".into(), app.into()))
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Fly { preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_token_gets_its_scheme() {
        assert_eq!(scheme("abc123"), ("Bearer ", "abc123"));
        assert_eq!(scheme("fm2_abc,fm2_def"), ("FlyV1 ", "fm2_abc,fm2_def"));
        assert_eq!(scheme("FlyV1 fm2_abc"), ("FlyV1 ", "fm2_abc"));
        assert_eq!(scheme("FlyV1 other"), ("FlyV1 ", "other"));
    }

    #[test]
    fn missing_fields_do_not_break_a_row() {
        let mut view = View::default();
        let row = Fly::row(&json!({"name": "приложение", "machines": null, "regions": [{}, {"code": "fra"}]}), &mut view, "again");
        assert_eq!(row["props"]["title"], "приложение");
        assert!(!view.actions.iter().any(|a| a["title"] == "Restart App"));
        assert_eq!(names(&json!([{}, {"code": "fra"}, {"code": "ams"}]), "code"), "fra, ams");
    }
}
