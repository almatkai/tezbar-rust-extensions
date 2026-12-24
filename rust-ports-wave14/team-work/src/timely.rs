//! Timely: list projects and create new ones, with the user's own OAuth application.
//!
//! Timely returns to a web page after the sign-in. The user copies the code, or the whole
//! address of that page, into a form here, so no local server is needed.
use crate::{
    kit::{self, array, field, id, refresh, show, text, After, App, Fault, Page, Row, View},
    vault,
};
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const API: &str = "https://api.timelyapp.com/1.1";
/// Shows the code on a Timely page. Any address registered for the application works too.
const SHOW_CODE: &str = "urn:ietf:wg:oauth:2.0:oob";
const VAULT: &str = "account";
const PAGE: usize = 100;

struct Timely {
    preferences: Value,
    command: String,
}

/// The code from what was pasted: the code alone or the address of the last page.
fn code_of(raw: &str, state: &str) -> Result<String, String> {
    let raw = raw.trim();
    let Ok(url) = Url::parse(raw) else {
        let valid = !raw.is_empty() && raw.len() <= 4000 && !raw.contains(char::is_whitespace);
        return if valid { Ok(raw.to_owned()) } else { Err("Paste the code or the address of the page Timely sent you to".into()) };
    };
    let value = |name: &str| url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
    if let Some(error) = value("error") {
        return Err(format!("Timely refused the sign-in: {}", ui::clean_line(&value("error_description").unwrap_or(error), 200)));
    }
    if value("state").is_some_and(|found| found != state) {
        return Err("This address belongs to another sign-in. Open the sign-in page again.".into());
    }
    value("code").filter(|code| !code.is_empty()).ok_or_else(|| "This address has no code".into())
}

fn redirect_of(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw == SHOW_CODE {
        return Some(raw.into());
    }
    let url = Url::parse(raw).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some()).then(|| raw.to_owned())
}

fn random() -> Result<String, String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "Could not start the sign-in")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn client_color(project: &Value) -> Value {
    let color = text(&project["client"], "color").trim_start_matches('#');
    let valid = color.len() == 6 && color.bytes().all(|b| b.is_ascii_hexdigit());
    kit::icon("circle-filled", &if valid { format!("#{color}") } else { "SecondaryText".into() })
}

impl Timely {
    fn client(&self) -> Result<(String, String), Fault> {
        let hint = "Create an application in Timely under Settings, OAuth Applications.";
        Ok((kit::setting(&self.preferences, "clientId", "Client ID", hint)?, kit::setting(&self.preferences, "clientSecret", "Client Secret", hint)?))
    }

    /// What is saved for this application.
    async fn saved(&self, ctx: &ExtensionContext) -> Result<Value, Fault> {
        let client = self.client()?.0;
        let saved = vault::load(ctx, VAULT).await?;
        Ok(if saved["client"] == client { saved } else { json!({"client": client}) })
    }

