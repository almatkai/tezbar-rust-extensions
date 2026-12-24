//! Purelymail: domains and their DNS records, users, routing rules, app passwords and credit.
use crate::kit;
use kit::{array, confirm, copy, danger, is_email, light, note, plural, refresh, tag, text, After, App, Fault, View};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://purelymail.com/api/v0/";
const NO_KEY: &str = "Add your Purelymail API token in the extension settings.";
const RULES: [(&str, &str); 4] = [
    ("any", "Every address"),
    ("catchall", "Every address without a user (catch-all)"),
    ("prefix", "Addresses that start with"),
    ("exact", "One address"),
];
/// Type, host and value of the records a domain needs besides its ownership code.
const REQUIRED: [(&str, &str, &str); 2] =
    [("MX", "", "mailserver.purelymail.com."), ("TXT", "", "v=spf1 include:_spf.purelymail.com ~all")];
const OPTIONAL: [(&str, &str, &str); 4] = [
    ("CNAME", "purelymail1._domainkey", "key1.dkimroot.purelymail.com."),
    ("CNAME", "purelymail2._domainkey", "key2.dkimroot.purelymail.com."),
    ("CNAME", "purelymail3._domainkey", "key3.dkimroot.purelymail.com."),
    ("CNAME", "_dmarc", "dmarcroot.purelymail.com."),
];

struct Purelymail {
    token: Result<String, Fault>,
}

/// The result inside an answer. The service reports most problems with a good HTTP status.
fn unwrap(mut data: Value) -> Result<Value, Fault> {
    match text(&data, "type") {
        "success" => Ok(data["result"].take()),
        "error" => {
            let said = [text(&data, "message"), text(&data, "code")].into_iter().find(|s| !s.is_empty()).unwrap_or("no reason given");
            let message = format!("Purelymail says: {}", ui::clean_line(said, 300));
            Err(Fault { settings: text(&data, "code").to_lowercase().contains("token"), message })
        }
        _ => Err("Purelymail answered in a format this extension does not know".into()),
    }
}

impl Purelymail {
    /// Every call is a POST, also those that only read.
    async fn call(&self, endpoint: &str, body: Value, change: bool) -> Result<Value, Fault> {
        let token = self.token.clone()?;
        // A password that was sent may not come back in an error message.
        let passwords: Vec<String> = ["password", "newPassword", "appPassword"].iter().map(|k| text(&body, k).to_owned()).filter(|p| !p.is_empty()).collect();
        let request = web::Request::new(Method::POST, format!("{API}{endpoint}")).header("Purelymail-Api-Token", token.clone());
        let request = request.body(web::Body::Json(body));
        let data = if change { kit::write(request, &token).await } else { kit::read(request, &token).await };
        data.and_then(unwrap).map_err(|mut fault| {
            for secret in passwords.iter().chain([&token]) {
                fault.message = fault.message.replace(secret.as_str(), "***");
            }
            fault
        })
    }

    async fn change(&self, endpoint: &str, body: Value) -> Result<Value, Fault> {
        self.call(endpoint, body, true).await
    }

    async fn rows(&self, endpoint: &str, name: &str, body: Value) -> Result<Vec<Value>, Fault> {
        kit::rows(&mut self.call(endpoint, body, false).await?[name])
    }

    async fn domains(&self, shared: bool) -> Result<Vec<Value>, Fault> {
        let mut found = self.rows("listDomains", "domains", json!({"includeShared": shared})).await?;
        found.retain(|d| shared || d["isShared"] != true);
        Ok(found)
    }
}

fn is_domain(raw: &str) -> bool {
    let label = |l: &str| !l.is_empty() && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let end = |e: &str| e.len() >= 2 && (e.bytes().all(|b| b.is_ascii_lowercase()) || e.starts_with("xn--"));
    raw.len() <= 253 && raw.split('.').all(label) && raw.rsplit_once('.').is_some_and(|(_, e)| end(e))
}

fn domain_of(user: &str) -> &str {
    user.rsplit_once('@').map_or("", |(_, domain)| domain)
}

