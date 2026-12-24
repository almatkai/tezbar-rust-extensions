//! deSEC: domains, their record sets and zone files.
use crate::kit::{self, array, aside, copy, danger, icon, note, refresh, show, tag, text, After, Api, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web, web::Body};

const TOKENS: (&str, &str) = ("Open deSEC", "https://desec.io/tokens");
/// Type and what its records hold.
const TYPES: [(&str, &str); 6] = [
    ("A", "IPv4 addresses"),
    ("AAAA", "IPv6 addresses"),
    ("CNAME", "one host name"),
    ("TXT", "texts"),
    ("OPENPGPKEY", "public keys in Base64"),
    ("NS", "host names"),
];
/// The service sends 500 rows at a time.
const PAGES: usize = 10;

struct Desec {
    preferences: Value,
}

/// The cursor of the next page, from `Link: <https://…?cursor=abc>; rel="next"`.
fn next_cursor(link: &str) -> Option<String> {
    let entry = link.split(',').find(|part| part.contains("rel=\"next\""))?;
    let address = entry.split_once('<')?.1.split_once('>')?.0;
    let url = url::Url::parse(address).ok()?;
    let cursor = url.query_pairs().find(|(name, _)| name == "cursor")?.1.into_owned();
    (!cursor.is_empty()).then_some(cursor)
}

