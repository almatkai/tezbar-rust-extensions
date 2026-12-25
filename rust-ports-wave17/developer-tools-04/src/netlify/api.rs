//! Requests to Netlify, and the team that every command works for.
use crate::kit::{self, array, id, text, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Reply, Request}};

const API: &str = "https://api.netlify.com/api/v1";
pub const APP: &str = "https://app.netlify.com";
pub const STORE: &str = "choices";

#[derive(Clone)]
pub struct Netlify {
    token: String,
}

/// One part of a path. An empty or relative part would change which address is asked.
pub fn segment(raw: &str) -> String {
    if matches!(raw.trim(), "" | "." | "..") {
        return "_".into();
    }
    sdk::encode_component(raw.trim())
}

/// Whether the `Link` header names a next page.
fn has_next(reply: &Reply) -> bool {
    reply.header("link").is_some_and(|links| links.split(',').any(|link| link.split(';').skip(1).any(|part| part.trim().replace('"', "").eq_ignore_ascii_case("rel=next"))))
}

impl Netlify {
    pub fn new(prefs: &Value) -> Result<Self, Fault> {
        let token = text(prefs, "token").trim();
        if token.is_empty() {
            return Err(Fault::setup(
                "Connect Netlify",
                "Enter a personal access token in the extension settings. You can create one in Netlify under User settings, Applications.",
                ("Open Access Tokens", "https://app.netlify.com/user/applications#personal-access-tokens"),
            ));
        }
        Ok(Self { token: token.into() })
    }

    fn request(&self, method: Method, path: &str, query: &[(&str, &str)]) -> Request {
        let base = format!("{API}{path}");
        let url = if query.is_empty() { base } else { kit::address(&base, query) };
        Request::new(method, url).bearer(&self.token).header("Accept", "application/json").limit(16 * 1024 * 1024).timeout(30)
    }

    /// An answer and whether there is another page.
    pub async fn page(&self, path: &str, query: &[(&str, &str)]) -> Result<(Value, bool), Fault> {
        let reply = kit::read(|| self.request(Method::GET, path, query)).await?;
        let more = has_next(&reply);
        Ok((judge(reply)?, more))
    }

    pub async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, Fault> {
        Ok(self.page(path, query).await?.0)
    }

    pub async fn send(&self, method: Method, path: &str, query: &[(&str, &str)], body: Value) -> Result<Value, Fault> {
        let mut request = self.request(method, path, query);
        if !body.is_null() {
            request = request.body(Body::Json(body));
        }
        judge(kit::write(request).await?)
    }

    /// The answer, or nothing when Netlify says that it does not exist.
    pub async fn maybe(&self, path: &str, query: &[(&str, &str)]) -> Result<Option<Value>, Fault> {
        match self.get(path, query).await {
            Ok(value) => Ok(Some(value)),
            Err(fault) if fault.title == "Not Found" => Ok(None),
            Err(fault) => Err(fault),
        }
    }

    /// Plain text, for the changes of an agent run.
    pub async fn text(&self, path: &str, query: &[(&str, &str)]) -> Result<Option<String>, Fault> {
        let reply = kit::read(|| self.request(Method::GET, path, query)).await?;
        if reply.status == 404 {
            return Ok(None);
        }
        if reply.ok() {
            return Ok(Some(reply.text()));
        }
        judge(reply).map(|_| None)
    }
}

pub fn judge(reply: Reply) -> Result<Value, Fault> {
    let status = reply.status;
    let said = if reply.ok() { String::new() } else { reply.json().ok().map(|body| ui::clean_line(body["message"].as_str().or(body["error"].as_str()).unwrap_or_default(), 500)).unwrap_or_default() };
    kit::judge(reply, "Netlify").map_err(|mut fault| {
        match status {
            401 => {
                fault.settings = true;
                fault.title = "Token Not Accepted".into();
                fault.message = "Netlify did not accept the access token. It may have expired or been deleted. Enter a new one in the extension settings.".into();
                fault.link = Some(("Open Access Tokens".into(), "https://app.netlify.com/user/applications#personal-access-tokens".into()));
            }
            403 => fault.message = format!("Your role in the team or its plan does not allow this. {said}").trim().to_owned(),
            429 | 500..=599 => {}
            _ if !said.is_empty() => fault.message = said,
            _ => {}
        }
        fault
    })
}