/// What a rule matches, as an address pattern, and its kind.
fn pattern(rule: &Value) -> (String, &'static str) {
    let (user, domain) = (text(rule, "matchUser"), text(rule, "domainName"));
    match (rule["prefix"] == true, rule["catchall"] == true) {
        (_, true) => (format!("*@{domain}"), "Catch-all"),
        (true, false) if user.is_empty() => (format!("*@{domain}"), "Every address"),
        (true, false) => (format!("{user}*@{domain}"), "Starts with"),
        (false, false) => (format!("{user}@{domain}"), "Exact"),
    }
}

/// The request for a new rule from the submitted form.
fn new_rule(kind: &str, payload: &Value) -> Result<Value, String> {
    let domain = kit::typed(payload, "domainName");
    let user = if matches!(kind, "prefix" | "exact") { kit::typed(payload, "matchUser") } else { "" };
    if matches!(kind, "prefix" | "exact") && (user.is_empty() || user.contains(['@', ' '])) {
        return Err("Enter only the part before the @".into());
    }
    let targets: Vec<&str> = kit::typed(payload, "targetAddresses").split([',', ';', '\n']).map(str::trim).filter(|t| !t.is_empty()).collect();
    if let Some(bad) = targets.iter().find(|t| !is_email(t)) {
        return Err(format!("“{}” is not an email address", ui::clean_line(bad, 100)));
    }
    if domain.is_empty() || targets.is_empty() {
        return Err("Choose a domain and enter at least one target address".into());
    }
    Ok(json!({
        "domainName": domain, "prefix": kind != "exact", "matchUser": user,
        "targetAddresses": targets, "catchall": kind == "catchall",
    }))
}

/// The request for a new user from the submitted form.
fn new_user(payload: &Value) -> Result<Value, String> {
    let values = &payload["formValues"];
    let (user, domain, password) = (kit::typed(payload, "userName"), kit::typed(payload, "domainName"), text(values, "password"));
    if user.is_empty() || user.contains(['@', ' ']) || domain.is_empty() {
        return Err("Enter only the part before the @ and choose a domain".into());
    }
    if password.is_empty() || password != text(values, "confirmPassword") {
        return Err("The two passwords are empty or do not match".into());
    }
    let mut body = json!({"userName": user, "domainName": domain, "password": password});
    for id in ["enablePasswordReset", "enableSearchIndexing", "sendWelcomeEmail"] {
        body[id] = json!(values[id] == true);
    }
    for id in ["recoveryEmail", "recoveryEmailDescription", "recoveryPhone", "recoveryPhoneDescription"] {
        if !kit::typed(payload, id).is_empty() {
            body[id] = json!(kit::typed(payload, id));
        }
    }
    Ok(body)
}

/// Only what the user changes. An option left alone is not sent, so it keeps its value.
fn user_changes(user: &str, payload: &Value) -> Result<Value, String> {
    let mut body = json!({"userName": user});
    let name = kit::typed(payload, "newUserName");
    if !name.is_empty() {
        if !is_email(name) {
            return Err("Enter the new name as a full address".into());
        }
        body["newUserName"] = json!(name);
    }
    let password = text(&payload["formValues"], "newPassword");
    if !password.is_empty() {
        body["newPassword"] = json!(password);
    }
    for id in ["enableSearchIndexing", "enablePasswordReset", "requireTwoFactorAuthentication"] {
        match kit::typed(payload, id) {
            "on" => body[id] = json!(true),
            "off" => body[id] = json!(false),
            _ => {}
        }
    }
    if body.as_object().is_none_or(|b| b.len() < 2) {
        return Err("Nothing was changed".into());
    }
    Ok(body)
}

/// Back to the list a form was opened from, or to a page that says what happened.
fn done(screen: &Value, said: String) -> After {
    if screen["pushed"] == true {
        return After::Done(said);
    }
    After::Swap(json!({"kind": "done", "said": said, "again": screen["kind"]}), String::new())
}

fn money(credit: &Value) -> Option<String> {
    let amount = credit.as_f64().or_else(|| credit.as_str()?.trim().parse().ok()).filter(|n| n.is_finite())?;
    Some(if amount < 0.0 { format!("-${:.2}", -amount) } else { format!("${amount:.2}") })
}

