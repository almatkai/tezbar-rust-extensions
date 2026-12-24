//! Zoho Mail: accounts, their messages, and the domains of the organization.
//!
//! The sign-in uses the user's own "Self Client" from the Zoho API console, so no other party sees
//! the tokens. They are kept by `secrets`.
use crate::{html, kit::{self, array, id, number, Fault, After, App, Page, Row, View}, secrets};
use chrono::DateTime;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, text}, web};

const SESSION: &str = "session";
const ADMIN: &str = "https://mailadmin.zoho.com/cpanel/home.do#dashboard";
const CONSOLE: &str = "https://api-console.zoho.com/";
const SCOPES: &str = "ZohoMail.accounts.READ,ZohoMail.folders.READ,ZohoMail.messages.READ,ZohoMail.messages.UPDATE,ZohoMail.organization.accounts.READ,ZohoMail.organization.domains.READ,ZohoMail.partner.organization.READ";
const PAGE: usize = 20;
/// The end of the address of each Zoho data centre, and its name.
const CENTRES: [(&str, &str); 9] = [
    ("zoho.com", "United States (zoho.com)"),
    ("zoho.eu", "Europe (zoho.eu)"),
    ("zoho.in", "India (zoho.in)"),
    ("zoho.com.au", "Australia (zoho.com.au)"),
    ("zoho.jp", "Japan (zoho.jp)"),
    ("zohocloud.ca", "Canada (zohocloud.ca)"),
    ("zoho.sa", "Saudi Arabia (zoho.sa)"),
    ("zoho.uk", "United Kingdom (zoho.uk)"),
    ("zoho.com.cn", "China (zoho.com.cn)"),
];

struct Zoho<'a> {
    command: &'a str,
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Zoho { command }, ctx, op, payload, state).await
}

fn signed_out(message: &str) -> Fault {
    Fault::titled("Sign In to Zoho", message).fix("Sign In", json!({"kind": "signin"}))
}

/// Only a known address, never one that came from a file or a form.
fn centre(session: &Value) -> &'static str {
    CENTRES.iter().map(|(end, _)| *end).find(|end| *end == text(session, "centre")).unwrap_or(CENTRES[0].0)
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Milliseconds as a number or as text.
fn time(millis: &Value) -> String {
    let millis = number(millis).filter(|n| *n > 0.0);
    millis.and_then(|n| DateTime::from_timestamp_millis(n as i64)).map(|t| t.to_rfc3339()).unwrap_or_default()
}

fn size(bytes: &Value) -> String {
    let Some(mut size) = number(bytes).filter(|n| *n >= 0.0) else { return String::new() };
    let mut unit = "B";
    for next in ["KB", "MB", "GB"] {
        if size < 1024.0 {
            break;
        }
        (size, unit) = (size / 1024.0, next);
    }
    if unit == "B" { format!("{size:.0} B") } else { format!("{size:.1} {unit}") }
}

/// The error code of an answer that failed, in either of Zoho's two shapes.
fn failure(status: u16, body: &Value) -> Option<(String, String)> {
    if let Some(list) = body.as_array() {
        let said = list.iter().find(|entry| entry.is_object()).unwrap_or(&Value::Null);
        return Some((text(said, "errorCode").to_owned(), text(said, "msg").to_owned()));
    }
    let code = body["status"]["code"].as_u64().unwrap_or(status.into());
    if (200..300).contains(&status) && (200..300).contains(&code) {
        return None;
    }
    let about = [text(&body["data"], "moreInfo"), text(&body["status"], "description")].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
    Some((text(&body["data"], "errorCode").to_owned(), about.to_owned()))
}

async fn tokens(centre: &str, fields: &[(&str, &str)]) -> Result<Value, Fault> {
    let form = fields.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
    let request = web::Request::new(reqwest::Method::POST, format!("https://accounts.{centre}/oauth/v2/token")).body(web::Body::Form(form));
    let reply = request.send().await?;
    if reply.status >= 500 || reply.status == 429 {
        return Err(Fault::titled("Zoho Is Having Problems", format!("The sign-in answered with HTTP {}. Try again later.", reply.status)));
    }
    let said = reply.json().unwrap_or_default();
    if !text(&said, "access_token").is_empty() {
        return Ok(said);
    }
    Err(Fault::titled(
        "Zoho Refused the Sign-In",
        match text(&said, "error") {
            "invalid_code" => "The code is wrong, was used before, or has expired. Generate a new one.".to_owned(),
            "invalid_client" | "invalid_client_secret" => "Check the client ID, the client secret and the data centre.".to_owned(),
            "" => "It gave no reason. Check the data centre and try again.".to_owned(),
            other => format!("It said: {}", ui::clean_line(other, 200)),
        },
    ))
}

