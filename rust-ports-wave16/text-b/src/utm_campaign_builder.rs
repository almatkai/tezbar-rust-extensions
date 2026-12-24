//! Create Campaign URL: adds UTM parameters to a web address.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::{form_urlencoded, Url};

const STORE: &str = "utm";
const LONGEST: usize = 8000;

struct Field {
    id: &'static str,
    parameter: &'static str,
    title: &'static str,
    placeholder: &'static str,
    info: &'static str,
}

const fn field(id: &'static str, parameter: &'static str, title: &'static str, placeholder: &'static str, info: &'static str) -> Field {
    Field { id, parameter, title, placeholder, info }
}

/// The address and, in the order they get in the link, its parameters.
const FIELDS: [Field; 6] = [
    field("url", "", "Website URL", "https://example.com/page", "Its path, other parameters and #part are kept."),
    field("name", "utm_campaign", "Campaign name", "spring sale", "Which campaign the visit belongs to."),
    field("source", "utm_source", "Campaign source", "newsletter", "Where the link is shown: a site, a search engine or a newsletter."),
    field("medium", "utm_medium", "Campaign medium", "email", "The kind of link, such as email, cpc or social."),
    field("content", "utm_content", "Campaign content", "top banner", "Tells apart several links to the same page."),
    field("term", "utm_term", "Campaign term", "running shoes", "The keyword of a paid search ad."),
];

fn address(raw: &str) -> Result<Url, &'static str> {
    if raw.trim().is_empty() {
        return Err("Enter the address of the page");
    }
    match Url::parse(raw.trim()) {
        Ok(url) if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() => Ok(url),
        Ok(url) if url.scheme() != "http" && url.scheme() != "https" && raw.contains("://") => Err("Only http and https addresses work"),
        _ => Err("Enter a full address, such as https://example.com"),
    }
}

fn is_utm(name: &str) -> bool {
    FIELDS.iter().any(|field| !field.parameter.is_empty() && field.parameter == name)
}

/// The parameters of an address that this form does not own, exactly as they were written.
fn other_parameters(url: &Url) -> Vec<&str> {
    let own = |part: &&str| form_urlencoded::parse(part.as_bytes()).next().is_some_and(|(name, _)| is_utm(&name));
    url.query().unwrap_or_default().split('&').filter(|part| !part.is_empty() && !own(part)).collect()
}

fn campaign(values: &Value) -> Result<String, &'static str> {
    let mut url = address(ui::text(values, "url"))?;
    let mut parts: Vec<String> = other_parameters(&url).into_iter().map(str::to_owned).collect();
    for field in &FIELDS[1..] {
        let value = ui::clean_line(ui::text(values, field.id), LONGEST);
        if !value.is_empty() {
            parts.push(form_urlencoded::Serializer::new(String::new()).append_pair(field.parameter, &value).finish());
        }
    }
    let query = parts.join("&");
    url.set_query((!query.is_empty()).then_some(query.as_str()));
    Ok(url.into())
}

/// Fills the form from an address that already has UTM parameters.
fn take_apart(url: &Url) -> Value {
    let mut values = json!({});
    for field in &FIELDS[1..] {
        if let Some((_, value)) = url.query_pairs().find(|(name, _)| name == field.parameter) {
            values[field.id] = json!(value);
        }
    }
    let rest = other_parameters(url).join("&");
    let mut bare = url.clone();
    bare.set_query((!rest.is_empty()).then_some(rest.as_str()));
    values["url"] = json!(bare.as_str());
    values
}

fn form(state: &mut Value, error: Option<&str>) -> Value {
    let mut view = ui::View::default();
    let ids = [view.submit("Copy Campaign URL", "copy", Value::Null)];
    let mut children = vec![];
    for field in &FIELDS {
        let mut node = shared::field("Form.TextField", field.id, field.title, ui::text(&state["values"], field.id), field.placeholder);
        node["props"]["info"] = json!(field.info);
        node["props"]["actionId"] = json!(shared::fixed(&mut view, field.id));
        if let (Some(error), "url") = (error, field.id) {
            node["props"]["error"] = json!(error);
        }
        children.push(node);
    }
    children.push(ui::node("Form.Separator", json!({}), vec![]));
    let preview = campaign(&state["values"]).unwrap_or_else(|reason| reason.to_owned());
    children.push(shared::description("Campaign URL", &shared::shorten(&preview, 4000)));
    view.finish(state, "Create Campaign URL", ui::node("Form", json!({"actionIds": ids}), children))
}

async fn start(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Value {
    let given = ui::text(&payload["argumentValues"], "utm").trim();
    if !given.is_empty() {
        return match address(given) {
            Ok(url) => {
                state["values"] = take_apart(&url);
                form(state, None)
            }
            Err(reason) => {
                state["values"] = json!({"url": ui::clean_line(given, LONGEST)});
                form(state, Some(reason))
            }
        };
    }
    let last = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    state["values"] = json!({"url": ui::text(&last, "url")});
    form(state, None)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        shared::RUN => return Ok(start(ctx, payload, state).await),
        shared::ACTION => {}
        _ => return Ok(sdk::unchanged()),
    }
    let Some((verb, _)) = ui::route(state, payload) else { return Ok(form(state, None)) };
    let submitted = &payload["formValues"];
    if verb != "copy" {
        // One field changed.
        state["values"][&verb] = json!(ui::clean_line(ui::text(submitted, "value"), LONGEST));
        return Ok(form(state, None));
    }
    for field in &FIELDS {
        if let Some(text) = submitted[field.id].as_str() {
            state["values"][field.id] = json!(ui::clean_line(text, LONGEST));
        }
    }
    let link = match campaign(&state["values"]) {
        Ok(link) => link,
        Err(reason) => return Ok(form(state, Some(reason))),
    };
    let page = state["values"]["url"].clone();
    shared::copy(ctx, &link).await?;
    // The next campaign is often for the same page. An address with a password is not kept.
    if web::safe_link(page.as_str().unwrap_or_default()).is_some_and(|url| !url.contains('@')) {
        let _ = sdk::update_store(ctx, STORE, move |store| {
            store["url"] = page;
            Ok(())
        })
        .await;
    }
    Ok(shared::with_notice(form(state, None), "Copied the campaign URL", true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_get_their_parameters() {
        let values = json!({"url": " https://example.com/a?b=1&utm_source=old&c=x%20y#top ", "name": "весна  sale", "source": "a&b", "term": " "});
        assert_eq!(
            campaign(&values).as_deref(),
            Ok("https://example.com/a?b=1&c=x%20y&utm_campaign=%D0%B2%D0%B5%D1%81%D0%BD%D0%B0+sale&utm_source=a%26b#top")
        );
        assert_eq!(campaign(&json!({"url": "https://example.com"})).as_deref(), Ok("https://example.com/"));
    }

    #[test]
    fn links_are_taken_apart() {
        let url = Url::parse("https://example.com/p?x=1&utm_campaign=a+b&utm_medium=%F0%9F%91%8B&utm_id=7#s").unwrap();
        assert_eq!(take_apart(&url), json!({"name": "a b", "medium": "👋", "url": "https://example.com/p?x=1&utm_id=7#s"}));
    }

    #[test]
    fn wrong_addresses_are_refused() {
        for wrong in ["", "example.com", "ftp://example.com", "javascript:alert(1)", "https://", "привет", "localhost:80"] {
            assert!(address(wrong).is_err(), "{wrong}");
        }
        assert!(address("http://пример.рф/путь").is_ok());
    }
}
