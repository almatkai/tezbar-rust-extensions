//! The service behind Gitpod. It is called Ona now: a workspace is an "environment" there.
use crate::kit::{self, array, text, Fault};
use serde_json::{json, Value};
use tezbar_port_kit::{ui, web};

const WEB: &str = "https://app.ona.com";
const API: &str = "https://app.gitpod.io/api";
const TOKENS: (&str, &str) = ("Create an Access Token", "https://app.ona.com/settings/personal-access-tokens");
/// Every address the public service has had.
const PUBLIC: [&str; 6] = ["gitpod.io", "www.gitpod.io", "app.gitpod.io", "ona.com", "www.ona.com", "app.ona.com"];
/// The list stops after this many pages of 100.
const PAGES: usize = 5;

pub struct Ona {
    api: String,
    token: String,
}

/// The website and the API behind the address in the settings.
fn places(address: &str) -> Result<(String, String), Fault> {
    let address = address.trim();
    let wrong = || Fault {
        settings: true,
        ..Fault::titled("Check the Gitpod Address", "The URL endpoint in the settings must be a secure web address, such as https://gitpod.example.com.")
    };
    if address.is_empty() {
        return Ok((WEB.into(), API.into()));
    }
    let full = if address.contains("://") { address.to_owned() } else { format!("https://{address}") };
    let url = url::Url::parse(&full).map_err(|_| wrong())?;
    let host = url.host_str().unwrap_or_default();
    if PUBLIC.contains(&host) {
        return Ok((WEB.into(), API.into()));
    }
    if url.scheme() != "https" || host.is_empty() || !url.username().is_empty() || url.password().is_some() {
        return Err(wrong());
    }
    let origin = url.origin().ascii_serialization();
    Ok((origin.clone(), format!("{origin}/api")))
}

pub fn website(prefs: &Value) -> Result<String, Fault> {
    Ok(places(text(prefs, "gitpodUrl"))?.0)
}

pub fn has_token(prefs: &Value) -> bool {
    !text(prefs, "access_token").trim().is_empty()
}

fn is_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// The part of an address that says what it is: "owner/name/tree/main".
fn context(url: &str) -> String {
    let short = url.trim_start_matches("https://").trim_start_matches("github.com/");
    ui::clean_line(short.trim_end_matches('/').trim_end_matches(".git"), 300)
}

fn environment(raw: &Value) -> Option<Value> {
    let (id, about, status) = (text(raw, "id"), &raw["metadata"], &raw["status"]);
    let phase = text(status, "phase").trim_start_matches("ENVIRONMENT_PHASE_");
    if !is_id(id) || phase == "DELETED" {
        return None;
    }
    let (name, place) = (ui::clean_line(text(about, "name"), 200), context(text(about, "originalContextUrl")));
    let branch = Some(ui::clean_line(text(&status["content"]["git"], "branch"), 200)).filter(|branch| !branch.is_empty());
    let title = [name, place.clone(), id.to_owned()].into_iter().find(|name| !name.is_empty());
    Some(json!({
        "id": id, "phase": if phase.is_empty() { "UNSPECIFIED" } else { phase }, "place": place, "organization": text(about, "organizationId"),
        "name": title,
        "branch": branch.or_else(|| place.split_once("/tree/").map(|(_, branch)| branch.to_owned())),
        "created": text(about, "createdAt"), "trouble": ui::clean_line(&kit::strings(&status["failureMessage"]).join(" "), 300),
    }))
}

/// The old names "standard" and "large", looked up among the classes that exist today.
fn class<'a>(classes: &'a [Value], wanted: &str) -> Option<&'a Value> {
    let words: &[&str] = if wanted == "g1-large" { &["large"] } else { &["standard", "regular"] };
    let usable = || classes.iter().filter(|class| class["enabled"] != false && !text(class, "id").is_empty());
    let fits = |class: &&Value| {
        let name = text(class, "displayName").to_lowercase();
        name.split(|c: char| !c.is_alphanumeric()).any(|word| words.contains(&word))
    };
    usable().find(fits).or_else(|| usable().next())
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Editor {
    Desktop,
    Insiders,
    Browser,
}