impl App for Purelymail {
    fn home(&self, command: &str) -> Value {
        let local = command.starts_with("list-");
        json!({"kind": command, "local": local, "filter": "all"})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let (key, rows) = match text(screen, "kind") {
            "list-domains" => ("rows", self.domains(true).await?),
            "list-users" => ("rows", self.rows("listUser", "users", json!({})).await?),
            "list-routing-rules" => ("rows", self.rows("listRoutingRules", "rules", json!({})).await?),
            "create-user" => ("domains", self.domains(true).await?),
            "create-routing-rule" | "update-domain-settings" => ("domains", self.domains(false).await?),
            "get-ownership-code" => {
                let found = self.call("getOwnershipCode", json!({}), false).await?;
                if text(&found, "code").is_empty() {
                    return Err("Purelymail returned no ownership code".into());
                }
                ("code", vec![found["code"].clone()])
            }
            _ => return Ok(()),
        };
        screen[key] = json!(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "list-domains" => draw_domains(screen, view),
            "list-users" => draw_users(screen, view),
            "list-routing-rules" => draw_rules(screen, view),
            "get-ownership-code" => draw_records(screen, view),
            "modify-user" => draw_modify(screen, view),
            "done" => {
                let actions = vec![view.action("Back to the Form", "again", screen["again"].clone())];
                ("Done".into(), kit::page(&format!("# Done\n\n{}", ui::escape_markdown(text(screen, "said"))), actions))
            }
            _ if array(&screen["domains"]).is_empty() => {
                let actions = vec![refresh(view)];
                ("No Domains".into(), kit::page("# No domains\n\nAdd your own domain first, then press Refresh.", actions))
            }
            "create-user" => draw_new_user(screen, view),
            "create-routing-rule" => draw_new_rule(screen, view),
            _ => draw_settings(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "again" => Ok(After::Swap(self.home(data.as_str().unwrap_or_default()), String::new())),
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                Ok(After::Redraw)
            }
            "add-domain" => {
                let name = self.add_domain(kit::typed(payload, "domainName")).await?;
                Ok(After::Done(format!("Added {name}")))
            }
            "create-user" => {
                let body = new_user(payload)?;
                let user = format!("{}@{}", text(&body, "userName"), text(&body, "domainName"));
                self.change("createUser", body).await?;
                Ok(done(screen, format!("Created {user}")))
            }
            "create-rule" => {
                let body = new_rule(rule_kind(screen), payload)?;
                let (what, _) = pattern(&body);
                self.change("createRoutingRule", body).await?;
                Ok(done(screen, format!("Created the rule for {what}")))
            }
            "save-settings" => {
                let name = data.as_str().unwrap_or_default();
                let on = |id: &str| payload["formValues"][format!("{id}:{name}")] == true;
                let body = json!({
                    "name": name, "allowAccountReset": on("allowAccountReset"),
                    "symbolicSubaddressing": on("symbolicSubaddressing"), "recheckDns": on("recheckDns"),
                });
                self.change("updateDomainSettings", body).await?;
                Ok(done(screen, format!("Saved the settings of {name}")))
            }
            "modify-user" => {
                let user = data.as_str().unwrap_or_default();
                let body = user_changes(user, payload)?;
                let detail = "Programs that sign in with the old name or password stop working after a change of either.";
                if !confirm(ctx, &format!("Change {user}?"), detail, "Change").await? {
                    return Ok(After::Redraw);
                }
                self.change("modifyUser", body).await?;
                Ok(After::Done(format!("Changed {user}")))
            }
            "delete" => {
                let (endpoint, detail) = match text(&data, "what") {
                    "domain" => ("deleteDomain", "Mail for this domain is no longer accepted. This cannot be undone."),
                    "user" => ("deleteUser", "All mail and other data of this user is deleted. This cannot be undone."),
                    _ => ("deleteRoutingRule", "Mail is no longer routed by this rule. This cannot be undone."),
                };
                let name = text(&data, "name");
                if !confirm(ctx, &format!("Delete {name}?"), detail, "Delete").await? {
                    return Ok(After::Redraw);
                }
                self.change(endpoint, data["body"].clone()).await?;
                Ok(After::Changed(format!("Deleted {name}")))
            }
            _ => Ok(After::Redraw),
        }
    }
}