    /// Gets tokens for a code or a refresh token and saves them.
    async fn exchange(&self, ctx: &ExtensionContext, grant: &[(&str, &str)]) -> Result<String, Fault> {
        let (client, secret) = self.client()?;
        let mut form = vec![("client_id".to_owned(), client.clone()), ("client_secret".to_owned(), secret.clone())];
        form.extend(grant.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())));
        let request = web::Request::new(Method::POST, format!("{API}/oauth/token")).header("Accept", "application/json").body(web::Body::Form(form));
        let mut secrets = vec![secret.as_str()];
        secrets.extend(grant.iter().filter(|(name, _)| ["code", "refresh_token"].contains(name)).map(|(_, value)| *value));
        let body = kit::answer(request.send().await?, &secrets)?;
        let token = text(&body, "access_token").to_owned();
        if token.is_empty() {
            return Err("Timely did not send an access token".into());
        }
        let old = grant.iter().find(|(name, _)| *name == "refresh_token").map(|(_, value)| *value).unwrap_or_default();
        let renew = [text(&body, "refresh_token"), old].into_iter().find(|s| !s.is_empty());
        // Without a lifetime the token does not expire.
        let expires = body["expires_in"].as_i64().map(|seconds| Utc::now().timestamp().saturating_add(seconds));
        vault::save(ctx, VAULT, json!({"client": client, "token": token, "refresh": renew, "expires": expires})).await?;
        Ok(token)
    }

    /// A token that should work, or `None` when the user has to sign in.
    async fn token(&self, ctx: &ExtensionContext, renew: bool) -> Result<Option<String>, Fault> {
        let saved = self.saved(ctx).await?;
        let token = text(&saved, "token");
        let old = saved["expires"].as_i64().is_some_and(|at| at - 60 < Utc::now().timestamp());
        if token.is_empty() || !(renew || old) {
            return Ok(Some(token.to_owned()).filter(|t| !t.is_empty()));
        }
        let refresh = text(&saved, "refresh");
        if refresh.is_empty() {
            return Ok(None);
        }
        match self.exchange(ctx, &[("grant_type", "refresh_token"), ("refresh_token", refresh)]).await {
            Ok(token) => Ok(Some(token)),
            Err(fault) if matches!(fault.status, 400 | 401) => Ok(None),
            Err(fault) => Err(fault),
        }
    }

    async fn get(token: &str, path: &str) -> Result<Value, Fault> {
        let url = format!("{API}/{path}");
        let request = || web::Request::get(&url).bearer(token).header("Accept", "application/json").limit(16 * 1024 * 1024);
        kit::answer(kit::read(request).await?, &[token])
    }

    async fn fill(&self, token: &str, screen: &mut Value) -> Result<(), Fault> {
        if screen["account"].is_null() {
            let accounts = kit::listed(&Self::get(token, "accounts").await?, "")?;
            let account = accounts.first().map(|a| id(&a["id"])).filter(|s| !s.is_empty());
            screen["account"] = json!(account.ok_or_else(|| Fault::titled("No Account", "Your Timely user has no account."))?);
        }
        let account = enc(text(screen, "account"));
        if self.command == "create-project" {
            let mut clients = kit::listed(&Self::get(token, &format!("{account}/clients?show=active")).await?, "")?;
            if clients.is_empty() {
                return Err(Fault::titled("No Clients", "Every project belongs to a client. Create a client in Timely first."));
            }
            clients.sort_by_cached_key(|c| text(c, "name").to_lowercase());
            screen["clients"] = clients.iter().map(|c| json!([id(&c["id"]), show(&c["name"])])).collect();
            return Ok(());
        }
        let offset = if screen["appending"] == true { array(&screen["rows"]).len() } else { 0 };
        let rows = kit::listed(&Self::get(token, &format!("{account}/projects?limit={PAGE}&offset={offset}")).await?, "")?;
        let full = rows.len() >= PAGE;
        let rows = rows.iter().map(|p| json!({"id": id(&p["id"]), "name": show(&p["name"]), "client": {"name": p["client"]["name"], "color": p["client"]["color"]}}));
        // A server that ignores the offset must not fill the list with copies.
        let known: Vec<Value> = if offset > 0 { array(&screen["rows"]).iter().map(|p| p["id"].clone()).collect() } else { vec![] };
        let rows: Vec<Value> = rows.filter(|p| !known.contains(&p["id"])).collect();
        screen["more"] = if full && !rows.is_empty() { json!(true) } else { Value::Null };
        kit::collect(screen, rows);
        Ok(())
    }

    async fn open_sign_in(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let Some(redirect) = redirect_of(text(&payload["formValues"], "redirect")) else {
            return Err(kit::invalid(screen, payload, &[("redirect", "Enter the callback address of your Timely application".into())]));
        };
        let client = self.client()?.0;
        let state = random()?;
        vault::save(ctx, VAULT, json!({"client": client, "pending": {"state": state, "redirect": redirect}})).await?;
        let query = kit::query(&[("response_type", "code"), ("redirect_uri", &redirect), ("client_id", &client), ("state", &state)]);
        ui::open_url(ctx, &format!("{API}/oauth/authorize?{query}")).await?;
        screen["pending"] = json!(true);
        Ok(After::Said("Sign-In Page Opened".into(), "Allow access there, then paste the code here".into()))
    }

    async fn connect(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let saved = self.saved(ctx).await?;
        let pending = &saved["pending"];
        if !pending.is_object() {
            return Err(Fault::titled("Not Connected", "Open the sign-in page first."));
        }
        let code = code_of(text(&payload["formValues"], "codeSecret"), text(pending, "state")).map_err(|error| kit::invalid(screen, payload, &[("codeSecret", error)]))?;
        let grant = [("grant_type", "authorization_code"), ("code", code.as_str()), ("redirect_uri", text(pending, "redirect"))];
        self.exchange(ctx, &grant).await.map_err(|fault| {
            let hint = if matches!(fault.status, 400 | 401) { ". A code works only once and for a short time, and the callback address must be the one in your Timely application." } else { "" };
            Fault { title: "Not Connected".into(), message: format!("{}{hint}", fault.message.trim_end_matches('.')), ..fault }
        })?;
        *screen = self.home(payload);
        Ok(After::Changed("Connected to Timely".into(), String::new()))
    }

    async fn create(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let round = screen["round"].as_u64().unwrap_or(0);
        let (name_id, client_id) = (format!("name#{round}"), format!("client#{round}"));
        let name = ui::clean_line(text(&payload["formValues"], &name_id), 250);
        let client = text(&payload["formValues"], &client_id).to_owned();
        if name.is_empty() {
            return Err(kit::invalid(screen, payload, &[(&name_id, "Enter a project name".into())]));
        }
        let number = client.parse::<u64>().ok().filter(|_| array(&screen["clients"]).iter().any(|c| c[0] == client.as_str()));
        let Some(number) = number else {
            return Err(kit::invalid(screen, payload, &[(&client_id, "Choose a client".into())]));
        };
        let token = self.token(ctx, false).await?.ok_or_else(|| Fault::titled("Not Connected", "Refresh this screen and sign in again."))?;
        let account = text(screen, "account").to_owned();
        let user = Self::get(&token, &format!("{}/users/current", enc(&account))).await?;
        if !user["id"].is_number() {
            return Err("Timely did not say who you are".into());
        }
        let body = json!({"project": {
            "name": name, "client_id": number, "users": [{"user_id": user["id"], "hour_rate": 0}], "rate_type": "project", "active": true,
        }});
        let request = web::Request::post(format!("{API}/{}/projects", enc(&account)), body).bearer(&token).header("Accept", "application/json");
        let project = kit::answer(kit::write(request).await?, &[&token])?;
        screen["round"] = json!(round + 1);
        screen["values"] = Value::Null;
        let link = project_url(&account, &id(&project["id"]));
        // The project exists, whether or not the browser opens.
        let _ = ui::open_url(ctx, &link).await;
        Ok(After::Push(json!({"name": "created", "title": name, "link": link})))
    }

    fn draw_connect(screen: &Value, view: &mut View) -> Page {
        let open = view.submit("Open Sign-In Page", "sign-in", Value::Null);
        let finish = view.submit("Finish Connecting", "connect", Value::Null);
        let actions = if screen["pending"] == true { vec![finish, open] } else { vec![open, finish] };
        let steps = "1. Open the sign-in page and allow access.\n2. Copy the code Timely shows, or the whole address of the page you end up on.\n3. Paste it below and finish.";
        let mut fields = vec![kit::describe("Connect Timely", steps)];
        if screen["expired"] == true {
            fields.insert(0, kit::describe("Signed out", "Timely no longer accepts the saved sign-in."));
        }
        fields.push(field("TextField", "redirect", "Callback address", screen, json!(SHOW_CODE), json!({"info": "It must be the same as in your Timely application"})));
        fields.push(field("TextField", "codeSecret", "Code or address", screen, json!(""), json!({"placeholder": "Paste it here after the sign-in"})));
        Page::new("Connect Timely", kit::form(fields, actions))
    }

    fn draw_projects(screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let out = view.action("Sign Out", "sign-out", Value::Null);
        let account = text(screen, "account");
        let children = array(&screen["rows"])
            .iter()
            .map(|project| {
                let client = show(&project["client"]["name"]);
                let actions = vec![
                    view.action("Open in Browser", "open", project_url(account, text(project, "id"))),
                    kit::copy(view, "Copy Project Name", text(project, "name"), "Project name copied"),
                    again.clone(),
                    out.clone(),
                ];
                Row {
                    id: &format!("project-{}", text(project, "id")),
                    title: text(project, "name"),
                    subtitle: if client.is_empty() { "No client" } else { &client },
                    icon: client_color(project),
                    keywords: vec![client.clone()],
                    actions,
                    ..Row::default()
                }
                .build()
            })
            .collect();
        let children = kit::rows_or(children, "No Projects", "Use the command Create Project to add one.", &[again, out]);
        Page::new("Projects", kit::list(children, kit::paged("Search projects", screen)))
    }

    fn draw_created(screen: &Value, view: &mut View) -> Page {
        let (title, link) = (text(screen, "title"), text(screen, "link"));
        let actions = vec![view.action("Open in Browser", "open", link), kit::copy(view, "Copy Project Link", link, "Project link copied"), view.action("Create Another Project", "back", Value::Null)];
        let markdown = format!("# {}\n\nThe project was created in Timely.", ui::escape_markdown(title));
        Page::new("Project Created", kit::detail(&markdown, &[("Link", link.into())], actions))
    }
}