/// A new access token from the saved refresh token.
async fn renew(ctx: &ExtensionContext, session: &Value) -> Result<String, Fault> {
    let fields = [("grant_type", "refresh_token"), ("client_id", text(session, "client")), ("client_secret", text(session, "secret")), ("refresh_token", text(session, "refresh"))];
    let said = tokens(centre(session), &fields).await.map_err(|fault| {
        if fault.title == "Zoho Refused the Sign-In" { signed_out("Your Zoho sign-in is no longer valid. Sign in again.") } else { fault }
    })?;
    let access = text(&said, "access_token").to_owned();
    let (fresh, lifetime, used) = (access.clone(), said["expires_in"].as_i64().unwrap_or(3600), text(session, "refresh").to_owned());
    let save = move |saved: &mut Value| {
        // Someone may have signed out or in again meanwhile.
        if text(saved, "refresh") == used {
            saved["access"] = json!(fresh);
            saved["expires"] = json!(now() + lifetime);
        }
        Ok(())
    };
    secrets::update(ctx, SESSION, save).await?;
    Ok(access)
}

/// Asks Zoho Mail and unwraps `data`. An expired token is renewed once.
async fn ask(ctx: &ExtensionContext, path: &str, change: Option<&Value>) -> Result<Value, Fault> {
    let session = secrets::load(ctx, SESSION).await?;
    if text(&session, "refresh").is_empty() {
        return Err(signed_out("Connect your Zoho account to see your mail."));
    }
    let mut token = text(&session, "access").to_owned();
    let mut fresh = false;
    if token.is_empty() || session["expires"].as_i64().unwrap_or(0) < now() + 60 {
        (token, fresh) = (renew(ctx, &session).await?, true);
    }
    let url = format!("https://mail.{}/api/{path}", centre(&session));
    loop {
        let build = || {
            let request = match change {
                Some(body) => web::Request::new(reqwest::Method::PUT, url.as_str()).body(web::Body::Json(body.clone())),
                None => web::Request::get(url.as_str()),
            };
            request.header("Accept", "application/json").header("Authorization", format!("Zoho-oauthtoken {token}"))
        };
        let reply = if change.is_some() { kit::write(build()).await? } else { kit::read(build).await? };
        if reply.status == 429 || reply.status >= 500 {
            let title = if reply.status == 429 { "Too Many Requests" } else { "Zoho Is Having Problems" };
            return Err(Fault::titled(title, format!("Zoho Mail answered with HTTP {}. Wait a moment and refresh.", reply.status)));
        }
        let Ok(body) = reply.json() else {
            return Err(Fault::titled("Zoho Sent an Unreadable Answer", "It was not valid JSON. Try again later."));
        };
        let Some((code, about)) = failure(reply.status, &body) else {
            return Ok(body["data"].clone());
        };
        let expired = reply.status == 401 || matches!(code.as_str(), "INVALID_TICKET" | "INVALID_OAUTHTOKEN");
        if expired && !fresh {
            // A refused token changed nothing, so the request can be sent again.
            (token, fresh) = (renew(ctx, &session).await?, true);
            continue;
        }
        return Err(match code.as_str() {
            _ if expired => signed_out("Zoho did not accept the sign-in. Sign in again."),
            "INVALID_OAUTHSCOPE" => signed_out("The sign-in lacks a permission. Sign in again with all the scopes listed in the form."),
            _ => {
                let said = [about, code].into_iter().find(|s| !s.is_empty()).unwrap_or_else(|| format!("HTTP {}", reply.status));
                Fault::titled("Zoho Refused the Request", ui::clean_line(&said, 300))
            }
        });
    }
}

/// What the message list needs. Ids may be numbers too large for others to read exactly.
fn brief(message: &Value) -> Value {
    json!({
        "id": id(&message["messageId"]), "numeric": message["messageId"].is_number(), "folder": id(&message["folderId"]),
        "subject": html::decode(text(message, "subject")), "from": html::decode(text(message, "fromAddress")),
        "size": size(&message["size"]), "time": time(&message["receivedTime"]), "unread": id(&message["status"]) == "0",
    })
}