impl Purelymail {
    async fn add_domain(&self, raw: &str) -> Result<String, Fault> {
        let name = raw.trim().to_lowercase();
        if !is_domain(&name) {
            return Err("Enter a domain such as example.com".into());
        }
        let added = self.change("addDomain", json!({"domainName": name})).await;
        added.map_err(|mut fault| {
            // Mostly the DNS records are not there yet.
            if fault.message.starts_with("Purelymail says") && !fault.settings {
                let said = fault.message.trim_end_matches('.');
                fault.message = format!("{said}. Get Ownership Code lists the DNS records a domain needs.");
            }
            fault
        })?;
        Ok(name)
    }

    /// The commands without a view.
    async fn quick(&self, ctx: &ExtensionContext, command: &str, arguments: &Value) -> Result<String, Fault> {
        let given = |name: &str| text(arguments, name).trim();
        match command {
            "add-domain" => Ok(format!("Added {}", self.add_domain(given("domainName")).await?)),
            "check-account-credit" => {
                let found = self.call("checkAccountCredit", json!({}), false).await?;
                let credit = money(&found["credit"]).ok_or("Purelymail did not return the credit")?;
                Ok(format!("Account credit: {credit}"))
            }
            "create-app-password" => {
                let (user, name) = (given("userHandle"), given("name"));
                if user.is_empty() || name.is_empty() {
                    return Err("Enter the user and a name for the app password".into());
                }
                let made = self.change("createAppPassword", json!({"userHandle": user, "name": name})).await?;
                let password = text(&made, "appPassword");
                if password.is_empty() {
                    return Err("Purelymail returned no app password".into());
                }
                let copied = ui::copy_text(ctx, password, "").await;
                copied.map_err(|_| "The app password was created, but it could not be copied. Delete it on the Purelymail website and create another.")?;
                Ok("The app password is on your clipboard. It cannot be shown again.".into())
            }
            _ => {
                let (user, password) = (given("userName"), given("appPassword"));
                if user.is_empty() || password.is_empty() {
                    return Err("Enter the user and the app password to delete".into());
                }
                let detail = "Programs that sign in with it stop working. This cannot be undone.";
                if !confirm(ctx, &format!("Delete an app password of {user}?"), detail, "Delete").await? {
                    return Ok("Nothing was deleted".into());
                }
                self.change("deleteAppPassword", json!({"userName": user, "appPassword": password})).await?;
                Ok("App password deleted".into())
            }
        }
    }
}

/// A dropdown that filters the list by a domain or a group.
fn filter(view: &mut View, screen: &Value, fixed: &[(&str, &str)], more: BTreeSet<String>) -> Value {
    let options: Vec<(&str, &str)> = fixed.iter().copied().chain(more.iter().take(500).map(|m| (m.as_str(), m.as_str()))).collect();
    kit::choice(view, "Filter", "filter", text(screen, "filter"), false, &options)
}

fn remove(view: &mut View, title: &str, what: &str, name: &str, body: Value) -> String {
    danger(view, title, "delete", json!({"what": what, "name": name, "body": body}))
}