fn project_url(account: &str, project: &str) -> String {
    format!("https://app.timelyapp.com/{}/projects/{}", enc(account), enc(project))
}

impl App for Timely {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": self.command})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["name"] == "created" {
            return Ok(());
        }
        screen["connect"] = Value::Null;
        for renew in [false, true] {
            let Some(token) = self.token(ctx, renew).await? else {
                screen["expired"] = json!(renew);
                break;
            };
            match self.fill(&token, screen).await {
                Err(fault) if fault.status == 401 => screen["expired"] = json!(true),
                done => return done,
            }
        }
        screen["pending"] = json!(self.saved(ctx).await?["pending"].is_object());
        screen["connect"] = json!(true);
        screen["more"] = Value::Null;
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["connect"] == true {
            return Self::draw_connect(screen, view);
        }
        match text(screen, "name") {
            "created" => Self::draw_created(screen, view),
            "create-project" => {
                let round = screen["round"].as_u64().unwrap_or(0);
                let save = view.submit("Create Project", "create", Value::Null);
                let fields = vec![
                    field("TextField", &format!("name#{round}"), "Project name", screen, json!(""), json!({"placeholder": "Website redesign", "required": true})),
                    field("Dropdown", &format!("client#{round}"), "Client", screen, screen["clients"][0][0].clone(), json!({"options": screen["clients"]})),
                ];
                Page::new("Create Project", kit::form(fields, vec![save]))
            }
            _ => Self::draw_projects(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "sign-in" => self.open_sign_in(ctx, payload, screen).await,
            "connect" => self.connect(ctx, payload, screen).await,
            "create" => self.create(ctx, payload, screen).await,
            "sign-out" => {
                if !kit::confirm(ctx, "Sign out of Timely?", "The saved sign-in is removed from this computer.", "Sign Out").await? {
                    return Ok(After::Stay);
                }
                vault::clear(ctx, VAULT).await?;
                *screen = self.home(payload);
                Ok(After::Changed("Signed Out".into(), String::new()))
            }
            _ => Ok(After::Stay),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Timely { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_found_in_what_was_pasted() {
        assert_eq!(code_of(" abc-1 ", "s"), Ok("abc-1".into()));
        assert_eq!(code_of("https://a.example/cb?code=x%2Fy&state=s", "s"), Ok("x/y".into()));
        assert_eq!(code_of("https://a.example/cb?code=x", "s"), Ok("x".into()));
        for bad in ["", "two words", "https://a.example/cb?code=x&state=other", "https://a.example/cb?state=s", "https://a.example/cb?code="] {
            assert!(code_of(bad, "s").is_err(), "{bad}");
        }
        assert!(code_of("https://a.example/cb?error=access_denied&error_description=No%20thanks", "s").unwrap_err().ends_with("No thanks"));
    }

    #[test]
    fn callback_addresses_are_checked() {
        assert!(redirect_of(SHOW_CODE).is_some() && redirect_of(" http://localhost:8080/cb ").is_some());
        for bad in ["", "localhost", "javascript:alert(1)", "urn:other"] {
            assert_eq!(redirect_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn colors_come_from_the_client() {
        assert_eq!(client_color(&json!({"client": {"color": "ff00AA"}}))["tintColor"], "#ff00AA");
        assert_eq!(client_color(&json!({"client": {"color": "red;"}}))["tintColor"], "SecondaryText");
        assert_eq!(random().unwrap().len(), 32);
    }
}
