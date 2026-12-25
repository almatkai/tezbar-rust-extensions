//! The addresses a service is reached at.
use super::api::{Place, Rail};
use crate::kit::{self, array, text, After, Fact, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const QUERY: &str = "query domains($projectId: String!, $environmentId: String!, $serviceId: String!) { domains(projectId: $projectId, environmentId: $environmentId, serviceId: $serviceId) { \
     serviceDomains { id domain targetPort } customDomains { id domain targetPort status { verified certificateStatus certificateErrorMessage certificateRetryable \
     dnsRecords { fqdn hostlabel recordType requiredValue currentValue status } } } } }";
const CREATE: &str = "mutation serviceDomainCreate($input: ServiceDomainCreateInput!) { serviceDomainCreate(input: $input) { id domain targetPort } }";
const RETRY: &str = "mutation customDomainIssueCertificate($id: String!) { customDomainIssueCertificate(id: $id) }";

pub async fn load(rail: &Rail, screen: &mut Value) -> Result<(), Fault> {
    screen["domains"] = rail.ask(QUERY, Place::of(screen).scope()).await?["domains"].take();
    Ok(())
}

fn status(domain: &Value) -> (&'static str, &'static str) {
    let status = &domain["status"];
    if array(&status["dnsRecords"]).iter().any(|record| record["status"] == "DNS_RECORD_STATUS_REQUIRES_UPDATE") {
        return ("DNS Update Required", "orange");
    }
    match text(status, "certificateStatus") {
        "CERTIFICATE_STATUS_TYPE_VALID" => ("Active", "green"),
        "CERTIFICATE_STATUS_TYPE_ISSUE_FAILED" => ("Certificate Failed", "red"),
        "CERTIFICATE_STATUS_TYPE_ISSUING" | "CERTIFICATE_STATUS_TYPE_VALIDATING_OWNERSHIP" => ("Issuing Certificate", "blue"),
        _ => ("Pending", "secondary-text"),
    }
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let place = Place::of(screen);
    let railway = array(&screen["domains"]["serviceDomains"]);
    let mut common = vec![];
    // Like the command line program, only for a service that has none.
    if railway.is_empty() {
        common.push(view.action("Generate Railway Domain", "generate-domain", Value::Null));
        kit::key(view, &["cmd"], "n");
    }
    common.push(view.action("Open in Railway", "open", place.url()));
    kit::key(view, &["cmd"], "o");
    common.push(kit::refresh(view));

    let all = railway.iter().map(|one| (false, one)).chain(array(&screen["domains"]["customDomains"]).iter().map(|one| (true, one)));
    let (found, hidden) = kit::window(screen, all, |(_, domain)| text(domain, "domain").to_owned());
    let mut rows = vec![];
    for (custom, domain) in found {
        let name = text(domain, "domain");
        let url = format!("https://{name}");
        let mut accessories = vec![kit::note(domain["targetPort"].as_u64().map(|port| format!(":{port}")).unwrap_or_default())];
        let mut ids = vec![];
        kit::link(view, &mut ids, "Open URL", &url);
        let mut color = "secondary-text";
        if custom {
            let label;
            (label, color) = status(domain);
            accessories.push(kit::tag(label, color));
            ids.push(view.action("Show DNS Records", "push", json!({"kind": "dns", "domain": domain})));
        }
        ids.push(kit::copy(view, "Copy URL", &url, "Copied URL"));
        if domain["status"]["certificateRetryable"] == true {
            ids.push(view.action("Retry Certificate", "retry-certificate", json!({"id": domain["id"], "domain": name})));
        }
        ids.extend(common.iter().cloned());
        let heading = if custom { "Custom Domains" } else { "Railway Domains" };
        rows.push((heading.to_owned(), Row { id: text(domain, "id"), title: name, icon: kit::icon("globe", color), accessories, actions: ids, ..Row::default() }.build()));
    }
    let mut children = kit::sections(rows);
    if children.is_empty() {
        children.push(kit::nothing(screen, "No Domains", &format!("{} isn't reachable from the internet yet", place.service_name), &common));
    }
    Page::new(format!("{} · Domains", place.service_name), kit::searchable(screen, "Search domains", hidden, children))
}

/// Type, name and value of a record.
fn record(raw: &Value) -> (String, &str, &str) {
    let host = text(raw, "hostlabel");
    (text(raw, "recordType").trim_start_matches("DNS_RECORD_TYPE_").to_owned(), if host.is_empty() { "@" } else { host }, text(raw, "requiredValue"))
}

/// Text for a cell of a table, as code.
fn cell(raw: &str) -> String {
    let clean = ui::clean_line(raw, 1000).replace('`', "").replace('|', "\\|");
    if clean.is_empty() { "–".into() } else { format!("`{clean}`") }
}

pub fn draw_records(screen: &Value, view: &mut View) -> Page {
    let domain = &screen["domain"];
    let (name, records) = (text(domain, "domain"), array(&domain["status"]["dnsRecords"]));
    let url = format!("https://{name}");
    let mut table = vec!["| Type | Name | Value | Status |".to_owned(), "| --- | --- | --- | --- |".into()];
    let mut ids = vec![];
    kit::link(view, &mut ids, "Open URL", &url);
    for raw in records {
        let (kind, host, value) = record(raw);
        let state = if raw["status"] == "DNS_RECORD_STATUS_PROPAGATED" { "✅ Propagated" } else { "⚠️ Waiting for update" };
        table.push(format!("| {} | {} | {} | {state} |", cell(&kind), cell(host), cell(value)));
        ids.push(kit::copy(view, &format!("Copy {kind} Value for {host}"), value, "Copied"));
    }
    let mut markdown = format!("# {}\n\nAdd these records at your DNS provider so that the domain points to Railway.\n\n{}", ui::escape_markdown(name), table.join("\n"));
    let problem = text(&domain["status"], "certificateErrorMessage");
    if !problem.is_empty() {
        markdown.push_str(&format!("\n\n> {}", ui::escape_markdown(&ui::clean_line(problem, 1000))));
    }
    let (label, color) = status(domain);
    let facts = vec![
        kit::tagged("Status", label, color), kit::fact("Verified", if domain["status"]["verified"] == true { "Yes" } else { "No" }),
        kit::fact("Target Port", kit::show(&domain["targetPort"])), Fact::Line, kit::linked("URL", name, &url),
    ];
    Page::new(name, kit::detail(&markdown, facts, ids))
}

pub async fn generate(rail: &Rail, ctx: &ExtensionContext, screen: &Value) -> Result<After, Fault> {
    let place = Place::of(screen);
    let message = format!("{} will be reachable from the internet at a public Railway address.", place.target());
    if !kit::confirm(ctx, &format!("Generate a domain for {}?", place.service_name), &message, "Generate").await? {
        return Ok(After::Stay);
    }
    let data = rail.change(CREATE, json!({"input": {"environmentId": place.environment, "serviceId": place.service}})).await?;
    kit::changed("Generated Domain", text(&data["serviceDomainCreate"], "domain"))
}

pub async fn retry(rail: &Rail, data: &Value) -> Result<After, Fault> {
    rail.change(RETRY, json!({"id": data["id"]})).await?;
    kit::changed("Certificate Retry Requested", text(data, "domain"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_come_before_the_certificate() {
        let of = |certificate: &str, record: &str| status(&json!({"status": {"certificateStatus": certificate, "dnsRecords": [{"status": record}]}})).0;
        assert_eq!(of("CERTIFICATE_STATUS_TYPE_VALID", "DNS_RECORD_STATUS_REQUIRES_UPDATE"), "DNS Update Required");
        assert_eq!(of("CERTIFICATE_STATUS_TYPE_VALID", "DNS_RECORD_STATUS_PROPAGATED"), "Active");
        assert_eq!((of("CERTIFICATE_STATUS_TYPE_ISSUING", ""), status(&Value::Null).0), ("Issuing Certificate", "Pending"));
    }

    #[test]
    fn a_cell_stays_in_its_table() {
        assert_eq!((cell("a|b`c\nд"), cell("")), ("`a\\|bc д`".into(), "–".into()));
        assert_eq!(record(&json!({"recordType": "DNS_RECORD_TYPE_CNAME", "requiredValue": "x"})), ("CNAME".into(), "@", "x"));
    }
}