fn team(raw: &Value) -> Value {
    let strict = matches!(raw["enforce_saml"].as_str(), Some("enforced_strict" | "enforced_with_fallback"));
    json!({
        "id": id(&raw["id"]), "name": text(raw, "name"), "slug": text(raw, "slug"), "role": text(raw, "role"), "allowed": kit::strings(&raw["roles_allowed"]),
        // Such a team takes its members from the sign-in service of the organization only.
        "saml": strict && raw["org_saml_enabled"] != true,
    })
}

/// Reads the teams once per screen and settles on one: the chosen, the remembered or the first.
pub async fn choose_team(netlify: &Netlify, ctx: &ExtensionContext, screen: &mut Value) -> Result<Value, Fault> {
    if screen["teams"].is_null() {
        let mut teams: Vec<Value> = array(&netlify.get("/accounts", &[]).await?).iter().map(team).filter(|team| !text(team, "slug").is_empty()).collect();
        teams.sort_by_key(|team| text(team, "name").to_lowercase());
        screen["teams"] = json!(teams);
        screen["team"] = Value::Null;
    }
    let teams = array(&screen["teams"]);
    let wanted = match text(&screen["team"], "slug") {
        "" => kit::recall(ctx, STORE).await["team"].take(),
        slug => json!(slug),
    };
    let Some(team) = teams.iter().find(|team| team["slug"] == wanted).or(teams.first()).cloned() else {
        return Err(Fault::titled("No Teams", "This token sees no Netlify team."));
    };
    screen["team"] = team.clone();
    Ok(team)
}

/// The choice between teams, when there is more than one.
pub fn team_dropdown(view: &mut View, screen: &Value, root: &mut Value) {
    let teams = array(&screen["teams"]);
    if teams.len() > 1 {
        root["props"]["searchBarAccessory"] = view.dropdown("Team", text(&screen["team"], "slug"), "team", teams.iter().map(|team| (text(team, "slug"), text(team, "name"))));
    }
}

pub async fn pick_team(ctx: &ExtensionContext, slug: &str, screen: &mut Value) -> Result<(), Fault> {
    let Some(team) = array(&screen["teams"]).iter().find(|team| team["slug"] == slug).cloned() else {
        return Err("This team is not in the list any more".into());
    };
    screen["team"] = team;
    (screen["shown"], screen["filter"]) = (Value::Null, Value::Null);
    kit::remember(ctx, STORE, "team", json!(slug)).await?;
    Ok(())
}

pub fn team_page(team: &Value, path: &str) -> String {
    format!("{APP}/teams/{}{path}", segment(text(team, "slug")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_pages_are_recognised() {
        let reply = |link: &str| Reply { status: 200, headers: [(reqwest::header::LINK, link.parse().unwrap())].into_iter().collect(), body: vec![] };
        assert!(has_next(&reply("<https://a.example/?page=2>; rel=\"next\", <https://a.example/?page=9>; rel=\"last\"")));
        assert!(has_next(&reply("<https://a.example/?a=1,2>; rel=next")));
        assert!(!has_next(&reply("<https://a.example/?page=1>; rel=\"prev\"")));
        assert_eq!((segment(".."), segment(""), segment("a/b")), ("_".into(), "_".into(), "a%2Fb".into()));
    }

    #[test]
    fn teams_with_enforced_sign_in_are_marked() {
        let saml = |raw: Value| team(&raw)["saml"] == true;
        assert!(saml(json!({"enforce_saml": "enforced_strict"})) && !saml(json!({"enforce_saml": "enforced_strict", "org_saml_enabled": true})) && !saml(json!({"enforce_saml": "not_enforced"})));
        let reply = |status, body: &str| Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(judge(reply(422, "{\"message\":\"Name is taken\"}")).unwrap_err().message, "Name is taken");
        assert!(judge(reply(401, "x")).unwrap_err().settings && judge(reply(403, "[]")).unwrap_err().message.ends_with("allow this."));
    }
}