impl App for Zoho<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": if self.command == "domains" { "domains" } else { "accounts" }})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "accounts" => {
                let accounts = ask(ctx, "accounts", None).await?;
                screen["rows"] = array(&accounts)
                    .iter()
                    .map(|account| {
                        let addresses: Vec<Value> = array(&account["emailAddress"]).iter().map(|a| json!({"mail": text(a, "mailId"), "main": a["isPrimary"] == true})).collect();
                        json!({"id": id(&account["accountId"]), "name": text(account, "displayName"), "role": text(account, "role"), "addresses": addresses})
                    })
                    .collect();
            }
            "domains" => {
                let zoid = id(&ask(ctx, "organization", None).await?["zoid"]);
                if zoid.is_empty() {
                    return Err(Fault::titled("No Organization", "This Zoho account does not belong to an organization, so it has no domains."));
                }
                screen["rows"] = ask(ctx, &format!("organization/{}/domains", kit::enc(&zoid)), None).await?["domainVO"].clone();
            }
            "mail" => {
                let account = kit::enc(text(screen, "account"));
                if !screen["folders"].is_array() {
                    let folders = ask(ctx, &format!("accounts/{account}/folders"), None).await?;
                    let inbox = array(&folders).iter().find(|f| text(f, "folderType").eq_ignore_ascii_case("inbox") || text(f, "folderName").eq_ignore_ascii_case("inbox"));
                    screen["folder"] = json!(inbox.or(array(&folders).first()).map(|f| id(&f["folderId"])).unwrap_or_default());
                    screen["folders"] = array(&folders).iter().take(200).map(|f| json!([id(&f["folderId"]), html::decode(text(f, "folderName"))])).collect();
                }
                if text(screen, "folder").is_empty() {
                    screen["rows"] = json!([]);
                    return Ok(());
                }
                let start = if screen["appending"] == true { array(&screen["rows"]).len() + 1 } else { 1 };
                let found = ask(ctx, &format!("accounts/{account}/messages/view?folderId={}&limit={PAGE}&start={start}", kit::enc(text(screen, "folder"))), None).await?;
                let rows: Vec<Value> = array(&found).iter().map(brief).collect();
                screen["more"] = json!(rows.len() == PAGE);
                kit::collect(screen, rows);
            }
            "message" => {
                let path = format!("accounts/{}/folders/{}/messages/{}/content", kit::enc(text(screen, "account")), kit::enc(text(screen, "folder")), kit::enc(text(screen, "id")));
                screen["content"] = json!(html::to_markdown(text(&ask(ctx, &path, None).await?, "content"), 200_000));
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let rows = array(&screen["rows"]);
        match text(screen, "kind") {
            "signin" => {
                let actions = vec![view.submit("Sign In", "signin", Value::Null), view.action("Open Zoho API Console", "open", CONSOLE), kit::copy(view, "Copy Scopes", SCOPES, "Copied Scopes")];
                let centres: Vec<Value> = CENTRES.iter().map(|(end, name)| json!([end, name])).collect();
                let fields = vec![
                    kit::describe("How To", "In the Zoho API console add a Self Client. Its Client Secret tab shows the first two values. Under Generate Code paste the scopes, choose 10 minutes, and enter the code below before it expires."),
                    kit::field("Dropdown", "centre", "Data Centre", screen, json!(CENTRES[0].0), json!({"options": centres})),
                    kit::field("TextField", "clientId", "Client ID", screen, json!(""), json!({"placeholder": "1000.…", "required": true})),
                    kit::field("PasswordField", "clientSecret", "Client Secret", screen, json!(""), json!({"required": true})),
                    kit::field("PasswordField", "code", "Generated Code", screen, json!(""), json!({"placeholder": "1000.…", "required": true})),
                    kit::describe("Scopes", SCOPES),
                ];
                Page::new("Sign In to Zoho", kit::form(fields, actions))
            }
            "mail" => {
                let again = kit::refresh(view);
                let items: Vec<Value> = rows
                    .iter()
                    .map(|mail| {
                        let unread = mail["unread"] == true;
                        let (label, verb) = if unread { ("Mark as Read", "read") } else { ("Mark as Unread", "unread") };
                        let open = json!({"kind": "message", "account": screen["account"], "id": mail["id"], "folder": mail["folder"], "mail": mail});
                        let actions = vec![view.action("View Email Content", "push", open), view.action(label, verb, mail.clone()), again.clone()];
                        Row {
                            id: text(mail, "id"),
                            title: text(mail, "from"),
                            subtitle: text(mail, "subject"),
                            icon: kit::icon("Circle", if unread { "blue" } else { "secondaryText" }),
                            accessories: vec![kit::note(text(mail, "size")), kit::date(text(mail, "time"))],
                            actions,
                            ..Row::default()
                        }
                        .build()
                    })
                    .collect();
                let children = if items.is_empty() { vec![ui::empty("List.EmptyView", "No Messages", "This folder is empty.", &[again])] } else { vec![ui::section(text(screen, "name"), items)] };
                let mut props = json!({"searchBarPlaceholder": "Search the loaded messages"});
                let folders: Vec<(&str, &str)> = array(&screen["folders"]).iter().filter_map(|f| Some((f[0].as_str()?, f[1].as_str()?))).collect();
                if !folders.is_empty() {
                    props["searchBarAccessory"] = kit::choice(view, "Folder", "folder", text(screen, "folder"), true, &folders);
                }
                Page::new(ui::clean_line(text(screen, "name"), 200), kit::list(children, props))
            }
            "message" => {
                let mail = &screen["mail"];
                let subject = Some(ui::clean_line(text(mail, "subject"), 300)).filter(|s| !s.is_empty()).unwrap_or_else(|| "No subject".into());
                let content = Some(text(screen, "content")).filter(|s| !s.trim().is_empty()).unwrap_or("*This message has no text.*");
                let facts = [("From", text(mail, "from").to_owned()), ("Received", kit::stamp(text(mail, "time"))), ("Size", text(mail, "size").to_owned())];
                let actions = vec![kit::refresh(view)];
                Page::new(subject.clone(), kit::detail(&format!("# {}\n\n{content}", ui::escape_markdown(&subject)), &facts, actions))
            }
            kind => {
                let domains = kind == "domains";
                let mut common = vec![kit::refresh(view), kit::danger(view, "Sign Out", "signout", Value::Null)];
                let mut children = vec![];
                for (index, row) in rows.iter().enumerate() {
                    if domains {
                        let name = text(row, "domainName");
                        let verified = row["verificationStatus"] == true || row["verificationStatus"] == "true";
                        let state = if verified { kit::tag("Verified", "green") } else { kit::tag("Not Verified", "red") };
                        let mut actions = vec![kit::copy(view, "Copy Domain", name, "Copied Domain")];
                        actions.extend(common.clone());
                        children.push(Row { id: &format!("domain-{index}"), title: name, icon: kit::icon("Globe", "blue"), accessories: vec![state, kit::date(&time(&row["createdTime"]))], actions, ..Row::default() }.build());
                        continue;
                    }
                    let addresses = array(&row["addresses"]).iter().enumerate().map(|(place, address)| {
                        let mail = text(address, "mail");
                        let mut actions = vec![view.action("Emails", "push", json!({"kind": "mail", "account": row["id"], "name": row["name"]})), kit::copy(view, "Copy Address", mail, "Copied Address")];
                        actions.extend(common.clone());
                        let owner = text(row, "role") == "super_admin" && address["main"] == true;
                        let role = if owner { vec![kit::tag("Super Administrator", "yellow")] } else { vec![] };
                        Row { id: &format!("address-{index}-{place}"), title: mail, icon: kit::icon("Person", "blue"), accessories: role, actions, keywords: vec![text(row, "name").to_owned()], ..Row::default() }.build()
                    });
                    children.push(ui::section(text(row, "name"), addresses.collect()));
                }
                if children.is_empty() {
                    common.insert(0, view.action("Open Zoho Mail Admin", "open", ADMIN));
                    let (title, what) = if domains { ("No Domains Yet", "domain") } else { ("No Accounts Yet", "account") };
                    children.push(ui::empty("List.EmptyView", title, &format!("Add an {what} in the Zoho Mail admin console first.").replace("an domain", "a domain"), &common));
                }
                Page::new(if domains { "Zoho Domains" } else { "Zoho Mail Accounts" }, kit::list(children, json!({"searchBarPlaceholder": format!("Search {kind}")})))
            }
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "signin" => {
                let wanted = [("clientId", "Enter the client ID."), ("clientSecret", "Enter the client secret."), ("code", "Enter the generated code.")];
                let missing: Vec<(&str, String)> = wanted.iter().filter(|(name, _)| kit::given(payload, name).is_empty()).map(|(name, error)| (*name, (*error).to_owned())).collect();
                if !missing.is_empty() {
                    return Err(kit::invalid(screen, payload, &missing));
                }
                kit::typed(screen, payload);
                let end = centre(&payload["formValues"]);
                let (client, secret) = (kit::given(payload, "clientId").to_owned(), kit::given(payload, "clientSecret").to_owned());
                let said = tokens(end, &[("grant_type", "authorization_code"), ("client_id", &client), ("client_secret", &secret), ("code", kit::given(payload, "code"))]).await?;
                if text(&said, "refresh_token").is_empty() {
                    return Err(Fault::titled("Zoho Sent No Lasting Sign-In", "Generate a new code with the Self Client and try again."));
                }
                let session = json!({
                    "centre": end, "client": client, "secret": secret, "refresh": said["refresh_token"], "access": said["access_token"],
                    "expires": now() + said["expires_in"].as_i64().unwrap_or(3600),
                });
                secrets::update(ctx, SESSION, move |saved| {
                    *saved = session;
                    Ok(())
                })
                .await?;
                Ok(After::Done("Signed In".into(), "Your Zoho account is connected".into()))
            }
            "signout" => {
                if !kit::confirm(ctx, "Sign out of Zoho?", "The saved sign-in is removed from this computer and revoked at Zoho.", "Sign Out").await? {
                    return Ok(After::Stay);
                }
                let session = secrets::load(ctx, SESSION).await.unwrap_or_default();
                secrets::remove(ctx, SESSION).await?;
                let form = vec![("token".to_owned(), text(&session, "refresh").to_owned())];
                let revoke = web::Request::new(reqwest::Method::POST, format!("https://accounts.{}/oauth/v2/token/revoke", centre(&session))).body(web::Body::Form(form));
                let revoked = matches!(revoke.send().await, Ok(reply) if reply.ok());
                let note = if revoked { "The sign-in was revoked at Zoho" } else { "Zoho could not be told; remove the Self Client in its console if you want" };
                Ok(After::Changed("Signed Out".into(), note.into()))
            }
            "read" | "unread" => {
                let message = text(&data, "id");
                // Zoho gets the id in the form it was given.
                let sent = if data["numeric"] == true { message.parse::<u64>().map_or_else(|_| json!(message), |n| json!(n)) } else { json!(message) };
                let mode = if verb == "read" { "markAsRead" } else { "markAsUnread" };
                ask(ctx, &format!("accounts/{}/updatemessage", kit::enc(text(screen, "account"))), Some(&json!({"mode": mode, "messageId": [sent]}))).await?;
                for row in screen["rows"].as_array_mut().into_iter().flatten() {
                    if text(row, "id") == message {
                        row["unread"] = json!(verb == "unread");
                    }
                }
                Ok(After::Said(if verb == "read" { "Marked as Read" } else { "Marked as Unread" }.into(), text(&data, "subject").to_owned()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_in_both_shapes() {
        assert_eq!(failure(200, &json!({"status": {"code": 200}, "data": []})), None);
        assert_eq!(failure(400, &json!({"status": {"code": 400, "description": "Bad"}, "data": {"errorCode": "INVALID_TICKET", "moreInfo": "Expired"}})), Some(("INVALID_TICKET".into(), "Expired".into())));
        assert_eq!(failure(200, &json!([500, {"errorCode": "URL_RULE", "msg": "No"}])), Some(("URL_RULE".into(), "No".into())));
        assert!(failure(200, &json!([])).is_some() && failure(404, &Value::Null).is_some());
    }

    #[test]
    fn messages_keep_large_ids() {
        let mail = brief(&json!({"messageId": 1_709_897_401_612_100_001_u64, "folderId": "9", "subject": "Чай &amp; \u{1F375}", "fromAddress": "a@b.example", "size": "2048", "receivedTime": "1700000000000", "status": "0"}));
        assert_eq!((text(&mail, "id"), text(&mail, "subject"), text(&mail, "size")), ("1709897401612100001", "Чай & \u{1F375}", "2.0 KB"));
        assert_eq!((&mail["unread"], &mail["numeric"], text(&mail, "time")), (&json!(true), &json!(true), "2023-11-14T22:13:20+00:00"));
        assert_eq!((size(&json!(5)), size(&Value::Null), time(&json!("x"))), ("5 B".into(), String::new(), String::new()));
    }

    #[test]
    fn only_known_data_centres() {
        assert_eq!(centre(&json!({"centre": "zoho.eu"})), "zoho.eu");
        assert_eq!(centre(&json!({"centre": "evil.example"})), "zoho.com");
    }
}
