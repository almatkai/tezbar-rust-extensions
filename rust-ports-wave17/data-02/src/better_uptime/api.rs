//! The Better Stack API: one token, an optional team, and lists in pages.
use crate::kit::{self, array, text, Fault};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web::{Body, Reply, Request}};

const API: &str = "https://incidents.betterstack.com/api";
const TEAMS: &str = "https://betterstack.com/api/v3/teams";
const STORE: &str = "team";
const LINK: Option<(&str, &str)> = Some(("Open API Tokens", "https://betterstack.com/settings/api-tokens/0"));

pub const MONITORS: &str = "/v4/monitors";
pub const MONITOR_GROUPS: &str = "/v3/monitor-groups";
pub const HEARTBEATS: &str = "/v4/heartbeats";
pub const HEARTBEAT_GROUPS: &str = "/v3/heartbeat-groups";
pub const INCIDENTS: &str = "/v8/incidents";
pub const SCHEDULES: &str = "/v5/on-call-schedules";

pub struct Api {
    pub key: String,
    /// The team from the settings. A team chosen with Switch Team comes first.
    pub team: String,
}

/// Better Stack explains a failure as a text, as a list, or as texts by field.
fn explained(errors: &Value) -> String {
    let words = |value: &Value| match value {
        Value::Array(many) => many.iter().map(kit::show).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        one => kit::show(one),
    };
    let said = match errors {
        Value::Object(fields) => fields.iter().map(|(field, said)| if field == "base" { words(said) } else { format!("{field}: {}", words(said)) }).collect::<Vec<_>>().join("; "),
        other => words(other),
    };
    ui::clean_line(&said, 500)
}

/// Copies the wanted attributes of an item next to its ID.
pub fn slim(item: &Value, names: &[&str]) -> Value {
    let mut out = json!({"id": kit::id(&item["id"])});
    for name in names {
        out[*name] = item["attributes"][*name].clone();
    }
    out
}

impl Api {
    pub fn ready(&self) -> Result<(), Fault> {
        if self.key.is_empty() {
            return Err(Fault::setup("API Token Needed", "Create an API token in Better Stack under API tokens, Team-based tokens, Incidents API tokens, and enter it in the extension settings.", LINK));
        }
        Ok(())
    }

    fn judge(&self, reply: Reply) -> Result<Value, Fault> {
        if reply.status == 401 {
            return Err(Fault::setup("Not Signed In", "Better Stack did not accept the API token. Check it in the extension settings.", LINK));
        }
        if (400..500).contains(&reply.status) && reply.status != 429 {
            let said = explained(&reply.json().unwrap_or(Value::Null)["errors"]).replace(&self.key, "…");
            if !said.is_empty() {
                return Err(Fault::titled("Better Stack Refused", said));
            }
        }
        kit::judge(reply, "Better Stack")
    }

    fn url(path: &str, team: &str, pairs: &[(&str, &str)]) -> String {
        let base = if path.starts_with('/') { format!("{API}{path}") } else { path.to_owned() };
        let mut pairs = pairs.to_vec();
        if !team.is_empty() {
            pairs.push(("team_id", team));
        }
        if pairs.is_empty() { base } else { kit::address(&base, &pairs) }
    }

    pub async fn get(&self, path: &str, team: &str, pairs: &[(&str, &str)]) -> Result<Value, Fault> {
        let url = Self::url(path, team, pairs);
        self.judge(kit::read(|| Request::get(&url).bearer(&self.key)).await?)
    }

    /// One page: its items, and whether another follows.
    pub async fn page(&self, path: &str, team: &str, pairs: &[(&str, &str)], page: u64) -> Result<(Vec<Value>, bool), Fault> {
        let number = page.to_string();
        let mut pairs = pairs.to_vec();
        pairs.push(("page", &number));
        let answer = self.get(path, team, &pairs).await?;
        let Some(items) = answer["data"].as_array() else {
            return Err(Fault::titled("Unreadable Answer", "Better Stack sent something other than a list. Try again later."));
        };
        Ok((items.clone(), !text(&answer["pagination"], "next").is_empty() && !items.is_empty()))
    }

