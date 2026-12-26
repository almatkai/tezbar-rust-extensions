//! The components in the catalog of the user's own Backstage server.
//!
//! The token goes only to the address from the settings, and no redirect is followed: a server
//! behind a sign-in answers a request without a good token with one.
use crate::{
    kit::{self, text, After, App, Fault, Row, View},
    signin::{Provider, Redirect},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web::Request;

const SERVICE: &str = "Backstage";
/// Catalogs come in one answer, with everything their owners wrote about each component.
const LIMIT: usize = 48 * 1024 * 1024;

/// Google's Identity-Aware Proxy in front of Backstage wants a Google sign-in that was made for it.
const GOOGLE: Provider = Provider {
    service: "Google",
    authorize: "https://accounts.google.com/o/oauth2/v2/auth",
    token: "https://oauth2.googleapis.com/token",
    asks: &[("response_type", "code"), ("scope", "openid email"), ("access_type", "offline"), ("prompt", "consent")],
    first: &[("grant_type", "authorization_code")],
    renewal: &[("grant_type", "refresh_token")],
    id: "raycastOAuthClientId",
    secret: "googleClientSecret",
    audience: Some("iapOAuthClientId"),
    redirect: Redirect::Fixed("http://127.0.0.1"),
    proof: true,
    returns_state: true,
    register: ("Open Google Cloud", "https://console.cloud.google.com/apis/credentials"),
};

/// An address from the settings without a slash at its end.
fn server(preferences: &Value, name: &str) -> Result<Option<String>, Fault> {
    let Some(raw) = kit::setting(preferences, name) else { return Ok(None) };
    let good = url::Url::parse(raw).ok().filter(|url| {
        matches!(url.scheme(), "https" | "http") && url.host_str().is_some() && url.username().is_empty() && url.password().is_none() && url.query().is_none() && url.fragment().is_none()
    });
    let url = good.ok_or_else(|| Fault::setup("Address Not Valid", "The Backstage address in the extension settings has to look like https://backstage.example.org."))?;
    Ok(Some(url.as_str().trim_end_matches('/').to_owned()))
}

/// What the screens need of a component.
fn component(raw: &Value, base: &str) -> Option<Value> {
    let about = &raw["metadata"];
    let name = about["name"].as_str().filter(|name| !name.is_empty())?;
    let space = about["namespace"].as_str().unwrap_or("default");
    let mut links: Vec<[String; 2]> = kit::array(&about["links"])
        .iter()
        .filter(|link| link["url"].is_string())
        .map(|link| [kit::show(&link["title"]), kit::show(&link["url"])])
        .map(|[title, url]| [if title.is_empty() { url.clone() } else { title }, url])
        .collect();
    links.sort_by_cached_key(|[title, _]| title.to_lowercase());
    let page = format!("{base}/catalog/{}/component/{}", sdk::encode_component(space), sdk::encode_component(name));
    Some(json!({"name": name, "about": kit::show(&about["description"]), "owner": kit::show(&raw["spec"]["owner"]), "page": page, "links": links}))
}

struct Backstage;

impl App for Backstage {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"search": "here"})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["links"].is_array() {
            return Ok(());
        }
        let preferences = &payload["preferences"];
        screen["search"] = json!("here");
        screen["signin"] = Value::Null;
        let base = server(preferences, "backstageUrl")?.ok_or_else(|| Fault::setup("Address Needed", "Put the address of your Backstage server into the extension settings."))?;
        let api = server(preferences, "backstageApiUrl")?.unwrap_or_else(|| base.clone());
        let fixed = kit::setting(preferences, "backstageStaticToken");
        if fixed.is_some_and(|token| !kit::printable(token)) {
            return Err(Fault::setup("Token Not Valid", "The API token in the extension settings contains characters that cannot be part of it. Paste it again."));
        }
        let google = fixed.is_none() && ["raycastOAuthClientId", "iapOAuthClientId"].iter().all(|name| kit::setting(preferences, name).is_some());
        let mut token = match fixed {
            Some(token) => Some(token.to_owned()),
            None if google => GOOGLE.token(ctx, preferences, "").await?,
            None => None,
        };
        let url = format!("{api}/api/catalog/entities?filter=kind=component");
        let mut reply = None;
        // A Google token may end early; then a new one is tried once.
        for _ in 0..2 {
            if google && token.is_none() {
                GOOGLE.ask_user(ctx, preferences, screen).await?;
                screen["search"] = Value::Null;
                return Ok(());
            }
            let answer = kit::read(|| {
                let request = Request::get(&url).allow_http().limit(LIMIT).timeout(40);
                token.iter().fold(request, |request, token| request.bearer(token))
            });
            let answer = reply.insert(answer.await?);
            if !google || answer.status != 401 {
                break;
            }
            token = GOOGLE.token(ctx, preferences, token.as_deref().unwrap_or_default()).await?;
        }
        let reply = reply.ok_or_else(|| kit::unreadable(SERVICE))?;
        if matches!(reply.status, 300..=399 | 401 | 403) {
            return Err(Fault::setup("Backstage Wants a Sign-In", format!("The server answered with HTTP {}. Check the API token and the address in the extension settings.", reply.status)));
        }
        let list = kit::rows(&kit::judge(&reply, SERVICE)?, SERVICE)?;
        let mut rows: Vec<Value> = list.iter().filter_map(|raw| component(raw, &base)).collect();
        rows.sort_by_cached_key(|row| text(row, "name").to_lowercase());
        screen["rows"] = rows.into();
        screen["google"] = json!(google);
        Ok(())
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if let Some(done) = GOOGLE.act(ctx, verb, payload, screen).await? {
            return Ok(if done { After::Reload } else { After::Redraw });
        }
        if verb == "sign-out" {
            GOOGLE.sign_out(ctx).await?;
            return Ok(After::Reload);
        }
        Ok(After::Redraw)
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["signin"].is_string() {
            return GOOGLE.draw(screen, view);
        }
        if let Some(links) = screen["links"].as_array() {
            let mut rows = vec![];
            for (index, link) in links.iter().enumerate().filter(|(_, link)| kit::matches(text(screen, "query"), &kit::show(&link[0]))) {
                let (title, url) = (kit::show(&link[0]), link[1].as_str().unwrap_or_default());
                let open = kit::open(view, "Open Link", url);
                rows.push(Row { id: &format!("{index} {url}"), title: &title, icon: kit::icon("link", "blue"), actions: vec![open], ..Row::default() }.build());
            }
            let root = if rows.is_empty() { kit::nothing("No Links", "This component has no links with these words.", &[]) } else { tezbar_port_kit::ui::section("Links", rows) };
            return (text(screen, "name").into(), kit::list(vec![root], kit::props(screen, "Search links...", false)));
        }
        let (found, more) = kit::visible(screen, kit::array(&screen["rows"]), |row| text(row, "name").to_owned());
        let mut rows = vec![];
        for (index, one) in found.into_iter().enumerate() {
            let name = text(one, "name");
            let mut actions = vec![
                view.action("Search Links", "push", json!({"search": "here", "name": name, "links": one["links"]})),
                kit::open(view, "Open in Backstage", text(one, "page")),
                kit::refresh(view),
            ];
            if screen["google"] == true {
                actions.push(view.action("Sign Out of Google", "sign-out", Value::Null));
            }
            rows.push(Row { id: &format!("{index} {name}"), title: name, subtitle: text(one, "about"), icon: kit::icon("▣", "blue"), extras: vec![text(one, "owner").into()], actions }.build());
        }
        let root = if rows.is_empty() {
            let refresh = kit::refresh(view);
            kit::nothing("No Components Found", "The catalog has no component with these words.", &[refresh])
        } else {
            tezbar_port_kit::ui::section("Components", rows)
        };
        ("Backstage".into(), kit::list(vec![root], kit::props(screen, "Search components...", more)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Backstage, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_checked() {
        let read = |raw: &str| server(&json!({"a": raw}), "a");
        assert_eq!(read(" https://b.example.org/base/ "), Ok(Some("https://b.example.org/base".into())));
        assert_eq!(read("http://10.0.0.5:7007"), Ok(Some("http://10.0.0.5:7007".into())));
        assert_eq!(read(""), Ok(None));
        for bad in ["b.example.org", "ftp://b.example.org", "https://user:pw@b.example.org", "https://b.example.org?a=1", "https://b.example.org/#x", "javascript:1", "Мост"] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn components_are_reduced_to_what_is_shown() {
        let raw = json!({"metadata": {"name": "web app", "namespace": "a/b", "links": [{"title": "б", "url": "https://e.org/2"}, {"url": "https://e.org/1"}, {"title": "x"}, 5]}, "spec": {"owner": "team"}});
        let made = component(&raw, "https://b.example.org").unwrap();
        assert_eq!(made["page"], "https://b.example.org/catalog/a%2Fb/component/web%20app");
        assert_eq!(made["links"], json!([["https://e.org/1", "https://e.org/1"], ["б", "https://e.org/2"]]));
        for bad in [json!(5), json!({"metadata": {}}), json!({"metadata": {"name": ""}})] {
            assert!(component(&bad, "x").is_none(), "{bad}");
        }
    }
}
