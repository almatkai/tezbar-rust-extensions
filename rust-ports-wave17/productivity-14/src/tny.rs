//! Tny by Chief Tools: short links, over the public GraphQL API with an access token of the user.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use crate::net::Service;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://tny.app/api/graphql";
const TOKENS: &str = "https://account.chief.app/api/tokens";
const HOW: &str = "Create a personal access token with the scope tny:links:write on the API tokens page of Account Chief, then paste it into the extension settings.";

const LINKS: &str = "query ($search: String) { viewer { links(first: 100, search: $search) { data { id url clicks favicon original createdAt } } } }";
const CREATE: &str = "mutation ($url: URL!) { linkCreate(input: {url: $url}) { link { id url } status { success errors { name messages } } } }";
const DELETE: &str = "mutation ($id: ID!) { linkDestroyById(input: {id: $id}) { status { success errors { messages } } } }";

fn reason(answer: &Value) -> Option<String> {
    let said = answer["errors"][0]["message"].as_str().or_else(|| answer["message"].as_str())?;
    Some(said.to_owned())
}

struct Tny {
    token: String,
}

impl Tny {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let token = kit::token(payload, "accessToken", "Access Token", HOW).map_err(|fault| fault.with("Create a Token", "open", TOKENS))?;
        Ok(Self { token })
    }

    fn service(&self) -> Service {
        Service { name: "Tny", reason, secret: self.token.clone() }
    }

    fn request(&self, query: &str, variables: Value) -> web::Request {
        web::Request::post(API, json!({"query": query, "variables": variables})).bearer(&self.token)
    }

    /// GraphQL reports a refusal inside a good answer.
    fn data(&self, answer: Value) -> Result<Value, Fault> {
        let Some(why) = reason(&answer) else { return Ok(answer["data"].clone()) };
        let why = kit::line(&why).replace(&self.token, "•••");
        let lower = why.to_lowercase();
        if lower.contains("scope") || lower.contains("unauthenticated") {
            return Err(Fault::setup("The Token Is Not Enough", format!("Tny: {why} {HOW}")).with("Create a Token", "open", TOKENS));
        }
        Err(Fault::titled("Request Refused", format!("Tny: {why}")))
    }

    async fn links(&self, search: &str) -> Result<Vec<Value>, Fault> {
        // A POST that only reads may be sent twice.
        let answer = self.service().read(|| self.request(LINKS, json!({"search": search}))).await?;
        let data = self.data(answer)?;
        if data["viewer"].is_null() {
            return Err(Fault::setup("A Personal Token Is Needed", format!("This token belongs to a team, not to a person. {HOW}")).with("Create a Token", "open", TOKENS));
        }
        let links = data["viewer"]["links"]["data"].as_array().cloned();
        links.ok_or_else(|| Fault::titled("Unexpected Answer", "Tny sent no list of links."))
    }

    async fn change(&self, query: &str, variables: Value, name: &str) -> Result<Value, Fault> {
        const LOOK: &str = "Look into Manage Short Links before you try again.";
        let answer = self.service().change(self.request(query, variables), LOOK).await?;
        let result = self.data(answer)?[name].clone();
        if result["status"]["success"] == true {
            return Ok(result);
        }
        let why = result["status"]["errors"][0]["messages"][0].as_str().map(kit::line).filter(|why| !why.is_empty());
        Err(Fault::titled("Not Done", why.map_or_else(|| "Tny did not do this and gave no reason.".into(), |why| format!("Tny: {}", why.replace(&self.token, "•••")))))
    }

    async fn shorten(&self, url: &str) -> Result<String, Fault> {
        let made = self.change(CREATE, json!({"url": url}), "linkCreate").await?;
        web::safe_link(text(&made["link"], "url"))
            .ok_or_else(|| Fault::titled("No Short Link", "Tny made the link but did not say what it is. You find it in Manage Short Links."))
    }
}

struct Links;

