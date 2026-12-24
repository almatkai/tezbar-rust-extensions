//! Porkbun: domain prices, DNS records, name servers, URL forwarding and certificates.
use crate::kit::{self, array, aside, copy, danger, icon, note, refresh, show, tag, text, words, After, Api, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{web, web::Body};

const KEYS: (&str, &str) = ("Get API Keys", "https://porkbun.com/account/api");
const MINIMUM_TTL: u32 = 600;
/// Type, what it is for, and whether its records have a priority.
const TYPES: [(&str, &str, bool); 10] = [
    ("A", "IPv4 address", false),
    ("AAAA", "IPv6 address", false),
    ("CNAME", "another name", false),
    ("ALIAS", "another name, for the domain itself", false),
    ("MX", "mail server", true),
    ("TXT", "text", false),
    ("NS", "name server", false),
    ("SRV", "service", true),
    ("TLSA", "certificate of a service", false),
    ("CAA", "who may issue certificates", false),
];
const REDIRECTS: [(&str, &str); 3] = [
    ("temporary", "Temporary: browsers ask again each time"),
    ("permanent", "Permanent: browsers remember it"),
    ("masked", "Masked: the page appears in a frame"),
];
/// Porkbun sends this many domains at a time.
const CHUNK: usize = 1000;

struct Porkbun {
    command: String,
    preferences: Value,
}

fn known_type(raw: &str) -> &'static str {
    TYPES.iter().find(|(kind, ..)| *kind == raw).map_or("A", |(kind, ..)| kind)
}

fn has_priority(kind: &str) -> bool {
    TYPES.iter().any(|(known, _, priority)| *known == kind && *priority)
}

/// The part of a host name before the domain. `@` and the domain itself are nothing.
fn subdomain(host: &str, domain: &str) -> String {
    let host = host.trim().trim_end_matches('.').to_lowercase();
    if host == "@" || host == domain {
        return String::new();
    }
    host.strip_suffix(domain).and_then(|rest| rest.strip_suffix('.')).map_or(host.clone(), str::to_owned)
}

/// The end of a path that names records by type and host.
fn by_name(domain: &str, kind: &str, host: &str) -> Result<String, Fault> {
    let sub = subdomain(host, domain);
    let tail = if sub.is_empty() { String::new() } else { format!("/{}", kit::part(&sub)?) };
    Ok(format!("{}/{}{tail}", kit::part(domain)?, known_type(kind)))
}

/// The domain a form is about: from the form itself, or from the screen it belongs to.
fn domain_of(screen: &Value, form: &Value) -> Result<String, (&'static str, String)> {
    let raw = [text(screen, "domain"), text(form, "domain")].into_iter().map(str::trim).find(|d| !d.is_empty()).unwrap_or_default();
    let domain = raw.trim_end_matches('.').to_lowercase();
    let whole = domain.contains('.') && !domain.starts_with('.') && !domain.contains(|c: char| c.is_whitespace() || matches!(c, '/' | ':' | '@'));
    if whole { Ok(domain) } else { Err(("domain", "Enter a domain such as example.com".into())) }
}

fn number_of(form: &Value) -> Result<String, (&'static str, String)> {
    let id = text(form, "id").trim();
    let good = !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit());
    if good { Ok(id.to_owned()) } else { Err(("id", "Enter the number of the record".into())) }
}

/// What a record holds: content, time to live and priority.
fn record(form: &Value, kind: &str) -> Result<Value, Vec<(&'static str, String)>> {
    let mut errors = vec![];
    let content = text(form, "content").trim();
    if content.is_empty() {
        errors.push(("content", "Enter the content of the record".to_owned()));
    }
    let ttl = text(form, "ttl").trim();
    if !ttl.parse::<u32>().is_ok_and(|t| t >= MINIMUM_TTL) {
        errors.push(("ttl", format!("Enter a whole number from {MINIMUM_TTL}")));
    }
    let mut out = json!({"content": content, "ttl": ttl});
    let priority = text(form, "prio").trim();
    if has_priority(kind) && !priority.is_empty() {
        if priority.parse::<u16>().is_err() {
            errors.push(("prio", "Enter a whole number from 0 to 65535".into()));
        }
        out["prio"] = json!(priority);
    }
    if errors.is_empty() { Ok(out) } else { Err(errors) }
}

fn dollars(value: &Value) -> String {
    let amount = value.as_f64().or_else(|| value.as_str()?.replace(',', "").parse().ok());
    amount.map_or_else(String::new, |n| format!("${n:.2}"))
}

/// `"1"` and `1` mean yes.
fn on(value: &Value) -> bool {
    value == "1" || value == 1 || value == true
}

impl Porkbun {
    fn keys(&self) -> Result<(String, String), Fault> {
        let key = |name, label| kit::setting(&self.preferences, name, label, Some(KEYS));
        Ok((key("api_key", "Porkbun API key")?, key("secret_api_key", "Porkbun secret API key")?))
    }