fn draw_domains(screen: &Value, view: &mut View) -> (String, Value) {
    let (all, chosen, details) = (array(&screen["rows"]), text(screen, "filter"), screen["details"] == true);
    let ending = |d: &Value| text(d, "name").rsplit_once('.').map(|(_, e)| format!(".{e}"));
    let kept = all.iter().filter(|d| match chosen {
        "all" => true,
        "shared" => d["isShared"] == true,
        "custom" => d["isShared"] != true,
        end => ending(d).as_deref() == Some(end),
    });
    let (rows, more) = kit::matching(screen, kept.collect(), |d| text(d, "name").to_owned());
    let again = refresh(view);
    let add = view.action("Add Domain", "push", json!({"kind": "add-domain", "pushed": true, "domains": [true]}));
    let toggle = view.action("Toggle Details", "details", Value::Null);
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|domain| {
            let (name, shared) = (text(domain, "name"), domain["isShared"] == true);
            let mut actions = vec![copy(view, "Copy Domain", name, "Domain copied"), toggle.clone(), add.clone()];
            if !shared {
                actions.push(view.action("Update Settings", "push", json!({"kind": "update-domain-settings", "pushed": true, "domain": name})));
                actions.push(remove(view, "Delete Domain", "domain", name, json!({"name": name})));
            }
            actions.push(again.clone());
            let checks = [("MX", "passesMx"), ("SPF", "passesSpf"), ("DKIM", "passesDkim"), ("DMARC", "passesDmarc")];
            let passes = |key: &str| domain["dnsSummary"][key] == true;
            let group = if shared { "Shared" } else { "" };
            if !details {
                let mut accessories = vec![tag(group, "blue")];
                accessories.extend(checks.iter().map(|(title, key)| light(title, passes(key))));
                return kit::row(name, name, "", accessories, actions);
            }
            let mut item = kit::row(name, name, "", vec![], actions);
            let word = |on: bool| if on { "Yes" } else { "No" }.to_owned();
            let mut labels = vec![
                ("Shared", word(shared)),
                ("Account reset", word(domain["allowAccountReset"] == true)),
                ("Symbolic subaddressing", word(domain["symbolicSubaddressing"] == true)),
            ];
            labels.extend(checks.iter().map(|(title, key)| (*title, if passes(key) { "Passes" } else { "Fails" }.to_owned())));
            kit::aside(&mut item, "", &labels);
            item
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Domains Found", "Change the filter or add a domain.", &[add, again]));
    }
    let mut props = kit::searched("Search domains", more);
    props["isShowingDetail"] = json!(details);
    let fixed = [("all", "All Domains"), ("shared", "Shared"), ("custom", "Your Own")];
    props["searchBarAccessory"] = filter(view, screen, &fixed, all.iter().filter_map(ending).collect());
    ("Domains".into(), kit::list(children, props))
}

fn draw_users(screen: &Value, view: &mut View) -> (String, Value) {
    let (all, chosen) = (array(&screen["rows"]), text(screen, "filter"));
    let name = |user: &Value| user.as_str().or(user["userName"].as_str()).unwrap_or_default().to_owned();
    let kept: Vec<&Value> = all.iter().filter(|u| chosen == "all" || domain_of(&name(u)) == chosen).collect();
    let everyone = kept.iter().map(|u| name(u)).collect::<Vec<_>>().join(",");
    let total = kept.len();
    let (rows, more) = kit::matching(screen, kept, name);
    let again = refresh(view);
    let add = view.action("Create User", "push", json!({"kind": "create-user", "pushed": true}));
    let copy_all = copy(view, "Copy All Users", &everyone, "Users copied");
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let user = name(row);
            let actions = vec![
                copy(view, "Copy User", &user, "User copied"),
                view.action("Modify User", "push", json!({"kind": "modify-user", "pushed": true, "user": user})),
                copy_all.clone(),
                add.clone(),
                remove(view, "Delete User", "user", &user, json!({"userName": user})),
                again.clone(),
            ];
            kit::row(&user, &user, "", vec![], actions)
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Users Found", "Change the filter or create a user.", &[add, again]));
    }
    let mut props = kit::searched("Search users", more);
    let domains = all.iter().map(|u| domain_of(&name(u)).to_owned()).filter(|d| !d.is_empty()).collect();
    props["searchBarAccessory"] = filter(view, screen, &[("all", "All Domains")], domains);
    (plural(total, "user"), kit::list(children, props))
}

