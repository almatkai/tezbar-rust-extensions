//! The sites of a Fathom Analytics account.
use crate::kit::{self, array, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.usefathom.com/v1/sites";
const DASHBOARD: &str = "https://app.usefathom.com";

struct Fathom {
    token: String,
    creating: bool,
}

fn dashboard(site: &str) -> String {
    kit::address(&format!("{DASHBOARD}/"), &[("range", "last_7_days"), ("site", site)])
}

/// Fathom sends a request without a valid token to its sign-in page.
fn judge(reply: web::Reply) -> Result<Value, Fault> {
    if matches!(reply.status, 301 | 302 | 401) {
        let link = Some(("Open API Settings", "https://app.usefathom.com/api"));
        return Err(Fault::setup("Not Signed In", "Fathom did not accept the API token. Check it in the extension settings.", link));
    }
    if matches!(reply.status, 400 | 422) {
        // Fathom says in words which field it does not like.
        let said = reply.json().unwrap_or(Value::Null);
        let reason = ui::clean_line(said["error"].as_str().or(said["message"].as_str()).unwrap_or("Fathom did not accept these values."), 300);
        return Err(Fault::titled("Not Accepted", reason));
    }
    kit::judge(reply, "Fathom")
}

impl Fathom {
    fn request(&self, method: reqwest::Method, url: &str) -> web::Request {
        web::Request::new(method, url).bearer(&self.token).header("Accept", "application/json")
    }
}

impl App for Fathom {
    fn home(&self, _: &Value) -> Value {
        if self.creating { json!({"kind": "create", "sharing": "none"}) } else { kit::listing("sites", json!({})) }
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.token.is_empty() {
            let link = Some(("Open API Settings", "https://app.usefathom.com/api"));
            return Err(Fault::setup("API Token Needed", "Create an API token in Fathom under Settings, API, and enter it in the extension settings.", link));
        }
        if text(screen, "kind") != "sites" {
            return Ok(());
        }
        let appending = screen["appending"] == true;
        let mut rows = if appending { array(&screen["rows"]).to_vec() } else { vec![] };
        let mut query = vec![("limit", "100")];
        let last = rows.last().map(|site| text(site, "id").to_owned()).unwrap_or_default();
        if appending && !last.is_empty() {
            query.push(("starting_after", &last));
        }
        let url = kit::address(API, &query);
        let answer = judge(kit::read(|| self.request(reqwest::Method::GET, &url)).await?)?;
        let Some(sites) = answer["data"].as_array() else {
            return Err(Fault::titled("Unreadable Answer", "Fathom sent something other than a list of sites."));
        };
        for site in sites {
            let id = kit::id(&site["id"]);
            if !id.is_empty() && !rows.iter().any(|known| text(known, "id") == id) {
                rows.push(json!({"id": id, "name": ui::clean_line(text(site, "name"), 300), "sharing": text(site, "sharing")}));
            }
        }
        screen["more"] = json!(answer["has_more"] == true && !sites.is_empty());
        screen["rows"] = json!(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "create" => return draw_form(screen, view),
            "created" => return draw_created(screen, view),
            _ => {}
        }
        let (found, hidden) = kit::window(screen, array(&screen["rows"]).iter(), |site| format!("{}\n{}", text(site, "name"), text(site, "id")));
        let mut rows = vec![];
        for site in found {
            let (id, name) = (text(site, "id"), text(site, "name"));
            let mut actions = vec![];
            kit::link(view, &mut actions, &format!("Open {name} Dashboard"), &dashboard(id));
            actions.push(kit::danger(view, "Delete Site", "delete", site.clone()));
            actions.push(kit::refresh(view));
            rows.push(Row { id, title: name, subtitle: id, icon: kit::icon("globe", "purple"), actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let ids = [kit::refresh(view)];
            rows.push(kit::nothing(screen, "No Sites", "This Fathom account has no sites yet. The Create Site command adds one.", &ids));
        }
        Page::new("Fathom Analytics", kit::searchable(screen, "Search sites", hidden, rows))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "sharing" => {
                screen["sharing"] = json!(kit::given(payload, "value"));
                Ok(After::Redraw)
            }
            "create" => self.create(ctx, payload, screen).await,
            "delete" => {
                let (id, name) = (text(&data, "id"), text(&data, "name"));
                let message = format!("“{name}” ({id}) and all its statistics will be removed from Fathom. This cannot be undone.");
                if !kit::confirm(ctx, &format!("Delete {name}?"), &message, "Delete Site").await? {
                    return Ok(After::Stay);
                }
                let url = format!("{API}/{}", sdk::encode_component(id));
                judge(kit::write(self.request(reqwest::Method::DELETE, &url)).await?)?;
                kit::changed("Deleted Site", name)
            }
            _ => Ok(After::Redraw),
        }
    }
}

impl Fathom {
    async fn create(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let name = kit::given(payload, "name");
        let sharing = match kit::given(payload, "sharing") {
            known @ ("private" | "public") => known,
            _ => "none",
        };
        // A password may begin or end with a space.
        let password = text(&payload["formValues"], "share_password");
        screen["sharing"] = json!(sharing);
        let mut errors = vec![];
        if name.is_empty() {
            errors.push(("name", "Enter a name for the site".to_owned()));
        }
        if sharing == "private" && password.is_empty() {
            errors.push(("share_password", "A private dashboard needs a password".to_owned()));
        }
        if !errors.is_empty() {
            return Err(kit::invalid(screen, payload, &errors));
        }
        kit::typed(screen, payload);
        let mut body = json!({"name": name, "sharing": sharing});
        if sharing == "private" {
            body["share_password"] = json!(password);
        }
        let made = judge(kit::write(self.request(reqwest::Method::POST, API).body(web::Body::Json(body))).await?)?;
        let id = kit::id(&made["id"]);
        if id.is_empty() {
            return Err(Fault::titled("Unreadable Answer", "Fathom answered without the ID of the new site. Look in Check Website Stats before trying again."));
        }
        let copied = sdk::copy(ctx, &id).await.and_then(|reply| ui::checked(reply, "")).is_ok();
        let next = json!({"kind": "created", "id": id, "name": name});
        let message = if copied { "The site ID is on your clipboard" } else { "The site ID could not be copied; use Copy Site ID" };
        Ok(After::Next(next, "Created Site".into(), message.into()))
    }
}

fn draw_form(screen: &Value, view: &mut View) -> Page {
    let actions = vec![view.submit("Create Site", "create", Value::Null)];
    let options = json!([["none", "None"], ["private", "Private"], ["public", "Public"]]);
    let sharing = text(screen, "sharing");
    let callback = kit::live(view, "sharing");
    let mut fields = vec![
        kit::field("TextField", "name", "Site Name", screen, json!(""), json!({"placeholder": "My Website"})),
        kit::field("Dropdown", "sharing", "Sharing", screen, json!("none"), json!({"options": options, "value": sharing, "actionId": callback})),
    ];
    if sharing == "private" {
        fields.push(kit::field("PasswordField", "share_password", "Password", screen, json!(""), json!({"placeholder": "Password for the shared dashboard"})));
    }
    Page::new("Create Site", kit::form(fields, actions))
}

fn draw_created(screen: &Value, view: &mut View) -> Page {
    let (id, name) = (text(screen, "id"), text(screen, "name"));
    let mut actions = vec![];
    kit::link(view, &mut actions, "Open Site", &dashboard(id));
    actions.push(kit::copy(view, "Copy Site ID", id, "Site ID Copied"));
    let markdown = format!("# {}\n\nThe site was created. Its ID is {}.", ui::escape_markdown(name), kit::fenced(id));
    Page::new("Created Site", kit::detail(&markdown, vec![kit::fact("Site ID", id)], actions))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "open-dashboard" {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        ui::open_url(ctx, DASHBOARD).await?;
        return Ok(sdk::no_view("Opened Fathom Analytics"));
    }
    let token = text(&payload["preferences"], "apiToken").trim().to_owned();
    kit::serve(&Fathom { token, creating: command == "create-site" }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dashboard_address_is_encoded() {
        assert_eq!(dashboard("AB&C"), "https://app.usefathom.com/?range=last_7_days&site=AB%26C");
    }

    #[test]
    fn answers_of_the_service() {
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.into() };
        assert!([302, 401].iter().all(|status| judge(reply(*status, "")).unwrap_err().settings));
        assert_eq!(judge(reply(400, "{\"error\":\"Имя занято\"}")).unwrap_err().message, "Имя занято");
        assert_eq!(judge(reply(422, "<b>")).unwrap_err().title, "Not Accepted");
        assert_eq!(judge(reply(200, "{\"data\":[]}")).unwrap(), json!({"data": []}));
    }
}