    fn api(&self) -> Api {
        let host = if kit::ticked(&self.preferences, "force_ipv4") { "api-ipv4" } else { "api" };
        Api::new(format!("https://{host}.porkbun.com/api/json/v3"))
    }

    /// The keys travel in the body of each request.
    fn signed(&self, body: Value) -> Result<(Api, Value), Fault> {
        let (key, secret) = self.keys()?;
        let mut body = if body.is_object() { body } else { json!({}) };
        (body["apikey"], body["secretapikey"]) = (json!(key), json!(secret));
        Ok((self.api().hiding(&key).hiding(&secret), body))
    }

    /// A refusal may come with any HTTP status.
    fn answer(api: &Api, reply: web::Reply) -> Result<Value, Fault> {
        let body = reply.json().unwrap_or_default();
        if reply.ok() && body["status"] == "SUCCESS" {
            return Ok(body);
        }
        let why = api.censored(&show(&body["message"]));
        if why.to_lowercase().contains("api key") {
            return Err(Fault::setup("Access Refused", why, Some(KEYS)));
        }
        if reply.ok() {
            let why = if why.is_empty() { "Porkbun sent an answer that makes no sense.".into() } else { why };
            return Err(Fault::titled("Porkbun Refused", why));
        }
        Err(api.accepted(reply).err().unwrap_or_else(|| why.into()))
    }

    /// A request that only reads. It is a POST all the same.
    async fn read(&self, path: &str, body: Value) -> Result<Value, Fault> {
        let (api, body) = self.signed(body)?;
        let reply = kit::read(|| api.request(Method::POST, path).body(Body::Json(body.clone()))).await?;
        Self::answer(&api, reply)
    }

    async fn change(&self, path: &str, body: Value) -> Result<Value, Fault> {
        let (api, body) = self.signed(body)?;
        Self::answer(&api, api.send_once(Method::POST, path, Body::Json(body)).await?)
    }

    async fn domains(&self) -> Result<(Vec<Value>, bool), Fault> {
        let mut rows = vec![];
        for _ in 0..5 {
            let body = self.read("/domain/listAll", json!({"start": rows.len().to_string(), "includeLabels": "yes"})).await?;
            let part = array(&body["domains"]);
            rows.extend(part.iter().cloned());
            if part.len() < CHUNK {
                return Ok((rows, false));
            }
        }
        Ok((rows, true))
    }

    fn draw_prices(screen: &Value, view: &mut View) -> Page {
        let (again, filter) = (refresh(view), text(screen, "filter"));
        let wanted = |row: &&Value| match filter {
            "has_coupons" => row["coupons"] != json!([]),
            "no_coupons" => row["coupons"] == json!([]),
            _ => true,
        };
        let all = array(&screen["rows"]);
        let window = kit::window(screen, all.iter().filter(wanted), |r| format!(".{}", text(r, "tld")));
        let mut rows = vec![];
        for row in &window.rows {
            let tld = text(row, "tld");
            let coupons = array(&row["coupons"]);
            let mut actions = vec![view.action("Open at Porkbun", "open", format!("https://porkbun.com/tld/{}", enc(tld)))];
            for coupon in coupons {
                let code = text(coupon, "code");
                actions.push(copy(view, &format!("Copy Coupon {code}"), code, "Coupon copied"));
            }
            actions.push(again.clone());
            let accessories = vec![if coupons.is_empty() { Value::Null } else { tag("Coupon", "green") }, note(dollars(&row["registration"]))];
            let title = format!(".{tld}");
            let mut item = Row { id: tld, title: &title, icon: icon("globe", "blue"), accessories, actions, ..Row::default() }.build();
            let mut about = String::new();
            for coupon in coupons {
                let first = if coupon["first_year_only"] == "yes" { ", first year only" } else { "" };
                let amount = if coupon["type"] == "percent" { format!("{} %", show(&coupon["amount"])) } else { dollars(&coupon["amount"]) };
                let line = format!("{}: {amount} off with {}, {} per customer{first}", words(text(coupon, "for")), text(coupon, "code"), show(&coupon["max_per_user"]));
                about.push_str(&format!("- {}\n", tezbar_port_kit::ui::escape_markdown(&line)));
            }
            aside(
                &mut item,
                &about,
                &[
                    ("Registration", dollars(&row["registration"])),
                    ("Renewal", dollars(&row["renewal"])),
                    ("Transfer", dollars(&row["transfer"])),
                    ("Special Type", show(&row["special"])),
                ],
            );
            rows.push(item);
        }
        let any = !rows.is_empty();
        if !any {
            rows.push(window.nothing("No Prices", "No ending fits this filter.", &[again]));
        }
        let options = [("", "All Endings"), ("has_coupons", "With Coupons"), ("no_coupons", "Without Coupons")];
        let dropdown = kit::choice(view, "Filter", "filter", filter, "set", &options);
        Page::new("Domain Prices", window.list("Search endings, such as com", rows, json!({"isShowingDetail": any, "searchBarAccessory": dropdown})))
    }