fn draw_rules(screen: &Value, view: &mut View) -> (String, Value) {
    let (all, chosen, details) = (array(&screen["rows"]), text(screen, "filter"), screen["details"] == true);
    let targets = |rule: &Value| array(&rule["targetAddresses"]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
    let kept: Vec<&Value> = all.iter().filter(|r| chosen == "all" || text(r, "domainName") == chosen).collect();
    let total = kept.len();
    let (rows, more) = kit::matching(screen, kept, |r| format!("{} {} {}", pattern(r).0, targets(r), kit::id(&r["id"])));
    let again = refresh(view);
    let add = view.action("Create Rule", "push", json!({"kind": "create-routing-rule", "pushed": true}));
    let toggle = view.action("Toggle Details", "details", Value::Null);
    let mut children: Vec<Value> = rows
        .into_iter()
        .map(|rule| {
            let (id, (what, kind), to) = (kit::id(&rule["id"]), pattern(rule), targets(rule));
            let actions = vec![
                toggle.clone(),
                copy(view, "Copy Target Addresses", &to, "Addresses copied"),
                add.clone(),
                remove(view, "Delete Rule", "rule", &format!("the rule for {what}"), json!({"routingRuleId": rule["id"]})),
                again.clone(),
            ];
            if !details {
                return kit::row(&id, &what, &format!("→ {to}"), vec![tag(kind, "blue"), note(format!("#{id}"))], actions);
            }
            let mut item = kit::row(&id, &what, "", vec![], actions);
            let labels = [("ID", id), ("Domain", text(rule, "domainName").to_owned()), ("Matches", what), ("Kind", kind.to_owned()), ("Goes to", to)];
            kit::aside(&mut item, "", &labels);
            item
        })
        .collect();
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No Routing Rules Found", "Change the filter or create a rule.", &[add, again]));
    }
    let mut props = kit::searched("Search rules", more);
    props["isShowingDetail"] = json!(details);
    let domains = all.iter().map(|r| text(r, "domainName").to_owned()).filter(|d| !d.is_empty()).collect();
    props["searchBarAccessory"] = filter(view, screen, &[("all", "All Domains")], domains);
    (plural(total, "routing rule"), kit::list(children, props))
}

fn draw_records(screen: &Value, view: &mut View) -> (String, Value) {
    let code = screen["code"][0].as_str().unwrap_or_default();
    let required = REQUIRED.into_iter().chain([("TXT", "", code)]);
    let records: Vec<(&str, &str, &str, bool)> = required.map(|r| (r.0, r.1, r.2, true)).chain(OPTIONAL.map(|r| (r.0, r.1, r.2, false))).collect();
    let everything: Vec<Value> = records.iter().map(|r| json!({"type": r.0, "host": r.1, "value": r.2, "required": r.3})).collect();
    let all = copy(view, "Copy All Records as JSON", &serde_json::to_string_pretty(&everything).unwrap_or_default(), "Records copied");
    let again = refresh(view);
    let (mut needed, mut useful) = (vec![], vec![]);
    for (index, (kind, host, value, must)) in records.into_iter().enumerate() {
        let actions = vec![
            copy(view, "Copy Value", value, "Value copied"),
            copy(view, "Copy Host", host, "Host copied"),
            copy(view, "Copy Type", kind, "Type copied"),
            all.clone(),
            again.clone(),
        ];
        let accessories = vec![note(if value == code { "Proves that the domain is yours" } else { "" }), tag(kind, "blue")];
        let row = kit::row(&format!("record-{index}"), value, if host.is_empty() { "@" } else { host }, accessories, actions);
        if must { needed.push(row) } else { useful.push(row) }
    }
    let sections = vec![ui::section("Required", needed), ui::section("Recommended", useful)];
    ("DNS Records for Your Domain".into(), kit::list(sections, json!({"searchBarPlaceholder": "Filter records"})))
}

fn names(screen: &Value) -> Vec<Value> {
    array(&screen["domains"]).iter().map(|d| json!([d["name"], d["name"]])).collect()
}

fn check(id: &str, title: &str, label: &str, on: bool) -> Value {
    kit::field("Checkbox", id, title, json!({"label": label, "defaultValue": on}))
}

