//! Microsoft Tenant ID: from a domain to its Entra tenant and back.
//!
//! Domains are looked up at public addresses. The way back needs Microsoft Graph and with it a
//! work or school sign-in, done with a code that is typed in the browser.
use crate::{
    kit::{self, array, aside, copy, danger, icon, note, refresh, tag, text, After, App, Fault, Page, Row, View},
    secrets,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

struct Cloud {
    key: &'static str,
    label: &'static str,
    color: &'static str,
    login: &'static str,
    entra: &'static str,
    portal: &'static str,
    admin: &'static str,
}

/// In the order of preference, should a domain be known in several.
const CLOUDS: [Cloud; 3] = [
    Cloud {
        key: "commercial",
        label: "Commercial",
        color: "blue",
        login: "login.microsoftonline.com",
        entra: "https://entra.microsoft.com",
        portal: "https://portal.azure.com",
        admin: "https://admin.microsoft.com",
    },
    Cloud {
        key: "usGov",
        label: "US Gov (GCC High / DoD)",
        color: "green",
        login: "login.microsoftonline.us",
        entra: "https://portal.azure.us",
        portal: "https://portal.azure.us",
        admin: "https://portal.office365.us",
    },
    Cloud {
        key: "china",
        label: "China (21Vianet)",
        color: "red",
        login: "login.partner.microsoftonline.cn",
        entra: "https://portal.azure.cn",
        portal: "https://portal.azure.cn",
        admin: "https://portal.partner.microsoftonline.cn",
    },
];

/// Tenants that stand for personal accounts. Microsoft Graph does not know them.
const PERSONAL: [(&str, &str, &str); 3] = [
    ("9188040d-6c67-4c5b-b112-36a304b66dad", "Personal Microsoft accounts", ""),
    ("f8cdef31-a31e-4b4a-93e4-5f571e91255a", "Consumer mail domains of Microsoft", "outlook.com"),
    ("9cd80435-793b-4f48-844b-6b3f37d1c1f3", "Consumer mail domains of Microsoft", "hotmail.com, live.com, msn.com"),
];

/// A public name, not a secret: the multitenant registration that the original extension uses.
const CLIENT: &str = "45666adf-6a4e-48d0-9801-217cb0e0f6da";
const SIGN_IN: &str = "https://login.microsoftonline.com/organizations/oauth2/v2.0";
const SCOPE: &str = "openid offline_access https://graph.microsoft.com/CrossTenantInformation.ReadBasic.All";
const STORE: &str = "signin";
const HISTORY: &str = "history";
const REMEMBERED: usize = 25;
/// Each domain takes up to four requests.
const MOST: usize = 50;
const HINT: &str = "Domain, email or URL; several with commas";

struct Finder {
    preferences: Value,
    command: String,
}

fn is_guid(raw: &str) -> bool {
    let lengths = [8, 4, 4, 4, 12];
    let parts: Vec<&str> = raw.split('-').collect();
    parts.len() == 5 && parts.iter().zip(lengths).all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The domain inside an address, an email address or plain text.
fn domain_of(raw: &str) -> Option<String> {
    let mut rest = raw.trim();
    if let Some((scheme, after)) = rest.split_once("://") {
        if scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
            rest = after;
        }
    }
    rest = rest.split(['/', '?', '#']).next().unwrap_or_default();
    rest = rest.rsplit('@').next().unwrap_or_default();
    rest = rest.split(':').next().unwrap_or_default();
    let lower = rest.trim_matches(['.', '<', '>', '(', ')', '"', '\'']).to_lowercase();
    let lower = lower.strip_prefix("www.").unwrap_or(&lower);
    // Names in other alphabets become their "xn--" form.
    let Ok(url::Host::Domain(name)) = url::Host::parse(lower) else { return None };
    let labels: Vec<&str> = name.split('.').collect();
    let good = |l: &&str| (1..=63).contains(&l.len()) && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let ending = labels.last().is_some_and(|l| l.len() > 1 && (l.starts_with("xn--") || l.bytes().all(|b| b.is_ascii_alphabetic())));
    (labels.len() > 1 && name.len() <= 253 && ending && labels.iter().all(good)).then_some(name)
}

/// Every domain in a text once, in the order of the text.
fn domains(input: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let parts = input.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';'));
    parts.filter_map(domain_of).filter(|d| seen.insert(d.clone())).take(MOST).collect()
}