    fn draw_domains(screen: &Value, view: &mut View) -> Page {
        let (again, filter) = (refresh(view), text(screen, "filter"));
        let all = array(&screen["rows"]);
        let wanted = |row: &&Value| match filter.split_once(':') {
            Some(("status", "active")) => row["status"] == "ACTIVE",
            Some(("status", _)) => row["status"] != "ACTIVE",
            Some((_, tld)) => row["tld"] == *tld,
            None => true,
        };
        let window = kit::window(screen, all.iter().filter(wanted), |d| {
            let labels = array(&d["labels"]).iter().map(|l| text(l, "title")).collect::<Vec<_>>().join(" ");
            format!("{} {labels}", text(d, "domain"))
        });
        let mut rows = vec![];
        for row in &window.rows {
            let domain = text(row, "domain");
            let below = |screen: &str| json!({"name": screen, "domain": domain});
            let actions = vec![
                view.action("Show DNS Records", "push", json!({"name": "records", "domain": domain, "path": format!("retrieve/{}", enc(domain))})),
                view.action("Create DNS Record", "push", below("create-dns-record")),
                view.action("Show Name Servers", "push", below("servers")),
                view.action("Show URL Forwarding", "push", below("forwards")),
                view.action("Show SSL Bundle", "push", below("retrieve-ssl-bundle")),
                view.action("Edit DNS Record", "push", below("edit-dns-record")),
                view.action("Delete DNS Record", "push", below("delete-dns-record")),
                view.action("Open Website", "open", format!("https://{domain}")),
                copy(view, "Copy Domain", domain, "Domain copied"),
                again.clone(),
            ];
            let active = row["status"] == "ACTIVE";
            let status = if row["status"].is_null() { "No status".into() } else { words(&text(row, "status").to_lowercase()) };
            let accessories = vec![tag(status.clone(), if active { "green" } else { "yellow" })];
            let mut item = Row { id: domain, title: domain, icon: icon("globe", "blue"), accessories, actions, ..Row::default() }.build();
            let yes = |field: &str| if on(&row[field]) { "Yes" } else { "No" }.to_owned();
            aside(
                &mut item,
                "",
                &[
                    ("Status", status),
                    ("Ending", show(&row["tld"])),
                    ("Registered", show(&row["createDate"])),
                    ("Expires", show(&row["expireDate"])),
                    ("Renews by Itself", yes("autoRenew")),
                    ("Transfer Lock", yes("securityLock")),
                    ("WHOIS Privacy", yes("whoisPrivacy")),
                    ("Registered Elsewhere", yes("notLocal")),
                    ("Labels", array(&row["labels"]).iter().map(|l| show(&l["title"])).collect::<Vec<_>>().join(", ")),
                ],
            );
            rows.push(item);
        }
        let any = !rows.is_empty();
        if !any {
            rows.push(window.nothing("No Domains", "Domains of your Porkbun account appear here.", &[again]));
        }
        let mut endings: Vec<&str> = all.iter().map(|d| text(d, "tld")).filter(|t| !t.is_empty()).collect();
        endings.sort_unstable();
        endings.dedup();
        let endings: Vec<(String, String)> = endings.into_iter().take(100).map(|t| (format!("tld:{t}"), format!("Ending .{t}"))).collect();
        let mut options = vec![("", "All Domains"), ("status:active", "Active"), ("status:other", "Not Active")];
        options.extend(endings.iter().map(|(value, title)| (value.as_str(), title.as_str())));
        let dropdown = kit::choice(view, "Filter", "filter", filter, "set", &options);
        Page::new("Domains", window.list("Search domains", rows, json!({"isShowingDetail": any, "searchBarAccessory": dropdown})))
    }

