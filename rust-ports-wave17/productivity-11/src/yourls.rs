//! YOURLS: short links on the user's own server. The signature travels in the body of a POST, never
//! in an address that a server would write into its log.
use crate::kit::{self, text, After, App, Errors, Fault, Page, Row, View};
use crate::net::Service;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web::{self, Body, Request};
use url::Url;

struct Server {
    api: Url,
    service: Service,
}

/// The address of `yourls-api.php`. Plain http is used only if the user wrote it that way.
fn endpoint(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw).map_err(|_| "Enter the full address of the API in the settings, such as https://example.com/yourls-api.php.")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("The address of the API in the settings has to start with https:// or http://.".into());
    }
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err("The address of the API in the settings must not hold a user name, a password or a query.".into());
    }
    Ok(url)
}

impl Server {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let raw = kit::pref(payload, "api");
        let api = endpoint(&raw).map_err(|error| Fault::setup("Check the API Address", error))?;
        let secret = kit::pref(payload, "signature");
        if secret.is_empty() {
            return Err(Fault::setup("Signature Needed", "Copy the secret signature token from the Tools page of your YOURLS server into the settings."));
        }
        Ok(Self { api, service: Service { name: "YOURLS", reason: |answer| answer["message"].as_str().map(str::to_owned), secret } })
    }

    fn request(&self, action: &str, fields: &[(&str, &str)]) -> Request {
        let all = [("signature", self.service.secret.as_str()), ("format", "json"), ("action", action)];
        let fields = all.iter().chain(fields).filter(|(_, value)| !value.is_empty()).map(|(name, value)| ((*name).to_owned(), (*value).to_owned()));
        let request = Request::new(reqwest::Method::POST, self.api.as_str()).body(Body::Form(fields.collect())).header("Accept", "application/json");
        if self.api.scheme() == "http" { request.allow_http() } else { request }
    }

    fn refused(&self, reply: &web::Reply) -> Fault {
        match reply.status {
            300..=399 => Fault::setup("The Address Has Moved", "The server sends this address on to another one. The signature is not sent there. Enter the final address of yourls-api.php in the settings."),
            403 => Fault { settings: true, ..self.service.refused(reply) },
            404 => Fault::setup("No API at This Address", "The server has nothing at the address from the settings. It usually ends with /yourls-api.php."),
            _ => self.service.refused(reply),
        }
    }

    async fn links(&self) -> Result<Vec<Value>, Fault> {
        // Reading by POST changes nothing on the server, so trying twice is fine.
        let reply = self.service.ask(|| self.request("stats", &[("limit", "9999")]).limit(24 * 1024 * 1024).timeout(30)).await?;
        if !reply.ok() {
            return Err(self.refused(&reply));
        }
        Ok(links(&self.service.judge(&reply)?["links"]))
    }

    /// The short link and whether the server had it before.
    async fn shorten(&self, url: &str, title: &str, keyword: &str) -> Result<(String, bool), Fault> {
        const LOOK: &str = "Look into List Shortened Links before you try again.";
        let unsure = |error: String| Fault::titled("No Confirmation", format!("{error} The link may have been made all the same. {LOOK}"));
        let reply = self.request("shorturl", &[("url", url), ("title", title), ("keyword", keyword)]).timeout(30).send().await.map_err(unsure)?;
        let answer = reply.json().unwrap_or_default();
        // The server gives the known short link when it refuses to make a second one for an address.
        let made = web::safe_link(text(&answer, "shorturl"));
        let again = answer["status"] == "fail";
        match made {
            Some(short) if reply.ok() || (reply.status == 400 && again) => Ok((short, again)),
            _ if reply.ok() && again => Err(Fault::titled("Not Shortened", format!("YOURLS: {}", kit::line(text(&answer, "message"))))),
            _ if reply.ok() => Err(unsure("The server did not say what the short link is.".into())),
            _ if reply.status >= 500 => Err(unsure(self.refused(&reply).message)),
            _ => Err(self.refused(&reply)),
        }
    }
}