fn cloud(result: &Value) -> &'static Cloud {
    CLOUDS.iter().find(|c| c.key == text(result, "cloud")).unwrap_or(&CLOUDS[0])
}

enum Probe {
    Tenant(Value),
    /// Microsoft says there is none.
    Nothing,
    /// Nobody knows: the question did not get through.
    Failed(String),
}

fn tenant_in(domain: &str, cloud: &Cloud, config: &Value) -> Option<Value> {
    let guid = |name: &str| text(config, name).split('/').find(|part| is_guid(part)).map(str::to_lowercase);
    let id = guid("issuer").or_else(|| guid("token_endpoint"))?;
    Some(json!({"domain": domain, "tenantId": id, "cloud": cloud.key, "region": config["tenant_region_scope"]}))
}

async fn probe(domain: &str, cloud: &Cloud) -> Probe {
    let url = format!("https://{}/{domain}/v2.0/.well-known/openid-configuration", cloud.login);
    let reply = match web::Request::get(url).timeout(6).send().await {
        Ok(reply) => reply,
        Err(error) => return Probe::Failed(error),
    };
    match reply.status {
        200 => reply.json().ok().and_then(|config| tenant_in(domain, cloud, &config)).map_or(Probe::Nothing, Probe::Tenant),
        400 | 404 => Probe::Nothing,
        _ => Probe::Failed(reply.success().err().unwrap_or_default()),
    }
}

/// The name of the organization and how it signs in. Nice to have, so failures are ignored.
async fn add_realm(tenant: &mut Value) {
    let login = sdk::encode_component(&format!("user@{}", text(tenant, "domain")));
    let url = format!("https://{}/getuserrealm.srf?login={login}&json=1", cloud(tenant).login);
    let Ok(realm) = web::Request::get(url).timeout(6).json().await else { return };
    let brand = ui::clean_line(text(&realm, "FederationBrandName"), 200);
    if !brand.is_empty() {
        tenant["brand"] = json!(brand);
    }
    let kind = text(&realm, "NameSpaceType");
    if matches!(kind, "Managed" | "Federated") {
        tenant["type"] = json!(kind);
    }
    let sign_in = text(&realm, "AuthURL");
    if sign_in.starts_with("https://") && kind == "Federated" {
        tenant["federation"] = json!(web::safe_link(sign_in));
    }
}

/// A tenant, or the domain with an `error`.
async fn resolve(domain: String) -> Value {
    let [a, b, c] = &CLOUDS;
    let (a, b, c) = tokio::join!(probe(&domain, a), probe(&domain, b), probe(&domain, c));
    let mut trouble = None;
    for answer in [a, b, c] {
        match answer {
            Probe::Tenant(mut tenant) => {
                add_realm(&mut tenant).await;
                return tenant;
            }
            Probe::Nothing => {}
            Probe::Failed(why) => trouble = trouble.or(Some(why)),
        }
    }
    json!({"domain": domain, "error": trouble.as_deref().unwrap_or("No Microsoft tenant uses this domain"), "failed": trouble.is_some()})
}

async fn resolve_all(domains: Vec<String>) -> Vec<Value> {
    kit::fan_out(domains, 8, resolve).await
}

fn found(results: &[Value]) -> impl Iterator<Item = &Value> {
    results.iter().filter(|r| r["tenantId"].is_string())
}

/// One cell of a table. The owner of a domain chooses its name, so it must not become a formula.
fn cell(value: &str) -> String {
    let guarded = if value.starts_with(['=', '+', '-', '@']) { format!("'{value}") } else { value.to_owned() };
    if guarded.contains(['"', ',', '\n']) { format!("\"{}\"", guarded.replace('"', "\"\"")) } else { guarded }
}

fn table(results: &[Value]) -> String {
    let mut out = String::from("domain,tenantId,cloud,organization,authType");
    for r in found(results) {
        let cells = [text(r, "domain"), text(r, "tenantId"), cloud(r).label, text(r, "brand"), text(r, "type")];
        out.push('\n');
        out.push_str(&cells.map(cell).join(","));
    }
    out
}