    fn draw_records(screen: &Value, view: &mut View) -> Page {
        let (again, domain) = (refresh(view), text(screen, "domain"));
        let add = view.action("Create DNS Record", "push", json!({"name": "create-dns-record", "domain": domain}));
        kit::key(view, "n");
        let window = kit::window(screen, array(&screen["rows"]), |r| {
            ["type", "name", "content", "notes", "id"].iter().map(|f| show(&r[*f])).collect::<Vec<_>>().join(" ")
        });
        let mut rows = vec![];
        for row in &window.rows {
            let (id, kind, name, content) = (kit::id(&row["id"]), text(row, "type"), text(row, "name"), text(row, "content"));
            let actions = vec![
                copy(view, "Copy Content", content, "Content copied"),
                copy(view, "Copy Host Name", name, "Host name copied"),
                view.action("Edit Record", "push", json!({"name": "edit-dns-record", "domain": domain, "record": row, "type": kind})),
                copy(view, "Copy Record ID", &id, "ID copied"),
                add.clone(),
                again.clone(),
                danger(view, "Delete Record", "delete-record", json!({"id": id, "what": format!("{kind} {name}")})),
            ];
            let mut item = Row { id: &id, title: name, icon: icon("list", "blue"), accessories: vec![tag(kind, "blue")], actions, ..Row::default() }.build();
            aside(
                &mut item,
                &kit::code(content, 10_000),
                &[
                    ("ID", id.clone()),
                    ("Type", kind.into()),
                    ("Time to Live", format!("{} s", show(&row["ttl"]))),
                    ("Priority", show(&row["prio"])),
                    ("Notes", show(&row["notes"])),
                ],
            );
            rows.push(item);
        }
        let any = !rows.is_empty();
        if !any {
            rows.push(window.nothing("No DNS Records", "No record was found.", &[add, again]));
        }
        let cloudflare = if screen["cloudflare"] == "enabled" { " (Cloudflare on)" } else { "" };
        Page::new(format!("{domain}{cloudflare}"), window.list("Search records", rows, json!({"isShowingDetail": any})))
    }

    /// The domain of a form: fixed, chosen from the account, or typed if there is nothing to choose.
    fn domain_field(screen: &Value) -> Value {
        let known: Vec<Value> = array(&screen["domains"]).iter().map(|d| json!([d, d])).collect();
        match text(screen, "domain") {
            "" if known.is_empty() => kit::field("TextField", "domain", "Domain", screen, json!(""), json!({"placeholder": "example.com", "required": true})),
            "" => kit::field("Dropdown", "domain", "Domain", screen, known[0][0].clone(), json!({"options": known, "required": true})),
            fixed => kit::describe("Domain", fixed),
        }
    }

    /// A dropdown that changes which other fields there are.
    fn switch(screen: &Value, view: &mut View, key: &str, title: &str, chosen: &str, options: Value) -> Value {
        let change = view.callback("set", json!({"key": key}));
        let mut field = kit::field("Dropdown", key, title, screen, json!(chosen), json!({"options": options, "actionId": change}));
        // The latest choice counts, not the one of a failed attempt before it.
        field["props"]["defaultValue"] = json!(chosen);
        field
    }

    fn type_field(screen: &Value, view: &mut View, kind: &str) -> Value {
        let types: Vec<Value> = TYPES.iter().map(|(kind, about, _)| json!([kind, format!("{kind}: {about}")])).collect();
        Self::switch(screen, view, "type", "Type", kind, json!(types))
    }

    fn name_field(screen: &Value, default: &str) -> Value {
        let info = "Leave out the domain. Nothing means the domain itself, and * means every name.";
        kit::field("TextField", "name", "Name", screen, json!(default), json!({"placeholder": "www", "info": info}))
    }

    fn content_fields(screen: &Value, kind: &str, was: &Value) -> Vec<Value> {
        let widget = if kind == "TXT" { "TextArea" } else { "TextField" };
        let ttl = Some(show(&was["ttl"])).filter(|t| !t.is_empty()).unwrap_or_else(|| MINIMUM_TTL.to_string());
        let mut fields = vec![
            kit::field(widget, "content", "Content", screen, json!(text(was, "content")), json!({"required": true})),
            kit::field("TextField", "ttl", "Time to Live (seconds)", screen, json!(ttl), json!({"required": true})),
        ];
        if has_priority(kind) {
            fields.push(kit::field("TextField", "prio", "Priority", screen, json!(show(&was["prio"])), json!({"placeholder": "10"})));
        }
        fields
    }

    fn draw_create(screen: &Value, view: &mut View) -> Page {
        let kind = known_type(text(screen, "type"));
        let mut fields = vec![Self::domain_field(screen), Self::type_field(screen, view, kind), Self::name_field(screen, "")];
        fields.extend(Self::content_fields(screen, kind, &Value::Null));
        let actions = vec![view.submit("Create DNS Record", "create", kind)];
        Page::new("Create DNS Record", kit::form(fields, actions))
    }