/// One string holds at most 255 bytes; longer texts become several strings.
fn quoted(line: &str) -> String {
    let mut out = String::from("\"");
    let mut used = 0;
    for c in line.chars() {
        if used + c.len_utf8() > 255 {
            out.push_str("\" \"");
            used = 0;
        }
        used += c.len_utf8();
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// One record the way a zone file has it.
fn written(kind: &str, line: &str) -> String {
    match kind {
        "TXT" if line.len() > 1 && line.starts_with('"') && line.ends_with('"') => line.to_owned(),
        "TXT" => quoted(line),
        // Without the dot the service refuses a host name.
        "CNAME" | "NS" if line.contains('.') && !line.ends_with('.') => format!("{line}."),
        _ => line.to_owned(),
    }
}

fn new_records(form: &Value) -> Result<Value, Vec<(&'static str, String)>> {
    let mut errors = vec![];
    let kind = text(form, "type");
    if !TYPES.iter().any(|(known, _)| *known == kind) {
        errors.push(("type", "Choose a type".to_owned()));
    }
    let lines = text(form, "records").lines().map(str::trim).filter(|l| !l.is_empty());
    let records: Vec<String> = lines.map(|l| written(kind, l)).collect();
    if records.is_empty() {
        errors.push(("records", "Enter at least one record".into()));
    }
    let ttl = text(form, "ttl").trim().parse::<u32>().ok().filter(|t| *t > 0);
    if ttl.is_none() {
        errors.push(("ttl", "Enter a whole number of seconds".into()));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let subname = text(form, "subname").trim().to_lowercase();
    let subname = if subname == "@" { "" } else { &subname };
    Ok(json!({"type": kind, "subname": subname, "ttl": ttl, "records": records}))
}

impl Desec {
    fn api(&self) -> Result<Api, Fault> {
        let token = kit::setting(&self.preferences, "token", "deSEC token", Some(TOKENS))?;
        Ok(Api { base: "https://desec.io/api/v1".into(), authorization: format!("Token {token}"), own: false })
    }

    async fn all(&self, path: &str) -> Result<(Vec<Value>, bool), Fault> {
        let (api, mut rows, mut cursor) = (self.api()?, vec![], String::new());
        for _ in 0..PAGES {
            let address = format!("{path}?cursor={}", sdk::encode_component(&cursor));
            let reply = api.accepted(kit::read(|| api.request(Method::GET, &address)).await?)?;
            rows.extend(api.json(&reply)?.as_array().ok_or("deSEC answered without a list")?.iter().cloned());
            match reply.header("link").and_then(next_cursor) {
                Some(next) => cursor = next,
                None => return Ok((rows, false)),
            }
        }
        Ok((rows, true))
    }

    fn draw_domains(screen: &Value, view: &mut View) -> Page {
        let (again, add) = (refresh(view), view.action("Create Domain", "push", json!({"name": "domain-form"})));
        kit::key(view, "n");
        let window = kit::window(screen, array(&screen["rows"]), |d| text(d, "name").to_owned());
        let mut rows: Vec<Value> = vec![];
        for domain in &window.rows {
            let name = text(domain, "name");
            let published = kit::stamp(text(domain, "published"));
            let actions = vec![
                view.action("Show Record Sets", "push", json!({"name": "records", "domain": name, "ttl": domain["minimum_ttl"]})),
                view.action("Copy Zone File", "zonefile", name),
                copy(view, "Copy Domain", name, "Domain copied"),
                view.action("Open in deSEC", "open", format!("https://desec.io/domains/{}", sdk::encode_component(name))),
                add.clone(),
                again.clone(),
                danger(view, "Delete Domain", "delete-domain", name.into()),
            ];
            let when = if published.is_empty() { "Not published yet".into() } else { format!("Published {published}") };
            rows.push(Row { id: name, title: name, icon: icon("globe", "blue"), accessories: vec![note(when)], actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(window.nothing("No Domains", "Domains of your deSEC account appear here.", &[add, again]));
        }
        Page::new("Domains", window.list("Search domains", rows, json!({})))
    }

    fn draw_records(screen: &Value, view: &mut View) -> Page {
        let domain = text(screen, "domain");
        let form = json!({"name": "record-form", "domain": domain, "ttl": screen["ttl"]});
        let (again, add) = (refresh(view), view.action("Create Record Set", "push", form));
        kit::key(view, "n");
        let values = |r: &Value| array(&r["records"]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n");
        let window = kit::window(screen, array(&screen["rows"]), |r| format!("{} {} {}", text(r, "type"), text(r, "name"), values(r)));
        let mut rows: Vec<Value> = vec![];
        for set in &window.rows {
            let (kind, subname, records) = (text(set, "type"), text(set, "subname"), values(set));
            let host = if subname.is_empty() { domain.to_owned() } else { format!("{subname}.{domain}") };
            let actions = vec![
                copy(view, "Copy Records", &records, "Records copied"),
                copy(view, "Copy Host Name", &host, "Host name copied"),
                add.clone(),
                again.clone(),
                danger(view, "Delete Record Set", "delete-records", json!({"type": kind, "subname": subname, "host": host})),
            ];
            let id = format!("{kind} {subname}");
            let mut item = Row { id: &id, title: &host, icon: icon("list", "blue"), accessories: vec![tag(kind, "blue")], actions, ..Row::default() }.build();
            aside(
                &mut item,
                &kit::code(&records, 20_000),
                &[
                    ("Type", kind.into()),
                    ("Subname", if subname.is_empty() { "None".into() } else { subname.into() }),
                    ("Time to Live", format!("{} s", show(&set["ttl"]))),
                    ("Changed", kit::stamp(text(set, "touched"))),
                ],
            );
            rows.push(item);
        }
        let any = !rows.is_empty();
        if !any {
            rows.push(window.nothing("No Record Sets", "This domain has no records.", &[add, again]));
        }
        Page::new(domain, window.list("Search record sets", rows, json!({"isShowingDetail": any})))
    }

    fn draw_record_form(screen: &Value, view: &mut View) -> Page {
        let lowest = screen["ttl"].as_u64().unwrap_or(3600);
        let types: Vec<Value> = TYPES.iter().map(|(kind, holds)| json!([kind, format!("{kind}: {holds}")])).collect();
        let about = format!("Quotes around texts and the dot after host names are added for you. This domain allows {lowest} seconds or more.");
        let fields = vec![
            kit::describe("Domain", text(screen, "domain")),
            kit::field("Dropdown", "type", "Type", screen, json!("A"), json!({"options": types})),
            kit::field("TextField", "subname", "Subname", screen, json!(""), json!({"placeholder": "www, or empty for the domain itself"})),
            kit::field("TextArea", "records", "Records", screen, json!(""), json!({"placeholder": "One record on each line", "required": true})),
            kit::field("TextField", "ttl", "Time to Live (seconds)", screen, json!(lowest.max(3600).to_string()), json!({"required": true})),
            kit::describe("", &about),
        ];
        let actions = vec![view.submit("Create Record Set", "create-records", Value::Null)];
        Page::new("Create Record Set", kit::form(fields, actions))
    }

    fn draw_domain_form(screen: &Value, view: &mut View) -> Page {
        let fields = vec![
            kit::field("TextField", "name", "Domain", screen, json!(""), json!({"placeholder": "example.com", "required": true})),
            kit::describe("", "deSEC answers for this domain once its registrar points to deSEC."),
        ];
        let actions = vec![view.submit("Create Domain", "create-domain", Value::Null)];
        Page::new("Create Domain", kit::form(fields, actions))
    }
}

impl App for Desec {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "domains"})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let path = match text(screen, "name") {
            "domains" => "/domains/".to_owned(),
            "records" => format!("/domains/{}/rrsets/", kit::part(text(screen, "domain"))?),
            _ => return Ok(()),
        };
        let (rows, cut) = self.all(&path).await?;
        (screen["rows"], screen["cut"]) = (json!(rows), json!(cut));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "name") {
            "records" => Self::draw_records(screen, view),
            "record-form" => Self::draw_record_form(screen, view),
            "domain-form" => Self::draw_domain_form(screen, view),
            _ => Self::draw_domains(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (api, form) = (self.api()?, &payload["formValues"]);
        match verb {
            "zonefile" => {
                let name = data.as_str().unwrap_or_default();
                let address = format!("{}/domains/{}/zonefile/", api.base, kit::part(name)?);
                // The answer is a text, so this request must not ask for JSON.
                let request = || web::Request::get(address.as_str()).header("Authorization", api.authorization.as_str());
                let zone = api.accepted(kit::read(request).await?)?.text();
                ui::copy_text(ctx, &zone, "").await?;
                Ok(After::Said("Zone File Copied".into(), name.into()))
            }
            "create-domain" => {
                let name = text(form, "name").trim().trim_end_matches('.').to_lowercase();
                if !name.contains('.') || name.contains(char::is_whitespace) {
                    return Err(kit::invalid(screen, payload, &[("name", "Enter a domain such as example.com".into())]));
                }
                kit::typed(screen, payload);
                api.write(Method::POST, "/domains/", Body::Json(json!({"name": name}))).await?;
                Ok(After::Done("Domain Created".into(), name))
            }
            "create-records" => {
                let set = new_records(form).map_err(|errors| kit::invalid(screen, payload, &errors))?;
                kit::typed(screen, payload);
                let path = format!("/domains/{}/rrsets/", kit::part(text(screen, "domain"))?);
                let kind = text(&set, "type").to_owned();
                api.write(Method::POST, &path, Body::Json(set)).await?;
                Ok(After::Done("Record Set Created".into(), kind))
            }
            "delete-domain" => {
                let name = data.as_str().unwrap_or_default();
                let path = format!("/domains/{}/", kit::part(name)?);
                let about = "All its records are deleted, and the domain can no longer be reached. This cannot be undone.";
                if !kit::confirm(ctx, &format!("Delete {name}?"), about, "Delete").await? {
                    return Ok(After::Stay);
                }
                api.write(Method::DELETE, &path, Body::Empty).await?;
                Ok(After::Changed("Domain Deleted".into(), name.into()))
            }
            "delete-records" => {
                let (kind, subname, host) = (text(&data, "type"), text(&data, "subname"), text(&data, "host"));
                let name = if subname.is_empty() { "@".into() } else { kit::part(subname)? };
                let path = format!("/domains/{}/rrsets/{name}/{}/", kit::part(text(screen, "domain"))?, kit::part(kind)?);
                let title = format!("Delete the {kind} records of {host}?");
                if !kit::confirm(ctx, &title, "They disappear from the DNS. This cannot be undone.", "Delete").await? {
                    return Ok(After::Stay);
                }
                api.write(Method::DELETE, &path, Body::Empty).await?;
                Ok(After::Changed("Record Set Deleted".into(), format!("{kind} {host}")))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Desec { preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_page_is_found() {
        let link = "<https://desec.io/api/v1/domains/?cursor=>; rel=\"first\", <https://desec.io/api/v1/domains/?cursor=:a%3Db>; rel=\"next\"";
        assert_eq!(next_cursor(link).as_deref(), Some(":a=b"));
        for none in ["", "<https://desec.io/>; rel=\"first\"", "rel=\"next\"", "<nonsense>; rel=\"next\"", "<https://desec.io/?cursor=>; rel=\"next\""] {
            assert_eq!(next_cursor(none), None, "{none}");
        }
    }

    #[test]
    fn records_are_written_like_in_a_zone_file() {
        assert_eq!(written("TXT", "v=spf1 -all"), "\"v=spf1 -all\"");
        assert_eq!(written("TXT", "\"kept\""), "\"kept\"");
        assert_eq!(written("TXT", "a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(written("TXT", "\""), "\"\\\"\"");
        assert_eq!(written("TXT", &"я".repeat(200)).matches("\" \"").count(), 1);
        assert_eq!(written("CNAME", "a.example"), "a.example.");
        assert_eq!(written("NS", "a.example."), "a.example.");
        assert_eq!(written("OPENPGPKEY", "mQINB="), "mQINB=");
    }

    #[test]
    fn a_record_form_is_checked() {
        let set = new_records(&json!({"type": "A", "subname": " WWW ", "ttl": "3600", "records": "192.0.2.1\n\n 192.0.2.2 "})).unwrap();
        assert_eq!(set, json!({"type": "A", "subname": "www", "ttl": 3600, "records": ["192.0.2.1", "192.0.2.2"]}));
        let errors = new_records(&json!({"type": "MX", "ttl": "-1", "records": " \n"})).unwrap_err();
        assert_eq!(errors.iter().map(|e| e.0).collect::<Vec<_>>(), ["type", "records", "ttl"]);
    }
}