fn as_json(result: &Value) -> String {
    let data = json!({
        "domain": result["domain"], "tenantId": result["tenantId"], "cloud": cloud(result).label,
        "region": result["region"], "organization": result["brand"], "authType": result["type"],
    });
    serde_json::to_string_pretty(&data).unwrap_or_default()
}

/// Puts new finds on top of the older ones. Losing this list is not worth an error.
async fn record(ctx: &ExtensionContext, results: &[Value]) {
    let fresh: Vec<Value> = found(results).cloned().collect();
    if fresh.is_empty() {
        return;
    }
    let change = move |saved: &mut Value| {
        let old = array(&saved["list"]).iter().filter(|o| !fresh.iter().any(|f| f["domain"] == o["domain"])).cloned();
        let list: Vec<Value> = fresh.iter().cloned().chain(old).take(REMEMBERED).collect();
        *saved = json!({"list": list});
        Ok(())
    };
    let _ = sdk::update_store(ctx, HISTORY, change).await;
}

fn tenant_row(result: &Value, view: &mut View, more: &[String]) -> Value {
    let (domain, id) = (text(result, "domain"), text(result, "tenantId"));
    if id.is_empty() {
        let mut actions = vec![copy(view, "Copy Domain", domain, "Domain copied")];
        actions.extend_from_slice(more);
        let trouble = result["failed"] == true;
        let mark = if trouble { icon("warning", "yellow") } else { icon("x-mark-circle", "red") };
        return Row { id: domain, title: domain, subtitle: text(result, "error"), icon: mark, actions, ..Row::default() }.build();
    }
    let (cloud, brand, kind) = (cloud(result), text(result, "brand"), text(result, "type"));
    let authority = format!("https://{}/{id}", cloud.login);
    let config = format!("https://{}/{domain}/v2.0/.well-known/openid-configuration", cloud.login);
    let federation = text(result, "federation");
    let mut actions = vec![
        copy(view, "Copy Tenant ID", id, "Tenant ID copied"),
        view.action("Paste Tenant ID", "paste", id),
        copy(view, "Copy Domain", domain, "Domain copied"),
        copy(view, "Copy Sign-In Address", &authority, "Address copied"),
        copy(view, "Copy Azure CLI Command", &format!("az login --tenant {id}"), "Command copied"),
        copy(view, "Copy Azure PowerShell Command", &format!("Connect-AzAccount -TenantId {id}"), "Command copied"),
        copy(view, "Copy Graph PowerShell Command", &format!("Connect-MgGraph -TenantId {id}"), "Command copied"),
        copy(view, "Copy as JSON", &as_json(result), "JSON copied"),
        view.action("Open Entra Admin Center", "open", format!("{}/{domain}", cloud.entra)),
        view.action("Open Azure Portal", "open", format!("{}/{domain}", cloud.portal)),
        view.action("Open Microsoft 365 Admin Center", "open", cloud.admin),
        view.action("Open OpenID Configuration", "open", config),
    ];
    if !federation.is_empty() {
        actions.push(view.action("Open Federation Sign-In", "open", federation));
    }
    actions.extend_from_slice(more);
    let color = if kind == "Federated" { "orange" } else { "green" };
    let accessories = vec![note(brand), tag(kind, color), tag(if cloud.key == "commercial" { "" } else { cloud.label }, cloud.color)];
    let row = Row { id: domain, title: id, subtitle: domain, icon: icon("building", "blue"), accessories, actions, ..Row::default() };
    let mut item = row.build();
    aside(
        &mut item,
        "",
        &[
            ("Domain", domain.into()),
            ("Tenant ID", id.into()),
            ("Organization", brand.into()),
            ("Cloud", cloud.label.into()),
            ("Sign-In", kind.into()),
            ("Region", text(result, "region").into()),
            ("Sign-In Address", authority),
            ("Federation", federation.into()),
        ],
    );
    item
}