    /// Edit, delete and find: each names records by number, or by type and name.
    fn draw_lookup(screen: &Value, view: &mut View) -> Page {
        let (name, was) = (text(screen, "name"), &screen["record"]);
        let (title, verb) = match name {
            "edit-dns-record" => ("Edit DNS Record", "edit"),
            "delete-dns-record" => ("Delete DNS Record", "delete"),
            _ => ("Find DNS Records", "find"),
        };
        let kind = known_type(text(screen, "type"));
        let mut fields = vec![Self::domain_field(screen)];
        let mut by = text(screen, "by");
        if was.is_object() {
            by = "id";
            fields.push(kit::describe("Record", &format!("{} {}", kit::id(&was["id"]), text(was, "name"))));
        } else {
            let mut ways = vec![json!(["name", "Type and name"]), json!(["id", "Record ID"])];
            if verb == "find" {
                ways.insert(0, json!(["all", "All records"]));
            }
            if !ways.iter().any(|way| way[0] == *by) {
                by = if verb == "find" { "all" } else { "name" };
            }
            fields.push(Self::switch(screen, view, "by", "Find By", by, json!(ways)));
        }
        if by == "id" && !was.is_object() {
            fields.push(kit::field("TextField", "id", "Record ID", screen, json!(""), json!({"placeholder": "106926659", "required": true})));
        }
        if by == "name" || (by == "id" && verb == "edit") {
            fields.push(Self::type_field(screen, view, kind));
            let host = subdomain(text(was, "name"), text(screen, "domain"));
            fields.push(Self::name_field(screen, &host));
        }
        if verb == "edit" {
            fields.extend(Self::content_fields(screen, kind, was));
        }
        if by == "name" && verb != "find" {
            fields.push(kit::describe("", "This applies to every record with this type and name."));
        }
        let actions = vec![view.submit(title, verb, json!({"by": by, "type": kind}))];
        Page::new(title, kit::form(fields, actions))
    }

    fn draw_certificate(screen: &Value, view: &mut View) -> Page {
        let (domain, bundle) = (text(screen, "domain"), &screen["bundle"]);
        let mut actions = vec![];
        for (title, field) in [
            ("Copy Certificate Chain", "certificatechain"),
            ("Copy Private Key", "privatekey"),
            ("Copy Public Key", "publickey"),
            ("Copy Intermediate Certificate", "intermediatecertificate"),
        ] {
            let value = text(bundle, field);
            if !value.is_empty() {
                actions.push(copy(view, title, value, "Copied"));
            }
        }
        actions.push(refresh(view));
        let body = format!(
            "## Certificate Chain\n\n{}\n\n## Public Key\n\n{}\n\n## Private Key\n\nHidden. Use the action to copy it.",
            kit::code(text(bundle, "certificatechain"), 60_000),
            kit::code(text(bundle, "publickey"), 20_000),
        );
        Page::new(format!("SSL Bundle of {domain}"), kit::detail(&body, &[], actions))
    }