    pub async fn all(&self, path: &str, team: &str, pairs: &[(&str, &str)], size: &str) -> Result<Vec<Value>, Fault> {
        let mut pairs = pairs.to_vec();
        pairs.push(("per_page", size));
        let mut found = vec![];
        for page in 1..=40 {
            let (items, more) = self.page(path, team, &pairs, page).await?;
            found.extend(items);
            if !more {
                break;
            }
        }
        Ok(found)
    }

    /// Changes something. It is sent once.
    pub async fn change(&self, method: Method, path: &str, team: &str, body: Option<Value>) -> Result<Value, Fault> {
        let request = Request::new(method, Self::url(path, team, &[])).bearer(&self.key);
        self.judge(kit::write(match body {
            Some(body) => request.body(Body::Json(body)),
            None => request,
        })
        .await?)
    }

    pub async fn teams(&self) -> Result<Vec<Value>, Fault> {
        let mut teams: Vec<Value> = self.all(TEAMS, "", &[], "250").await?.iter().map(|team| slim(team, &["name", "logo_url"])).collect();
        teams.sort_by_key(|team| text(team, "name").to_lowercase());
        Ok(teams)
    }

    /// The team every request is limited to. Empty for all teams.
    pub async fn chosen_team(&self, ctx: &ExtensionContext) -> Result<String, Fault> {
        let store = sdk::read_store(ctx, STORE).await?;
        Ok(store["id"].as_str().unwrap_or(&self.team).to_owned())
    }

    pub async fn choose_team(ctx: &ExtensionContext, id: &str) -> Result<(), Fault> {
        Ok(kit::remember(ctx, STORE, "id", json!(id)).await?)
    }
}

/// Whether the items belong to more than one team, so it is worth saying which.
pub fn several_teams(items: &Value) -> bool {
    let mut teams = array(items).iter().map(|item| (&item["team_id"], &item["team_name"]));
    teams.next().is_some_and(|first| teams.any(|team| team != first))
}

/// A page of the Better Stack website. Team 0 is the one the user is signed in to.
pub fn dashboard(section: &str, item: &Value) -> String {
    let team = kit::id(&item["team_id"]);
    let base = format!("https://incidents.betterstack.com/team/{}/{section}", if team.is_empty() { "0".into() } else { sdk::encode_component(&team) });
    match text(item, "id") {
        id if id.is_empty() || section == "oncalls" => base,
        id => format!("{base}/{}", sdk::encode_component(id)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_explained() {
        assert_eq!(explained(&json!("Нет доступа")), "Нет доступа");
        assert_eq!(explained(&json!(["a", "b"])), "a, b");
        assert_eq!(explained(&json!({"base": ["URL is invalid."], "port": "Bad"})), "URL is invalid.; port: Bad");
        assert_eq!(explained(&Value::Null), "");
        let api = Api { key: "s3cret".into(), team: String::new() };
        let reply = |status, body: &str| Reply { status, headers: Default::default(), body: body.into() };
        assert!(api.judge(reply(401, "")).unwrap_err().settings);
        assert_eq!(api.judge(reply(422, r#"{"errors":"no s3cret"}"#)).unwrap_err().message, "no …");
        assert_eq!(api.judge(reply(404, "x")).unwrap_err().title, "Not Found");
        assert_eq!(api.judge(reply(204, "")).unwrap(), Value::Null);
    }

    #[test]
    fn addresses() {
        assert_eq!(Api::url(MONITORS, "t1", &[("page", "2")]), "https://incidents.betterstack.com/api/v4/monitors?page=2&team_id=t1");
        assert_eq!(Api::url(MONITORS, "", &[]), "https://incidents.betterstack.com/api/v4/monitors");
        assert_eq!(dashboard("monitors", &json!({"id": "5"})), "https://incidents.betterstack.com/team/0/monitors/5");
        assert_eq!(dashboard("oncalls", &json!({"id": "5", "team_id": "t/1"})), "https://incidents.betterstack.com/team/t%2F1/oncalls");
        assert!(several_teams(&json!([{"team_id": "1"}, {"team_id": "2"}])) && !several_teams(&json!([{"team_id": "1"}, {"team_id": "1"}])) && !several_teams(&Value::Null));
    }
}