fn editor(editors: &[Value], wanted: Editor) -> Option<&Value> {
    let kind = |one: &Value| {
        let name: String = format!("{} {}", text(one, "name"), text(one, "alias")).to_lowercase().chars().filter(char::is_ascii_alphanumeric).collect();
        if !name.contains("vscode") && !name.contains("visualstudiocode") {
            None
        } else if name.contains("browser") || name.contains("web") {
            Some(Editor::Browser)
        } else if name.contains("insiders") {
            Some(Editor::Insiders)
        } else {
            Some(Editor::Desktop)
        }
    };
    let find = |wanted| editors.iter().find(|one| kind(one) == Some(wanted));
    find(wanted).or_else(|| (wanted == Editor::Insiders).then(|| find(Editor::Desktop)).flatten())
}

impl Ona {
    pub fn new(prefs: &Value) -> Result<Self, Fault> {
        let (_, api) = places(text(prefs, "gitpodUrl"))?;
        if !has_token(prefs) {
            let about = "Gitpod is called Ona now. Create a personal access token there and paste it into the settings of this extension. Tokens from the old gitpod.io no longer work.";
            return Err(Fault::setup("Gitpod Access Token Needed", about, TOKENS));
        }
        Ok(Self { api, token: text(prefs, "access_token").trim().to_owned() })
    }

    async fn call(&self, method: &str, body: Value, change: bool) -> Result<Value, Fault> {
        let request = || web::Request::post(format!("{}/gitpod.v1.{method}", self.api), body.clone()).bearer(&self.token);
        let sent = if change { kit::write(request()).await } else { kit::read(request).await };
        let reply = sent.map_err(|error| Fault::titled("Gitpod Is Not Reachable", error))?;
        match reply.status {
            401 => Err(Fault::setup("Gitpod Token Not Accepted", "Gitpod refused the access token. It may be wrong or expired. Create a new one and paste it into the settings.", TOKENS)),
            400 | 409 | 412 | 422 => {
                let reason = reply.json().map(|body| text(&body, "message").replace(&self.token, "…")).unwrap_or_default();
                let reason = ui::clean_line(&reason, 300);
                Err(Fault::titled("Gitpod Refused", if reason.is_empty() { format!("It gave no reason (HTTP {}).", reply.status) } else { reason }))
            }
            _ => kit::judge(reply, "Gitpod"),
        }
    }

    /// The id of the user the token belongs to.
    pub async fn me(&self) -> Result<String, Fault> {
        let who = self.call("IdentityService/GetAuthenticatedIdentity", json!({}), false).await?;
        let id = text(&who["subject"], "id");
        if !is_id(id) {
            return Err(Fault::titled("Unreadable Answer", "Gitpod did not say whom the access token belongs to."));
        }
        Ok(id.to_owned())
    }

    /// The workspaces that `me` made, newest first.
    pub async fn environments(&self, me: &str) -> Result<Vec<Value>, Fault> {
        let (mut found, mut token) = (vec![], String::new());
        for _ in 0..PAGES {
            let body = json!({
                "pagination": {"pageSize": 100, "token": token},
                "filter": {"creatorIds": [me], "archivalStatus": "ARCHIVAL_STATUS_ACTIVE"},
            });
            let page = self.call("EnvironmentService/ListEnvironments", body, false).await?;
            found.extend(array(&page["environments"]).iter().filter_map(environment));
            let next = text(&page["pagination"], "nextToken");
            if next.is_empty() || next == token {
                break;
            }
            token = next.to_owned();
        }
        Ok(found)
    }

    /// Makes a workspace for an address and starts it.
    pub async fn create(&self, url: &str, wanted: &str) -> Result<(), Fault> {
        let body = json!({"pagination": {"pageSize": 100}, "filter": {"enabled": true, "canCreateEnvironments": true}});
        let classes = self.call("EnvironmentService/ListEnvironmentClasses", body, false).await?;
        let Some(class) = class(array(&classes["environmentClasses"]), wanted) else {
            return Err(Fault::titled("No Workspace Class", "Your organization has no runner that can start workspaces. Set one up in Gitpod first."));
        };
        let spec = json!({"machine": {"class": class["id"]}, "content": {"initializer": {"specs": [{"contextUrl": {"url": url}}]}}});
        self.call("EnvironmentService/CreateEnvironment", json!({"spec": spec}), true).await.map(|_| ())
    }

    pub async fn start(&self, id: &str) -> Result<(), Fault> {
        self.call("EnvironmentService/StartEnvironment", json!({"environmentId": id}), true).await.map(|_| ())
    }

    pub async fn stop(&self, id: &str) -> Result<(), Fault> {
        self.call("EnvironmentService/StopEnvironment", json!({"environmentId": id}), true).await.map(|_| ())
    }