fn personal_row(id: &str, view: &mut View) -> Option<Value> {
    let (id, title, examples) = PERSONAL.iter().find(|(known, ..)| *known == id)?;
    let authority = format!("https://login.microsoftonline.com/{id}");
    let actions = vec![
        copy(view, "Copy Tenant ID", id, "Tenant ID copied"),
        view.action("Paste Tenant ID", "paste", *id),
        copy(view, "Copy Sign-In Address", &authority, "Address copied"),
        view.action("Open OpenID Configuration", "open", format!("{authority}/v2.0/.well-known/openid-configuration")),
    ];
    let row = Row { id, title: id, subtitle: title, icon: icon("person-circle", "purple"), accessories: vec![tag("Personal", "purple")], actions, ..Row::default() };
    let mut item = row.build();
    let about = "This is not an organization. Microsoft uses this tenant for personal accounts, so it has no name, directory or admin center.";
    aside(&mut item, about, &[("Tenant ID", (*id).into()), ("Kind", (*title).into()), ("Domains", (*examples).into()), ("Sign-In Address", authority)]);
    Some(item)
}

/// A List whose search text is the question, not a filter.
fn answers(query: &str, placeholder: &str, children: Vec<Value>, detail: bool) -> Value {
    kit::list(children, json!({
        "__hasServerSearch": true, "filtering": false, "searchText": query,
        "searchBarPlaceholder": placeholder, "isShowingDetail": detail,
    }))
}

/// Where the sign-in stands.
enum Access {
    Ready(String),
    /// The user has to enter this code at this address.
    Waiting(Value),
    /// Nobody is signed in; the text says what happened before, if anything did.
    Nobody(String),
}

fn form(fields: &[(&str, &str)]) -> web::Body {
    web::Body::Form(fields.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect())
}

fn token_request(fields: &[(&str, &str)]) -> web::Request {
    web::Request::new(reqwest::Method::POST, format!("{SIGN_IN}/token")).body(form(fields))
}

/// The tokens of an answer in the form in which they are saved.
fn tokens(client: &str, answer: &Value, now: i64, old_refresh: &str) -> Option<Value> {
    let access = answer["access_token"].as_str().filter(|t| !t.is_empty() && kit::sendable(t))?;
    let lasts = answer["expires_in"].as_i64().unwrap_or(3600).clamp(0, 86_400);
    let refresh = answer["refresh_token"].as_str().unwrap_or(old_refresh);
    Some(json!({"client": client, "access": access, "expires": now.saturating_add(lasts), "refresh": refresh}))
}

/// Why Microsoft did not let the user in.
fn refusal(answer: &Value) -> String {
    let why = text(answer, "error_description");
    match text(answer, "error") {
        "expired_token" => "The code has expired.".into(),
        "authorization_declined" | "access_denied" => "The sign-in was declined.".into(),
        _ if why.contains("AADSTS7000218") => "This app registration does not allow public client flows. Turn them on under Authentication in Entra.".into(),
        "" => "Microsoft gave an answer that makes no sense.".into(),
        code if why.is_empty() => format!("Microsoft refused the sign-in: {}", ui::clean_line(code, 100)),
        _ => ui::clean_line(why.lines().next().unwrap_or_default(), 300),
    }
}