fn draw_settings(screen: &Value, view: &mut View) -> (String, Value) {
    if screen["kind"] == "add-domain" {
        let actions = vec![view.submit("Add Domain", "add-domain", Value::Null)];
        let field = kit::field("TextField", "domainName", "Domain", json!({"placeholder": "example.com", "required": true}));
        return ("Add Domain".into(), kit::form("Add Domain", vec![field], actions));
    }
    let domains = array(&screen["domains"]);
    let domain = domains.iter().find(|d| d["name"] == screen["domain"]).or(domains.first()).unwrap_or(&Value::Null);
    let name = text(domain, "name");
    let actions = vec![view.submit("Save Settings", "save-settings", name)];
    let on = |id: &str| domain[id] == true;
    let fields = vec![
        kit::switch(view, "domain", "Domain", name, json!(names(screen))),
        check(&format!("allowAccountReset:{name}"), "Account Reset", "Allow a reset through this domain's DNS", on("allowAccountReset")),
        check(&format!("symbolicSubaddressing:{name}"), "Subaddressing", "Allow symbols such as + in addresses", on("symbolicSubaddressing")),
        check(&format!("recheckDns:{name}"), "DNS", "Check the DNS records again now", false),
    ];
    ("Update Domain Settings".into(), kit::form("Update Domain Settings", fields, actions))
}

fn optional(id: &str, title: &str) -> Value {
    kit::field("TextField", id, title, json!({"placeholder": "Optional"}))
}

fn draw_new_user(screen: &Value, view: &mut View) -> (String, Value) {
    let actions = vec![view.submit("Create User", "create-user", Value::Null)];
    let fields = vec![
        kit::field("TextField", "userName", "Username", json!({"placeholder": "The part before the @", "required": true})),
        kit::field("Dropdown", "domainName", "Domain", json!({"options": names(screen)})),
        kit::field("PasswordField", "password", "Password", json!({"required": true})),
        kit::field("PasswordField", "confirmPassword", "Repeat Password", json!({"required": true})),
        optional("recoveryEmail", "Recovery Email"),
        optional("recoveryEmailDescription", "Note on the Email"),
        optional("recoveryPhone", "Recovery Phone"),
        optional("recoveryPhoneDescription", "Note on the Phone"),
        check("enablePasswordReset", "Password Reset", "Allow a reset with a recovery method", true),
        check("enableSearchIndexing", "Search", "Index mail for search", true),
        check("sendWelcomeEmail", "Welcome", "Send a welcome email", true),
    ];
    ("Create User".into(), kit::form("Create User", fields, actions))
}

fn draw_modify(screen: &Value, view: &mut View) -> (String, Value) {
    let user = text(screen, "user");
    let actions = vec![view.submit("Save Changes", "modify-user", user)];
    let choice = |id: &str, title: &str| {
        let options = [["keep", "Leave unchanged"], ["on", "On"], ["off", "Off"]];
        kit::field("Dropdown", id, title, json!({"defaultValue": "keep", "options": options}))
    };
    let fields = vec![
        kit::describe("User", user),
        kit::field("TextField", "newUserName", "New Username", json!({"placeholder": "Full address, or empty to keep it"})),
        kit::field("PasswordField", "newPassword", "New Password", json!({"placeholder": "Empty to keep it"})),
        choice("enableSearchIndexing", "Search Indexing"),
        choice("enablePasswordReset", "Password Reset"),
        choice("requireTwoFactorAuthentication", "Require 2FA"),
    ];
    ("Modify User".into(), kit::form("Modify User", fields, actions))
}

fn rule_kind(screen: &Value) -> &'static str {
    RULES.iter().find(|r| screen["type"] == r.0).map_or("any", |r| r.0)
}