/// `{"link_1": {...}, "link_2": {...}}` in the order of the numbers.
fn links(answer: &Value) -> Vec<Value> {
    let mut found: Vec<(u64, Value)> = match answer {
        Value::Object(links) => links.iter().map(|(name, link)| (name.rsplit('_').next().and_then(|n| n.parse().ok()).unwrap_or(u64::MAX), link.clone())).collect(),
        Value::Array(links) => links.iter().map(|link| (0, link.clone())).collect(),
        _ => vec![],
    };
    found.sort_by_key(|(number, _)| *number);
    found.into_iter().map(|(_, link)| link).filter(|link| !text(link, "shorturl").is_empty()).collect()
}

struct Yourls;

impl App for Yourls {
    fn home(&self, payload: &Value) -> Value {
        if text(payload, "command") == "shorten-link" { json!({"kind": "form"}) } else { json!({"kind": "links", "local": true}) }
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let server = Server::new(payload)?;
        if screen["kind"] == "links" {
            screen["rows"] = json!(server.links().await?);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "form" {
            let actions = vec![view.submit("Shorten", "shorten", Value::Null)];
            let fields = vec![
                kit::input("url", "URL", screen, "", "https://example.com"),
                kit::input("title", "Title", screen, "", "Optional"),
                kit::input("keyword", "Keyword", screen, "", "Optional ending of the short link, without spaces"),
            ];
            return Page::new("Create Shortened Link", kit::form(fields, actions));
        }
        let (links, more) = kit::matching(screen, |link| format!("{} {} {}", text(link, "title"), text(link, "url"), text(link, "shorturl")));
        let rows = links.into_iter().map(|link| {
            let (short, long) = (text(link, "shorturl"), text(link, "url"));
            let mut actions = vec![kit::copy(view, "Copy Short URL", short, "Short URL Copied"), kit::copy(view, "Copy Long URL", long, "Long URL Copied")];
            actions.push(kit::refresh(view));
            let title = text(link, "title");
            let clicks = kit::line(&kit::id(&link["clicks"]));
            Row {
                id: short,
                title: if title.trim().is_empty() { long } else { title },
                subtitle: &format!("{long} → {short}"),
                icon: kit::glyph("🔗"),
                accessories: vec![kit::note(kit::day(text(link, "timestamp"))), kit::note(if clicks == "1" { "1 click".into() } else { format!("{clicks} clicks") })],
                actions,
            }
            .build()
        });
        let rows = rows.collect();
        let again = [kit::refresh(view)];
        let rows = kit::rows_or(rows, "No Links", "Nothing on your server matches.", &again);
        Page::new("Shortened Links", kit::list(rows, kit::searched("Search links", screen, more)))
    }

    async fn act(&self, ctx: &ExtensionContext, _: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        kit::typed(screen, payload);
        let (url, title, keyword) = (kit::entry(payload, "url"), kit::entry(payload, "title"), kit::entry(payload, "keyword").to_lowercase());
        let mut errors = Errors::new();
        errors.extend(kit::target(url).map(|error| ("url".to_owned(), error.to_owned())));
        if keyword.contains(char::is_whitespace) {
            errors.push(("keyword".into(), "The keyword cannot contain spaces".into()));
        }
        kit::check(screen, errors)?;
        let (short, known) = Server::new(payload)?.shorten(url, title, &keyword).await?;
        let title = if known { "Already Shortened" } else { "Short URL Created" };
        let copied = kit::copied(ctx, &short).await;
        Ok(After::Done(title.into(), if copied { format!("Copied {short}") } else { format!("{short} (it could not be copied)") }))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Yourls, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_cannot_hide_another_host() {
        assert!(endpoint("https://sho.rt/yourls-api.php").is_ok());
        assert_eq!(endpoint("http://192.0.2.1:8080/y/yourls-api.php").unwrap().scheme(), "http");
        for bad in ["", "sho.rt/yourls-api.php", "https://sho.rt@evil.test/", "https://a:b@sho.rt/", "https://sho.rt/?x=", "https://sho.rt/#", "file:///etc", "javascript:1"] {
            assert!(endpoint(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn links_keep_the_order_of_the_server() {
        let link = |name: &str| json!({"shorturl": name});
        let found = links(&json!({"link_10": link("j"), "link_2": link("b"), "link_1": link("a"), "link_3": {"url": "x"}}));
        assert_eq!(found, [link("a"), link("b"), link("j")]);
        assert!(links(&json!("none")).is_empty() && links(&Value::Null).is_empty());
    }
}