async fn save(ctx: &ExtensionContext, value: Value) -> Result<(), String> {
    secrets::update(ctx, STORE, move |saved| {
        *saved = value;
        Ok(())
    })
    .await
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

impl Finder {
    fn client(&self) -> Result<String, Fault> {
        let own = text(&self.preferences, "clientId").trim();
        if own.is_empty() {
            return Ok(CLIENT.into());
        }
        if !is_guid(own) {
            return Err(Fault::setup("Check the Application ID", "The application (client) ID looks like 00000000-0000-0000-0000-000000000000. Leave it empty to use the built-in one.", None));
        }
        Ok(own.to_lowercase())
    }

    /// `ask`: whether to find out if the code was entered by now.
    async fn access(&self, ctx: &ExtensionContext, ask: bool) -> Result<Access, Fault> {
        let client = self.client()?;
        let mut saved = secrets::load(ctx, STORE).await?;
        if saved["client"] != client.as_str() {
            return Ok(Access::Nobody(String::new()));
        }
        let left = |value: &Value| value["expires"].as_i64().unwrap_or(0) - now();
        let refresh = text(&saved, "refresh").to_owned();
        if saved["access"].is_string() && left(&saved) > 60 {
            return Ok(Access::Ready(text(&saved, "access").into()));
        }
        if !refresh.is_empty() {
            let fields = [("client_id", client.as_str()), ("grant_type", "refresh_token"), ("refresh_token", &refresh), ("scope", SCOPE)];
            let reply = token_request(&fields).send().await?;
            if reply.status == 429 || reply.status >= 500 {
                return Err(reply.success().err().unwrap_or_default().into());
            }
            return Ok(match tokens(&client, &reply.json()?, now(), &refresh) {
                Some(fresh) => {
                    let access = text(&fresh, "access").to_owned();
                    save(ctx, fresh).await?;
                    Access::Ready(access)
                }
                None => {
                    secrets::remove(ctx, STORE).await?;
                    Access::Nobody("The last sign-in has ended.".into())
                }
            });
        }
        let pending = saved["pending"].clone();
        if !pending.is_object() {
            return Ok(Access::Nobody(String::new()));
        }
        if left(&pending) <= 0 {
            secrets::remove(ctx, STORE).await?;
            return Ok(Access::Nobody("The code has expired.".into()));
        }
        let waiting = Access::Waiting(json!({"code": pending["code"], "url": pending["url"]}));
        if !ask {
            return Ok(waiting);
        }
        // Asked to slow down, this skips every other turn.
        if pending["skip"] == true {
            saved["pending"]["skip"] = json!(false);
            save(ctx, saved).await?;
            return Ok(waiting);
        }
        let fields = [("client_id", client.as_str()), ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"), ("device_code", text(&pending, "secret"))];
        let Ok(reply) = token_request(&fields).send().await else { return Ok(waiting) };
        let Ok(answer) = reply.json() else { return Ok(waiting) };
        if let Some(fresh) = tokens(&client, &answer, now(), "") {
            let access = text(&fresh, "access").to_owned();
            save(ctx, fresh).await?;
            return Ok(Access::Ready(access));
        }
        match text(&answer, "error") {
            "authorization_pending" => {}
            "slow_down" => {
                saved["pending"]["skip"] = json!(true);
                save(ctx, saved).await?;
            }
            _ => {
                secrets::remove(ctx, STORE).await?;
                return Ok(Access::Nobody(refusal(&answer)));
            }
        }
        Ok(waiting)
    }

    async fn start_sign_in(&self, ctx: &ExtensionContext) -> Result<(), Fault> {
        let client = self.client()?;
        let request = web::Request::new(reqwest::Method::POST, format!("{SIGN_IN}/devicecode")).body(form(&[("client_id", &client), ("scope", SCOPE)]));
        let reply = request.send().await?;
        if reply.status == 429 || reply.status >= 500 {
            return Err(reply.success().err().unwrap_or_default().into());
        }
        let answer = reply.json()?;
        let (secret, code) = (text(&answer, "device_code"), ui::clean_line(text(&answer, "user_code"), 40));
        let Some(url) = web::safe_link(text(&answer, "verification_uri")).filter(|u| u.starts_with("https://")) else {
            return Err(Fault::titled("Sign-In Did Not Start", refusal(&answer)));
        };
        if secret.is_empty() || code.is_empty() {
            return Err(Fault::titled("Sign-In Did Not Start", refusal(&answer)));
        }
        let expires = now().saturating_add(answer["expires_in"].as_i64().unwrap_or(900).clamp(60, 3600));
        save(ctx, json!({"client": client, "pending": {"secret": secret, "code": code, "url": url, "expires": expires}})).await?;
        Ok(())
    }

    async fn ask_graph(&self, ctx: &ExtensionContext, token: &str, id: &str) -> Result<Value, Fault> {
        let url = format!("https://graph.microsoft.com/v1.0/tenantRelationships/findTenantInformationByTenantId(tenantId='{id}')");
        let reply = kit::read(|| web::Request::get(url.as_str()).bearer(token).header("Accept", "application/json")).await?;
        match reply.status {
            200 => {}
            404 => return Ok(json!({"domain": id, "error": "No Microsoft tenant has this ID"})),
            401 => {
                secrets::remove(ctx, STORE).await?;
                return Err(Fault::titled("Sign In Again", "Microsoft no longer accepts the saved sign-in. Refresh to sign in again."));
            }
            403 => {
                let why = "An administrator of your organization has to allow the permission CrossTenantInformation.ReadBasic.All for this app.";
                return Err(Fault::setup("Permission Needed", why, Some(("About This Permission", "https://learn.microsoft.com/graph/permissions-reference#crosstenantinformationreadbasicall"))));
            }
            _ => return Err(reply.success().err().unwrap_or_else(|| "Microsoft Graph did not answer as expected".into()).into()),
        }
        let info = reply.json()?;
        let name = |key: &str| Some(ui::clean_line(text(&info, key), 200)).filter(|s| !s.is_empty());
        Ok(json!({
            "domain": name("defaultDomainName").unwrap_or_else(|| id.to_owned()), "tenantId": id, "cloud": "commercial",
            "brand": name("displayName").or_else(|| name("federationBrandName")),
        }))
    }

    async fn load_organization(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let id = text(screen, "query").trim().to_lowercase();
        let typing = screen["typing"] == true;
        for old in ["result", "device", "said"] {
            screen[old] = Value::Null;
        }
        screen["id"] = json!(id);
        if !is_guid(&id) || PERSONAL.iter().any(|(known, ..)| *known == id) {
            return Ok(());
        }
        match self.access(ctx, !typing).await? {
            Access::Ready(token) => {
                let result = self.ask_graph(ctx, &token, &id).await?;
                record(ctx, std::slice::from_ref(&result)).await;
                screen["result"] = result;
            }
            Access::Waiting(device) => screen["device"] = device,
            Access::Nobody(said) => screen["said"] = json!(said),
        }
        Ok(())
    }

    fn draw_find(screen: &Value, view: &mut View) -> Page {
        let (query, rows) = (text(screen, "query"), array(&screen["rows"]));
        let title = "Find Tenant ID";
        if query.trim().is_empty() {
            let mut children = vec![];
            for result in rows {
                let domain = text(result, "domain");
                let more = [
                    view.action("Look Up Again", "push", json!({"name": "find", "query": domain})),
                    danger(view, "Remove from History", "forget", domain.into()),
                    danger(view, "Clear History", "clear", Value::Null),
                ];
                children.push(tenant_row(result, view, &more));
            }
            let content = if children.is_empty() {
                let about = "Type a domain, an email address or a URL. Separate several with spaces or commas.";
                ui::empty("List.EmptyView", "Find a Microsoft Tenant ID", about, &[])
            } else {
                kit::section("Recent Lookups", children.len(), children)
            };
            return Page::new(title, answers(query, HINT, vec![content], false));
        }
        if rows.is_empty() {
            let empty = ui::empty("List.EmptyView", "Keep Typing", "Enter a complete domain, such as contoso.com.", &[]);
            return Page::new(title, answers(query, HINT, vec![empty], false));
        }
        let mut more = vec![refresh(view)];
        if found(rows).count() > 1 {
            let ids: Vec<&str> = found(rows).map(|r| text(r, "tenantId")).collect();
            more.push(copy(view, "Copy All as CSV", &table(rows), "Copied as CSV"));
            more.push(copy(view, "Copy All Tenant IDs", &ids.join("\n"), "Tenant IDs copied"));
        }
        let children = rows.iter().map(|r| tenant_row(r, view, &more)).collect();
        Page::new(title, answers(query, HINT, children, rows.len() == 1 && found(rows).count() == 1))
    }

    fn draw_organization(screen: &Value, view: &mut View) -> Page {
        let (query, id) = (text(screen, "query"), text(screen, "id"));
        let (title, hint) = ("Find Organization", "Paste a tenant ID");
        let out = view.action("Sign Out", "sign-out", Value::Null);
        let page = |children: Vec<Value>, detail: bool| Page::new(title, answers(query, hint, children, detail));
        if let Some(row) = personal_row(id, view) {
            return page(vec![row], true);
        }
        if !is_guid(id) {
            let title = if id.is_empty() { "Look Up a Tenant by Its ID" } else { "This Is Not a Tenant ID" };
            let about = "Paste an ID such as 72f988bf-86f1-41af-91ab-2d7cd011db47 to see the organization behind it.";
            return page(vec![ui::empty("List.EmptyView", title, about, &[out])], false);
        }
        if screen["result"].is_object() {
            let more = [refresh(view), out];
            let known = screen["result"]["tenantId"].is_string();
            return page(vec![tenant_row(&screen["result"], view, &more)], known);
        }
        let device = &screen["device"];
        if device.is_object() {
            let (code, url) = (text(device, "code"), text(device, "url"));
            let actions = [
                view.action("Copy Code and Open Microsoft", "enter-code", json!({"code": code, "url": url})),
                view.action("Check Now", "refresh", Value::Null),
                view.action("Cancel Sign-In", "sign-out", Value::Null),
            ];
            let about = format!("Enter this code at {url} and sign in with a work or school account. The result appears here after that.");
            return Page { poll: Some(5000), ..page(vec![ui::empty("List.EmptyView", &format!("Your Code: {code}"), &about, &actions)], false) };
        }
        let about = "Only signed-in users may ask Microsoft for the name behind a tenant ID. Use a work or school account; the extension gets permission to read basic information about other tenants and nothing else.";
        let about = format!("{} {about}", text(screen, "said"));
        let actions = [view.action("Sign In with Microsoft", "sign-in", Value::Null)];
        page(vec![ui::empty("List.EmptyView", "Sign-In Needed", about.trim(), &actions)], false)
    }
}

impl App for Finder {
    fn home(&self, payload: &Value) -> Value {
        let query = text(&payload["argumentValues"], "query").trim();
        json!({"name": if self.command == "lookup-by-tenant-id" { "organization" } else { "find" }, "query": ui::clean_line(query, 4000)})
    }

    fn searches(&self, _screen: &Value) -> bool {
        true
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "name") == "organization" {
            return self.load_organization(ctx, screen).await;
        }
        let query = text(screen, "query").trim();
        screen["rows"] = if query.is_empty() {
            sdk::read_store(ctx, HISTORY).await?["list"].take()
        } else {
            let results = resolve_all(domains(query)).await;
            record(ctx, &results).await;
            json!(results)
        };
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "name") == "organization" { Self::draw_organization(screen, view) } else { Self::draw_find(screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, _screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "paste" => {
                let reply = ctx.host("host.clipboard.pasteText", json!({"text": data})).await?;
                ui::checked(reply, "Tezbar could not paste the tenant ID")?;
                Ok(After::Stay)
            }
            "forget" => {
                let change = move |saved: &mut Value| {
                    if let Some(list) = saved["list"].as_array_mut() {
                        list.retain(|r| r["domain"] != data);
                    }
                    Ok(())
                };
                sdk::update_store(ctx, HISTORY, change).await?;
                Ok(After::Reload)
            }
            "clear" => {
                if !kit::confirm(ctx, "Clear the history?", "All recent lookups are removed from this list.", "Clear").await? {
                    return Ok(After::Stay);
                }
                let change = |saved: &mut Value| {
                    *saved = json!({});
                    Ok(())
                };
                sdk::update_store(ctx, HISTORY, change).await?;
                Ok(After::Reload)
            }
            "sign-in" => {
                self.start_sign_in(ctx).await?;
                Ok(After::Reload)
            }
            "enter-code" => {
                ui::copy_text(ctx, text(&data, "code"), "").await?;
                ui::open_url(ctx, text(&data, "url")).await?;
                Ok(After::Said("Code Copied".into(), "Paste it on the page that opened.".into()))
            }
            "sign-out" => {
                secrets::remove(ctx, STORE).await?;
                Ok(After::Changed("Signed Out".into(), "The saved sign-in was removed from this computer.".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

/// The text the user has selected, or else what is on the clipboard.
async fn selected_or_copied(ctx: &ExtensionContext) -> Result<String, String> {
    if let Ok(selected) = ctx.host("host.selection.read", json!({"kind": "text"})).await {
        if let Some(selected) = selected.as_str().filter(|s| !s.trim().is_empty()) {
            return Ok(selected.to_owned());
        }
    }
    let copied = ctx.host("host.clipboard.read", json!({"format": "text"})).await?;
    Ok(copied.as_str().unwrap_or_default().to_owned())
}

async fn from_clipboard(ctx: &ExtensionContext) -> CoreResult {
    let input = selected_or_copied(ctx).await?;
    let domains = domains(&input);
    if domains.is_empty() {
        return Err("There is no domain in the selection or on the clipboard".into());
    }
    let results = resolve_all(domains).await;
    let all: Vec<&Value> = found(&results).collect();
    let (content, said) = match all.as_slice() {
        [] => {
            let trouble = results.iter().find(|r| r["failed"] == true).or(results.first());
            return Err(trouble.map(|r| text(r, "error").to_owned()).unwrap_or_default());
        }
        [one] if results.len() == 1 => {
            let (id, brand) = (text(one, "tenantId"), text(one, "brand"));
            (id.to_owned(), if brand.is_empty() { format!("Copied {id}") } else { format!("Copied {id} ({brand})") })
        }
        [one] => (text(one, "tenantId").to_owned(), format!("Copied the tenant ID of {}; the other domains have none", text(one, "domain"))),
        many if many.len() == results.len() => (table(&results), format!("Copied {} tenant IDs as CSV", many.len())),
        many => (table(&results), format!("Copied {} of {} tenant IDs as CSV", many.len(), results.len())),
    };
    record(ctx, &results).await;
    ui::copy_text(ctx, &content, "").await?;
    Ok(sdk::no_view(&said))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "resolve-from-clipboard" {
        // The app also calls the command when it ends the session; that must not act a second time.
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        return from_clipboard(ctx).await;
    }
    let app = Finder { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_are_found_in_any_text() {
        for (raw, expected) in [
            ("contoso.com", Some("contoso.com")),
            ("https://www.Contoso.com:443/a?b=c@d.e", Some("contoso.com")),
            ("Анна <anna@contoso.com>", Some("contoso.com")),
            ("<anna@contoso.com>", Some("contoso.com")),
            ("contoso.com.", Some("contoso.com")),
            ("пример.рф", Some("xn--e1afmkfd.xn--p1ai")),
            ("contoso", None),
            ("-a.com", None),
            ("1.2.3.4", None),
            ("a.b1", None),
            ("😀", None),
            ("", None),
        ] {
            assert_eq!(domain_of(raw).as_deref(), expected, "{raw}");
        }
        assert_eq!(domain_of(&format!("{}.com", "a".repeat(64))), None);
        assert_eq!(domains("a.com, b.com;A.com\tc.com and more"), ["a.com", "b.com", "c.com"]);
        let many: String = (0..80).map(|n| format!("a{n}.com ")).collect();
        assert_eq!(domains(&many).len(), MOST);
    }

    #[test]
    fn the_tenant_is_read_from_the_configuration() {
        let id = "72F988BF-86f1-41af-91ab-2d7cd011db47";
        assert!(is_guid(id) && !is_guid("72f988bf86f141af91ab2d7cd011db47") && !is_guid("zzf988bf-86f1-41af-91ab-2d7cd011db47"));
        let tenant = tenant_in("a.com", &CLOUDS[1], &json!({"issuer": format!("https://x/{id}/v2.0"), "tenant_region_scope": "WW"})).unwrap();
        assert_eq!((text(&tenant, "tenantId"), text(&tenant, "cloud"), text(&tenant, "region")), (id.to_lowercase().as_str(), "usGov", "WW"));
        assert!(tenant_in("a.com", &CLOUDS[0], &json!({"issuer": "https://x/{tenantid}/v2.0"})).is_none());
        assert_eq!(cloud(&tenant).login, "login.microsoftonline.us");
    }

    #[test]
    fn a_table_is_safe_to_open() {
        let rows = [
            json!({"domain": "a.com", "tenantId": "1", "cloud": "china", "brand": "=SUM(\"A\", 1)", "type": "Managed"}),
            json!({"domain": "b.com", "error": "none"}),
        ];
        let lines = table(&rows);
        assert_eq!(lines, "domain,tenantId,cloud,organization,authType\na.com,1,China (21Vianet),\"'=SUM(\"\"A\"\", 1)\",Managed");
    }

    #[test]
    fn sign_in_answers_are_understood() {
        let saved = tokens("c", &json!({"access_token": "a", "expires_in": 100}), 1000, "old").unwrap();
        assert_eq!(saved, json!({"client": "c", "access": "a", "expires": 1100, "refresh": "old"}));
        assert!(tokens("c", &json!({"error": "x"}), 0, "").is_none());
        assert!(refusal(&json!({"error": "invalid_client", "error_description": "AADSTS7000218: The request body must…"})).contains("public client"));
        assert_eq!(refusal(&json!({"error": "other", "error_description": "Первая.\r\nTrace ID: 1"})), "Первая.");
        assert!(refusal(&json!([])).contains("makes no sense"));
    }
}