    /// The address that opens a workspace in an editor.
    pub async fn editor(&self, workspace: &Value, wanted: Editor) -> Result<String, Fault> {
        let editors = self.call("EditorService/ListEditors", json!({"pagination": {"pageSize": 100}}), false).await?;
        let Some(editor) = editor(array(&editors["editors"]), wanted) else {
            return Err(Fault::titled("Editor Not Offered", "Gitpod does not offer this editor to your organization. Choose another one in the settings."));
        };
        let body = json!({"editorId": editor["id"], "environmentId": workspace["id"], "organizationId": workspace["organization"]});
        let answer = self.call("EditorService/ResolveEditorURL", body, false).await?;
        checked_address(text(&answer, "url"), wanted).ok_or_else(|| Fault::titled("Unreadable Answer", "Gitpod sent no address that can be opened."))
    }
}

fn checked_address(url: &str, wanted: Editor) -> Option<String> {
    if wanted == Editor::Browser {
        return web::safe_link(url).filter(|url| url.starts_with("https://"));
    }
    let parsed = url::Url::parse(url).ok()?;
    let good = matches!(parsed.scheme(), "vscode" | "vscode-insiders") && url.len() <= 4096 && !url.chars().any(|c| c.is_control() || c.is_whitespace());
    good.then(|| url.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_addresses_lead_to_the_new_service() {
        for old in ["", " https://gitpod.io ", "gitpod.io", "https://www.gitpod.io/workspaces", "https://app.ona.com"] {
            assert_eq!(places(old).unwrap(), (WEB.to_owned(), API.to_owned()), "{old}");
        }
        assert_eq!(places("https://ona.example.com:8443/x").unwrap(), ("https://ona.example.com:8443".into(), "https://ona.example.com:8443/api".into()));
        for bad in ["http://ona.example.com", "https://u:p@ona.example.com", "https://", "file:///x"] {
            assert!(places(bad).is_err_and(|fault| fault.settings), "{bad}");
        }
    }

    #[test]
    fn environments_get_a_name() {
        let raw = |name: &str, url: &str| json!({"id": "0190-aaaa-bbbb", "metadata": {"name": name, "originalContextUrl": url}, "status": {"phase": "ENVIRONMENT_PHASE_RUNNING"}});
        let named = environment(&raw("Моё", "https://github.com/a/b/tree/fix/x")).unwrap();
        assert_eq!((&named["name"], &named["branch"], &named["phase"]), (&json!("Моё"), &json!("fix/x"), &json!("RUNNING")));
        assert_eq!(environment(&raw("", "https://github.com/a/b.git")).unwrap()["name"], "a/b");
        assert_eq!(environment(&raw("", "")).unwrap()["name"], "0190-aaaa-bbbb");
        assert!(environment(&json!({"id": "x/../y"})).is_none() && environment(&json!(null)).is_none());
    }

    #[test]
    fn classes_and_editors_are_found_by_name() {
        let classes = [json!({"id": "1", "displayName": "Small"}), json!({"id": "2", "displayName": "Regular (4 vCPU)"}), json!({"id": "3", "displayName": "Large"}), json!({"id": "4", "displayName": "Standard", "enabled": false})];
        assert_eq!((&class(&classes, "g1-standard").unwrap()["id"], &class(&classes, "g1-large").unwrap()["id"]), (&json!("2"), &json!("3")));
        assert_eq!((&class(&classes[..1], "g1-large").unwrap()["id"], class(&classes[3..], "")), (&json!("1"), None));
        let editors = [json!({"id": "w", "name": "VS Code Browser"}), json!({"id": "c", "name": "Cursor"}), json!({"id": "d", "name": "VS Code", "alias": "code"})];
        assert_eq!([Editor::Browser, Editor::Desktop, Editor::Insiders].map(|one| editor(&editors, one).unwrap()["id"].clone()), [json!("w"), json!("d"), json!("d")]);
        assert!(editor(&editors[..2], Editor::Desktop).is_none());
    }

    #[test]
    fn only_the_wanted_kind_of_address_is_opened() {
        assert!(checked_address("vscode://gitpod.gitpod-flex/x?y=1", Editor::Desktop).is_some());
        for bad in ["file:///x", "https://x.example", "vscode://a b", "ms-msdt:/id"] {
            assert!(checked_address(bad, Editor::Desktop).is_none(), "{bad}");
        }
        assert!(checked_address("vscode://x", Editor::Browser).is_none() && checked_address("https://x.example/", Editor::Browser).is_some());
    }
}