    fn draw_servers(screen: &Value, view: &mut View) -> Page {
        let (again, domain) = (refresh(view), text(screen, "domain"));
        let servers: Vec<&str> = array(&screen["rows"]).iter().filter_map(Value::as_str).collect();
        let all = copy(view, "Copy All", &servers.join("\n"), "Name servers copied");
        let change = view.action("Change Name Servers", "push", json!({"name": "server-form", "domain": domain, "servers": servers.join("\n")}));
        let mut rows = vec![];
        for (index, server) in servers.iter().enumerate() {
            let actions = vec![copy(view, "Copy Name Server", server, "Name server copied"), all.clone(), change.clone(), again.clone()];
            rows.push(Row { id: &index.to_string(), title: server, icon: icon("network", "blue"), actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(tezbar_port_kit::ui::empty("List.EmptyView", "No Name Servers", "Porkbun knows none for this domain.", &[change, again]));
        }
        Page::new(format!("Name Servers of {domain}"), kit::list(rows, json!({})))
    }

    fn draw_server_form(screen: &Value, view: &mut View) -> Page {
        let fields = vec![
            kit::describe("Domain", text(screen, "domain")),
            kit::field("TextArea", "ns", "Name Servers", screen, screen["servers"].clone(), json!({"placeholder": "One on each line", "required": true})),
            kit::describe("", "The records of the domain stop working unless the new name servers have them too."),
        ];
        let actions = vec![view.submit("Change Name Servers", "save-servers", Value::Null)];
        Page::new("Change Name Servers", kit::form(fields, actions))
    }

    fn draw_forwards(screen: &Value, view: &mut View) -> Page {
        let (again, domain) = (refresh(view), text(screen, "domain"));
        let add = view.action("Add URL Forwarding", "push", json!({"name": "forward-form", "domain": domain}));
        kit::key(view, "n");
        let window = kit::window(screen, array(&screen["rows"]), |f| format!("{} {}", text(f, "subdomain"), text(f, "location")));
        let mut rows = vec![];
        for forward in &window.rows {
            let (id, sub, location) = (kit::id(&forward["id"]), text(forward, "subdomain"), text(forward, "location"));
            let host = if sub.is_empty() { domain.to_owned() } else { format!("{sub}.{domain}") };
            let actions = vec![
                view.action("Open Target", "open", location),
                copy(view, "Copy Target", location, "Address copied"),
                add.clone(),
                again.clone(),
                danger(view, "Delete URL Forwarding", "delete-forward", json!({"id": id, "host": host})),
            ];
            let mut accessories = vec![tag(words(text(forward, "type")), "blue")];
            for (field, label) in [("wildcard", "All Subdomains"), ("includePath", "Keeps Path")] {
                if forward[field] == "yes" {
                    accessories.insert(0, note(label));
                }
            }
            rows.push(Row { id: &id, title: &host, subtitle: location, icon: icon("arrow-right", "blue"), accessories, actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No URL Forwarding", "This domain forwards nothing.", &[add, again]));
        }
        Page::new(format!("URL Forwarding of {domain}"), window.list("Search", rows, json!({})))
    }

    fn draw_forward_form(screen: &Value, view: &mut View) -> Page {
        let kinds: Vec<Value> = REDIRECTS.iter().map(|(value, title)| json!([value, title])).collect();
        let fields = vec![
            kit::describe("Domain", text(screen, "domain")),
            kit::field("TextField", "subdomain", "Name", screen, json!(""), json!({"placeholder": "www, or nothing for the domain itself"})),
            kit::field("TextField", "location", "Forward To", screen, json!(""), json!({"placeholder": "https://example.com", "required": true})),
            kit::field("Dropdown", "type", "Redirect", screen, json!("temporary"), json!({"options": kinds})),
            kit::field("Checkbox", "wildcard", "", screen, json!(false), json!({"label": "Forward every name below it too"})),
            kit::field("Checkbox", "includePath", "", screen, json!(false), json!({"label": "Keep the path of the address"})),
        ];
        let actions = vec![view.submit("Add URL Forwarding", "add-forward", Value::Null)];
        Page::new("Add URL Forwarding", kit::form(fields, actions))
    }

    /// The path that a filled-in lookup form means, and what it is about.
    fn target(screen: &Value, form: &Value, data: &Value, verbs: (&str, &str)) -> Result<(String, String), Vec<(&'static str, String)>> {
        let domain = domain_of(screen, form).map_err(|e| vec![e])?;
        let whole = |fault: Fault| vec![("name", fault.message)];
        match text(data, "by") {
            "id" => {
                let was = kit::id(&screen["record"]["id"]);
                let id = if was.is_empty() { number_of(form).map_err(|e| vec![e])? } else { was };
                let what = format!("record {id} of {domain}");
                Ok((format!("/dns/{}/{}/{}", verbs.0, enc(&domain), enc(&id)), what))
            }
            "name" => {
                let (kind, sub) = (text(data, "type"), subdomain(text(form, "name"), &domain));
                let host = if sub.is_empty() { domain.clone() } else { format!("{sub}.{domain}") };
                Ok((format!("/dns/{}/{}", verbs.1, by_name(&domain, kind, &sub).map_err(whole)?), format!("every {kind} record of {host}")))
            }
            _ => Ok((format!("/dns/{}/{}", verbs.0, enc(&domain)), domain)),
        }
    }

    async fn no_view(&self) -> Result<String, Fault> {
        if self.command == "ping" {
            let body = self.read("/ping", Value::Null).await?;
            return Ok(format!("Porkbun answers. Your address is {}", show(&body["yourIp"])));
        }
        let body = self.read("/account/balance", Value::Null).await?;
        let shown = show(&body["display"]);
        Ok(format!("Porkbun balance: {}", if shown.is_empty() { "unknown".into() } else { shown }))
    }
}

impl App for Porkbun {
    fn home(&self, payload: &Value) -> Value {
        json!({"name": self.command, "domain": text(&payload["argumentValues"], "domain").trim().to_lowercase()})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let domain = text(screen, "domain").to_owned();
        match text(screen, "name") {
            "domain-pricing" => {
                // Prices are public, so the keys stay here.
                let api = self.api();
                let body = Self::answer(&api, kit::read(|| api.request(Method::GET, "/pricing/get")).await?)?;
                let prices = body["pricing"].as_object().ok_or("Porkbun answered without prices")?;
                let mut rows: Vec<Value> = prices
                    .iter()
                    .map(|(tld, price)| {
                        let coupons: Vec<Value> = price["coupons"].as_object().into_iter().flatten().map(|(what, coupon)| {
                            let mut coupon = coupon.clone();
                            if coupon.is_object() {
                                coupon["for"] = json!(what);
                            }
                            coupon
                        }).collect();
                        json!({"tld": tld, "registration": price["registration"], "renewal": price["renewal"], "transfer": price["transfer"], "special": price["specialType"], "coupons": coupons})
                    })
                    .collect();
                rows.sort_by(|a, b| text(a, "tld").cmp(text(b, "tld")));
                screen["rows"] = json!(rows);
            }
            "retrieve-all-domains" => {
                let (rows, cut) = self.domains().await?;
                (screen["rows"], screen["cut"]) = (json!(rows), json!(cut));
            }
            "create-dns-record" | "edit-dns-record" | "delete-dns-record" | "retrieve-dns-records" if domain.is_empty() => {
                let (rows, _) = self.domains().await?;
                screen["domains"] = rows.iter().map(|d| d["domain"].clone()).filter(Value::is_string).collect();
            }
            "records" => {
                let body = self.read(&format!("/dns/{}", text(screen, "path")), Value::Null).await?;
                screen["cloudflare"] = body["cloudflare"].clone();
                screen["rows"] = json!(array(&body["records"]));
            }
            "retrieve-ssl-bundle" => {
                let domain = domain_of(screen, &Value::Null).map_err(|(_, why)| Fault::titled("Check the Domain", why))?;
                screen["bundle"] = self.read(&format!("/ssl/retrieve/{}", enc(&domain)), Value::Null).await?;
            }
            "servers" => screen["rows"] = json!(array(&self.read(&format!("/domain/getNs/{}", enc(&domain)), Value::Null).await?["ns"])),
            "forwards" => screen["rows"] = json!(array(&self.read(&format!("/domain/getUrlForwarding/{}", enc(&domain)), Value::Null).await?["forwards"])),
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "domain-pricing" => Self::draw_prices(screen, view),
            "retrieve-all-domains" => Self::draw_domains(screen, view),
            "records" => Self::draw_records(screen, view),
            "create-dns-record" => Self::draw_create(screen, view),
            "retrieve-ssl-bundle" => Self::draw_certificate(screen, view),
            "servers" => Self::draw_servers(screen, view),
            "server-form" => Self::draw_server_form(screen, view),
            "forwards" => Self::draw_forwards(screen, view),
            "forward-form" => Self::draw_forward_form(screen, view),
            _ => Self::draw_lookup(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let form = &payload["formValues"];
        let domain = text(screen, "domain").to_owned();
        match verb {
            "create" => {
                let kind = data.as_str().unwrap_or("A");
                let checked = domain_of(screen, form).map_err(|e| vec![e]).and_then(|domain| Ok((domain, record(form, kind)?)));
                let (domain, mut body) = checked.map_err(|errors| kit::invalid(screen, payload, &errors))?;
                kit::typed(screen, payload);
                (body["type"], body["name"]) = (json!(kind), json!(subdomain(text(form, "name"), &domain)));
                let made = self.change(&format!("/dns/create/{}", enc(&domain)), body).await?;
                Ok(After::Done("DNS Record Created".into(), format!("ID {}", show(&made["id"]))))
            }
            "find" => {
                let (path, _) = Self::target(screen, form, &data, ("retrieve", "retrieveByNameType")).map_err(|errors| kit::invalid(screen, payload, &errors))?;
                kit::typed(screen, payload);
                let domain = domain_of(screen, form).map_err(|(_, why)| why)?;
                let path = path.trim_start_matches("/dns/");
                Ok(After::Push(json!({"name": "records", "domain": domain, "path": path})))
            }
            "edit" => {
                let kind = text(&data, "type");
                let target = Self::target(screen, form, &data, ("edit", "editByNameType"));
                let checked = target.and_then(|target| Ok((target, record(form, kind)?)));
                let ((path, what), mut body) = checked.map_err(|errors| kit::invalid(screen, payload, &errors))?;
                kit::typed(screen, payload);
                if text(&data, "by") == "id" {
                    let domain = domain_of(screen, form).map_err(|(_, why)| why)?;
                    (body["type"], body["name"]) = (json!(kind), json!(subdomain(text(form, "name"), &domain)));
                }
                if !kit::confirm(ctx, &format!("Change {what}?"), "The old content is replaced.", "Change").await? {
                    return Ok(After::Stay);
                }
                self.change(&path, body).await?;
                Ok(After::Done("DNS Record Changed".into(), what))
            }
            "delete" => {
                let (path, what) = Self::target(screen, form, &data, ("delete", "deleteByNameType")).map_err(|errors| kit::invalid(screen, payload, &errors))?;
                kit::typed(screen, payload);
                if !kit::confirm(ctx, &format!("Delete {what}?"), "This cannot be undone.", "Delete").await? {
                    return Ok(After::Stay);
                }
                self.change(&path, Value::Null).await?;
                Ok(After::Done("DNS Record Deleted".into(), what))
            }
            "delete-record" => {
                let what = text(&data, "what");
                let path = format!("/dns/delete/{}/{}", kit::part(&domain)?, kit::part(text(&data, "id"))?);
                if !kit::confirm(ctx, &format!("Delete {what}?"), "The record disappears from the DNS. This cannot be undone.", "Delete").await? {
                    return Ok(After::Stay);
                }
                self.change(&path, Value::Null).await?;
                Ok(After::Changed("DNS Record Deleted".into(), what.into()))
            }
            "save-servers" => {
                let servers: Vec<&str> = text(form, "ns").split([',', '\n', ' ']).map(str::trim).filter(|s| !s.is_empty()).collect();
                if servers.is_empty() || servers.iter().any(|s| !s.contains('.')) {
                    return Err(kit::invalid(screen, payload, &[("ns", "Enter one host name on each line".into())]));
                }
                kit::typed(screen, payload);
                let about = format!("{domain} will use:\n{}\n\nA wrong name server makes the domain unreachable.", servers.join("\n"));
                if !kit::confirm(ctx, &format!("Change the name servers of {domain}?"), &about, "Change").await? {
                    return Ok(After::Stay);
                }
                self.change(&format!("/domain/updateNs/{}", kit::part(&domain)?), json!({"ns": servers})).await?;
                Ok(After::Done("Name Servers Changed".into(), domain))
            }
            "add-forward" => {
                let Some(location) = web::safe_link(text(form, "location").trim()) else {
                    return Err(kit::invalid(screen, payload, &[("location", "Enter a full address such as https://example.com".into())]));
                };
                kit::typed(screen, payload);
                let kind = REDIRECTS.iter().find(|(value, _)| *value == text(form, "type")).map_or("temporary", |(value, _)| value);
                let yes = |name: &str| if kit::ticked(form, name) { "yes" } else { "no" };
                let body = json!({
                    "subdomain": subdomain(text(form, "subdomain"), &domain), "location": location, "type": kind,
                    "includePath": yes("includePath"), "wildcard": yes("wildcard"),
                });
                self.change(&format!("/domain/addUrlForward/{}", kit::part(&domain)?), body).await?;
                Ok(After::Done("URL Forwarding Added".into(), location))
            }
            "delete-forward" => {
                let host = text(&data, "host");
                let path = format!("/domain/deleteUrlForward/{}/{}", kit::part(&domain)?, kit::part(text(&data, "id"))?);
                if !kit::confirm(ctx, &format!("Delete the forwarding of {host}?"), "This cannot be undone.", "Delete").await? {
                    return Ok(After::Stay);
                }
                self.change(&path, Value::Null).await?;
                Ok(After::Changed("URL Forwarding Deleted".into(), host.into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Porkbun { command: command.to_owned(), preferences: payload["preferences"].clone() };
    if matches!(command, "ping" | "retrieve-account-balance") {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        return app.no_view().await.map(|said| sdk::no_view(&said)).map_err(|fault| fault.message);
    }
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_part_before_the_domain_is_sent() {
        for (host, expected) in [("www", "www"), ("WWW.example.com", "www"), ("a.b.example.com.", "a.b"), ("example.com", ""), ("@", ""), ("", ""), ("notexample.com", "notexample.com"), ("*", "*")] {
            assert_eq!(subdomain(host, "example.com"), expected, "{host}");
        }
        assert_eq!(by_name("example.com", "TXT", "_a.b").ok().as_deref(), Some("example.com/TXT/_a.b"));
        assert_eq!(by_name("example.com", "nonsense/..", "").ok().as_deref(), Some("example.com/A"));
    }

    #[test]
    fn records_are_checked() {
        assert_eq!(record(&json!({"content": " 1.2.3.4 ", "ttl": "600", "prio": "x"}), "A"), Ok(json!({"content": "1.2.3.4", "ttl": "600"})));
        assert_eq!(record(&json!({"content": "mail", "ttl": "600", "prio": "0"}), "MX").unwrap()["prio"], "0");
        let wrong = |form: Value| record(&form, "MX").unwrap_err().into_iter().map(|(f, _)| f).collect::<Vec<_>>();
        assert_eq!(wrong(json!({"ttl": "599", "prio": "-1"})), ["content", "ttl", "prio"]);
        assert_eq!(wrong(json!({"content": "x"})), ["ttl"]);
    }

    #[test]
    fn a_domain_is_checked() {
        assert_eq!(domain_of(&json!({"domain": ""}), &json!({"domain": " Пример.com. "})), Ok("пример.com".into()));
        assert_eq!(domain_of(&json!({"domain": "a.example"}), &json!({"domain": "b.example"})), Ok("a.example".into()));
        for bad in ["", "example", "https://example.com", ".com", "a b.com", "me@example.com", "example.com/x"] {
            assert!(domain_of(&Value::Null, &json!({"domain": bad})).is_err(), "{bad}");
        }
        assert!(number_of(&json!({"id": "12a"})).is_err() && number_of(&json!({"id": " 12 "})).is_ok());
    }

    #[test]
    fn money_and_flags_come_in_several_forms() {
        assert_eq!([json!("22.9"), json!(1), json!("1,234.5"), json!("free"), Value::Null].map(|v| dollars(&v)), ["$22.90", "$1.00", "$1234.50", "", ""]);
        assert!(on(&json!("1")) && on(&json!(1)) && !on(&json!(0)) && !on(&json!("0")) && !on(&Value::Null));
    }
}