impl App for Links {
    fn home(&self, payload: &Value) -> Value {
        json!({"server": true, "query": text(payload, "searchText")})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let links = Tny::new(payload)?.links(text(screen, "query").trim()).await?;
        screen["rows"] = json!(links);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let rows = kit::array(&screen["rows"]).iter().filter(|link| !kit::id(&link["id"]).is_empty()).take(100).map(|link| {
            let (id, url, original) = (kit::id(&link["id"]), text(link, "url"), text(link, "original"));
            let mut actions = vec![
                kit::copy(view, "Copy Tny URL", url, "Copied the short link"),
                kit::copy(view, "Copy Original URL", original, "Copied the original address"),
                view.action("Replace Selected with Tny URL", "paste", url),
                kit::danger(view, "Delete Tny URL", "delete", json!({"id": id, "url": url})),
            ];
            if let Some(action) = view.actions.last_mut() {
                action["shortcut"] = json!({"modifiers": ["ctrl"], "key": "x"});
            }
            for (title, address) in [("Open Tny URL", url), ("Open Original URL", original)] {
                actions.push(view.action(title, "open", address));
            }
            actions.push(kit::refresh(view));
            let icon = web::safe_link(text(link, "favicon")).filter(|icon| icon.starts_with("https://")).map_or_else(|| kit::glyph("↗"), |icon| json!({"source": icon}));
            let mut row = Row { id: &id, title: original, icon, actions, ..Row::default() }.build();
            let written = text(link, "createdAt");
            let created = Some(kit::day_and_time(written)).filter(|at| !at.is_empty()).unwrap_or_else(|| written.to_owned());
            let clicks = link["clicks"].as_u64().unwrap_or(0).to_string();
            kit::aside(&mut row, "", &[kit::fact("Tny URL", url), kit::fact("Original", original), kit::fact("Clicks", clicks), kit::fact("Created", created)]);
            row
        });
        let rows: Vec<Value> = rows.collect();
        let again = [kit::refresh(view)];
        let detail = !rows.is_empty();
        let rows = kit::rows_or(rows, "No Short Links", "Tny found no link. Shorten a selected address with one of the other commands.", &again);
        let mut props = kit::searched("Search Tny", screen, false);
        props["isShowingDetail"] = json!(detail);
        Page::new("Tny Links", kit::list(rows, props))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, _: &mut Value) -> Result<After, Fault> {
        if verb != "delete" {
            return Err(Fault::unknown());
        }
        let url = kit::line(text(&data, "url"));
        if !kit::confirm(ctx, "Delete this short link?", &format!("{url} will stop working for everyone who has it."), "Delete").await? {
            return Ok(After::Stay);
        }
        Tny::new(payload)?.change(DELETE, json!({"id": text(&data, "id")}), "linkDestroyById").await?;
        Ok(After::Changed("Deleted the short link".into(), url))
    }
}

/// The server decides what a good address is. This only tells an address from other text.
fn address(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    let start = raw.get(..8).unwrap_or(raw).to_ascii_lowercase();
    ((start.starts_with("http://") || start.starts_with("https://")) && raw.len() <= 8000 && !raw.contains(char::is_whitespace)).then_some(raw)
}

fn said(reply: &Value) -> String {
    reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().to_owned()
}

/// The selected text, or the clipboard when nothing is selected.
async fn chosen(ctx: &ExtensionContext) -> String {
    let selected = ctx.host("host.selection.read", json!({"kind": "text"})).await.map(|reply| said(&reply)).unwrap_or_default();
    if !selected.trim().is_empty() {
        return selected;
    }
    ctx.host("host.clipboard.read", json!({"format": "text"})).await.map(|reply| said(&reply)).unwrap_or_default()
}

async fn shorten(ctx: &ExtensionContext, replace: bool, payload: &Value) -> Result<String, String> {
    let tny = Tny::new(payload).map_err(|fault| fault.message)?;
    let found = chosen(ctx).await;
    let url = address(&found).ok_or("Select an address that starts with http:// or https:// and try again.")?;
    let short = tny.shorten(url).await.map_err(|fault| fault.message)?;
    if !replace {
        if !kit::copied(ctx, &short).await {
            return Err(format!("The short link is {short}, but Tezbar could not copy it."));
        }
        return Ok(format!("Copied {short}"));
    }
    let pasted = ctx.host("host.clipboard.pasteText", json!({"text": short})).await.and_then(|reply| ui::checked(reply, ""));
    if pasted.is_err() {
        return Err(format!("The short link is {short}, but Tezbar could not paste it."));
    }
    Ok(format!("Replaced with {short}"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "manage-links" {
        return kit::serve(&Links, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    shorten(ctx, command == "shorten-selected-url-and-replace", payload).await.map(|message| sdk::no_view(&message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_told_from_text() {
        for good in ["https://example.com/a", " HTTP://example.com\n", "https://пример.рф/ж"] {
            assert_eq!(address(good), Some(good.trim()));
        }
        for bad in ["", "example.com", "ftp://example.com", "https", "see https://example.com", "https://a.com b", "жжжжжжжж"] {
            assert_eq!(address(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_refusal_inside_a_good_answer_counts_and_hides_the_token() {
        let tny = Tny { token: "s3cret".into() };
        assert_eq!(tny.data(json!({"data": {"a": 1}})).unwrap(), json!({"a": 1}));
        let fault = tny.data(json!({"data": {"viewer": null}, "errors": [{"message": "Requires the scopes: ['tny:links:read'] s3cret"}]})).unwrap_err();
        assert!(fault.settings && fault.message.contains("tny:links:read") && !fault.message.contains("s3cret"));
        assert!(!tny.data(json!({"errors": [{"message": "Bad"}]})).unwrap_err().settings);
    }
}