fn draw_new_rule(screen: &Value, view: &mut View) -> (String, Value) {
    let kind = rule_kind(screen);
    let actions = vec![view.submit("Create Routing Rule", "create-rule", Value::Null)];
    let mut fields = vec![
        kit::field("Dropdown", "domainName", "Domain", json!({"options": names(screen)})),
        kit::switch(view, "type", "Applies To", kind, json!(RULES)),
    ];
    if matches!(kind, "prefix" | "exact") {
        fields.push(kit::field("TextField", "matchUser", "Match", json!({"placeholder": "The part before the @", "required": true})));
    }
    fields.push(kit::field("TextArea", "targetAddresses", "Send To", json!({"placeholder": "Full addresses, separated by commas", "required": true})));
    ("Create Routing Rule".into(), kit::form("Create Routing Rule", fields, actions))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Purelymail { token: kit::key(payload, "api_token", NO_KEY) };
    if !matches!(command, "add-domain" | "check-account-credit" | "create-app-password" | "delete-app-password") {
        return kit::serve(&app, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    app.quick(ctx, command, &payload["argumentValues"]).await.map(|said| sdk::no_view(&said)).map_err(|fault| fault.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(values: Value) -> Value {
        json!({"formValues": values})
    }

    #[test]
    fn answers_are_unwrapped() {
        assert_eq!(unwrap(json!({"type": "success", "result": {"a": 1}})), Ok(json!({"a": 1})));
        assert_eq!(unwrap(json!({"type": "error", "code": "x", "message": "Нет"})).unwrap_err().message, "Purelymail says: Нет");
        assert!(unwrap(json!({"type": "error", "code": "invalidToken", "message": "Bad"})).unwrap_err().settings);
        assert!(unwrap(json!([])).is_err());
    }

    #[test]
    fn domains_are_checked() {
        for good in ["example.com", "a-b.co.uk", "x1.example", "xn--e1afmkfd.xn--p1ai"] {
            assert!(is_domain(good), "{good}");
        }
        for bad in ["", "example", "-a.com", "a..com", "a.c", "a.1", "a b.com", "почта.рф", "https://a.com"] {
            assert!(!is_domain(bad), "{bad}");
        }
    }

    #[test]
    fn rules_keep_their_meaning_both_ways() {
        for (kind, prefix, catchall, user, shown) in [
            ("any", true, false, "", "*@a.co"),
            ("catchall", true, true, "", "*@a.co"),
            ("prefix", true, false, "hi", "hi*@a.co"),
            ("exact", false, false, "hi", "hi@a.co"),
        ] {
            let rule = new_rule(kind, &form(json!({"domainName": "a.co", "matchUser": "hi", "targetAddresses": "x@y.co, z@y.co"}))).unwrap();
            let expected = json!({"domainName": "a.co", "prefix": prefix, "catchall": catchall, "matchUser": user, "targetAddresses": ["x@y.co", "z@y.co"]});
            assert_eq!((rule.clone(), pattern(&rule).0.as_str()), (expected, shown), "{kind}");
        }
        for bad in [json!({"domainName": "a.co", "matchUser": "", "targetAddresses": "x@y.co"}), json!({"domainName": "a.co", "matchUser": "a", "targetAddresses": "x"}), json!({"domainName": "a.co", "matchUser": "a"})] {
            assert!(new_rule("exact", &form(bad)).is_err());
        }
    }

    #[test]
    fn untouched_options_of_a_user_are_not_sent() {
        let made = user_changes("a@b.co", &form(json!({"newUserName": " ", "enablePasswordReset": "off", "enableSearchIndexing": "keep"})));
        assert_eq!(made, Ok(json!({"userName": "a@b.co", "enablePasswordReset": false})));
        assert!(user_changes("a@b.co", &form(json!({"enableSearchIndexing": "keep"}))).is_err());
        assert!(user_changes("a@b.co", &form(json!({"newUserName": "b"}))).is_err());
    }

    #[test]
    fn new_users_need_matching_passwords() {
        let made = new_user(&form(json!({"userName": "a", "domainName": "b.co", "password": " п ", "confirmPassword": " п ", "recoveryEmail": "", "sendWelcomeEmail": true})));
        assert_eq!(made, Ok(json!({"userName": "a", "domainName": "b.co", "password": " п ", "enablePasswordReset": false, "enableSearchIndexing": false, "sendWelcomeEmail": true})));
        assert!(new_user(&form(json!({"userName": "a", "domainName": "b.co", "password": "1", "confirmPassword": "2"}))).is_err());
        assert!(new_user(&form(json!({"userName": "a@b.co", "domainName": "b.co", "password": "1", "confirmPassword": "1"}))).is_err());
    }

    #[test]
    fn credit_is_shown_as_money() {
        assert_eq!(money(&json!("9.8765")).as_deref(), Some("$9.88"));
        assert_eq!(money(&json!(-1.5)).as_deref(), Some("-$1.50"));
        assert_eq!(money(&json!("NaN")), None);
        assert_eq!(money(&Value::Null), None);
    }
}
