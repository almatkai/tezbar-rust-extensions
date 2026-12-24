use reqwest::{redirect::Policy, Client};
use serde_json::{json, Value};
use std::{net::IpAddr, time::Duration};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use url::Url;

const COMMAND: &str = "whois";
const MAX_REPLY: usize = 512 * 1024;
const SECOND_LEVEL_SUFFIXES: &str = include_str!("../resources/ccslds.txt");

enum Query {
    Domain(String),
    Ip(IpAddr),
}

impl Query {
    fn parse(input: &str) -> Result<Self, String> {
        let invalid = || "Enter a valid domain name or public IP address".to_owned();
        let input = input.trim();
        if input.len() > 2048 || input.chars().any(char::is_control) {
            return Err(invalid());
        }
        if let Ok(ip) = input.trim_matches(['[', ']']).parse::<IpAddr>() {
            return Self::address(ip).ok_or_else(invalid);
        }
        let url = if input.contains("://") {
            Url::parse(input)
        } else {
            Url::parse(&format!("https://{input}"))
        }
        .map_err(|_| invalid())?;
        if !matches!(url.scheme(), "https" | "http")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(invalid());
        }
        match url.host() {
            Some(url::Host::Domain(host)) => {
                let domain = host.trim_end_matches('.');
                if domain.len() > 253
                    || !domain.contains('.')
                    || domain.split('.').any(|label| {
                        label.is_empty()
                            || label.len() > 63
                            || label.starts_with('-')
                            || label.ends_with('-')
                            || !label
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                    })
                {
                    return Err(invalid());
                }
                let mut parts = domain.rsplitn(3, '.');
                let tld = parts.next().ok_or_else(invalid)?;
                let label = parts.next().ok_or_else(invalid)?;
                let suffix = format!("{label}.{tld}");
                if SECOND_LEVEL_SUFFIXES
                    .lines()
                    .any(|candidate| candidate == suffix)
                {
                    let parent = parts
                        .next()
                        .and_then(|prefix| prefix.rsplit('.').next())
                        .ok_or_else(invalid)?;
                    return Ok(Self::Domain(format!("{parent}.{suffix}")));
                }
                Ok(Self::Domain(suffix))
            }
            Some(url::Host::Ipv4(ip)) => Self::address(ip.into()).ok_or_else(invalid),
            Some(url::Host::Ipv6(ip)) => Self::address(ip.into()).ok_or_else(invalid),
            None => Err(invalid()),
        }
    }

    fn address(ip: IpAddr) -> Option<Self> {
        let public = match ip {
            IpAddr::V4(ip) => {
                !ip.is_private()
                    && !ip.is_loopback()
                    && !ip.is_link_local()
                    && ip.octets()[0] != 0
                    && ip.octets()[0] < 224
            }
            IpAddr::V6(ip) => ip.segments()[0] & 0xe000 == 0x2000,
        };
        public.then_some(Self::Ip(ip))
    }

    fn key(&self) -> String {
        match self {
            Self::Domain(domain) => domain.clone(),
            Self::Ip(ip) => ip.to_string(),
        }
    }

    fn registry(&self) -> &str {
        match self {
            Self::Domain(_) => "dns",
            Self::Ip(IpAddr::V4(_)) => "ipv4",
            Self::Ip(IpAddr::V6(_)) => "ipv6",
        }
    }

    fn rank(&self, entry: &str) -> Option<usize> {
        match self {
            Self::Domain(name) => name
                .strip_suffix(entry)
                .filter(|prefix| prefix.is_empty() || prefix.ends_with('.'))
                .map(|_| entry.len()),
            Self::Ip(address) => {
                let (base, length) = entry.split_once('/')?;
                let length: u32 = length.parse().ok()?;
                let (base, address, bits) = match (base.parse::<IpAddr>().ok()?, *address) {
                    (IpAddr::V4(a), IpAddr::V4(b)) => {
                        (u128::from(u32::from(a)), u128::from(u32::from(b)), 32)
                    }
                    (IpAddr::V6(a), IpAddr::V6(b)) => (u128::from(a), u128::from(b), 128),
                    _ => return None,
                };
                if length > bits
                    || (length > 0 && base >> (bits - length) != address >> (bits - length))
                {
                    return None;
                }
                Some(length as usize)
            }
        }
    }
}

fn values(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn secure_url(value: &str) -> Option<Url> {
    Url::parse(value).ok().filter(|url|
        url.scheme() == "https" && matches!(url.host(), Some(url::Host::Domain(host)) if host.contains('.') && !host.ends_with(".local"))
            && url.port().is_none() && url.username().is_empty() && url.password().is_none()
    )
}

fn authority(query: &Query, bootstrap: &Value) -> Option<Url> {
    let mut found = None;
    for service in values(&bootstrap["services"]) {
        let Some(rank) = values(&service[0])
            .filter_map(Value::as_str)
            .filter_map(|entry| query.rank(entry))
            .max()
        else {
            continue;
        };
        if found.as_ref().is_some_and(|(current, _)| rank <= *current) {
            continue;
        }
        if let Some(url) = values(&service[1])
            .filter_map(Value::as_str)
            .filter_map(secure_url)
            .find(|url| url.query().is_none() && url.fragment().is_none())
        {
            found = Some((rank, url));
        }
    }
    found.map(|(_, url)| url)
}

fn request_url(url: Url) -> Result<Url, String> {
    #[cfg(feature = "fixture-network")]
    if let Ok(address) = std::env::var("TEZBAR_WHOIS_FIXTURE_ORIGIN") {
        let mut origin = Url::parse(&address).map_err(|_| "Invalid fixture origin")?;
        if origin.scheme() != "http"
            || origin.host_str() != Some("127.0.0.1")
            || origin.port().is_none()
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
            || !origin.username().is_empty()
            || origin.password().is_some()
        {
            return Err("Use a numeric loopback fixture origin".into());
        }
        origin.set_path(url.path());
        return Ok(origin);
    }
    Ok(url)
}

async fn request(client: &Client, url: Url) -> Result<Option<Value>, String> {
    let mut response = client
        .get(request_url(url)?)
        .header("Accept", "application/rdap+json, application/json")
        .send()
        .await
        .map_err(|_| "Could not contact the registry")?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(format!(
            "The registry returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read the registry response")?
    {
        if chunk.len() > MAX_REPLY - data.len() {
            return Err("The registry response was too large".into());
        }
        data.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&data)
        .map(Some)
        .map_err(|_| "The registry returned invalid JSON".into())
}

async fn lookup(query: &Query) -> Result<Option<Value>, String> {
    let client = Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| "Could not initialize the registry client")?;
    let bootstrap = Url::parse(&format!(
        "https://data.iana.org/rdap/{}.json",
        query.registry()
    ))
    .unwrap();
    let bootstrap = request(&client, bootstrap)
        .await?
        .ok_or("IANA bootstrap registry was unavailable")?;
    let mut base =
        authority(query, &bootstrap).ok_or("IANA lists no HTTPS RDAP service for this lookup")?;
    let resource = if matches!(query, Query::Domain(_)) {
        "domain"
    } else {
        "ip"
    };
    base.path_segments_mut()
        .map_err(|_| "Invalid registry base")?
        .pop_if_empty()
        .push(resource)
        .push(&query.key());
    let reply = request(&client, base).await?;
    if let Some(record) = &reply {
        let valid = match query {
            Query::Domain(domain) => {
                record["objectClassName"] == "domain"
                    && record["ldhName"]
                        .as_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case(domain))
            }
            Query::Ip(ip) => {
                let start = record["startAddress"]
                    .as_str()
                    .and_then(|value| value.parse::<IpAddr>().ok());
                let end = record["endAddress"]
                    .as_str()
                    .and_then(|value| value.parse::<IpAddr>().ok());
                let same_family = |addr: IpAddr| addr.is_ipv4() == ip.is_ipv4();
                record["objectClassName"] == "ip network"
                    && start.is_some_and(|addr| same_family(addr) && addr <= *ip)
                    && end.is_some_and(|addr| same_family(addr) && addr >= *ip)
            }
        };
        if !valid {
            return Err("The registrar returned no matching RDAP record".into());
        }
    }
    Ok(reply)
}

fn registrar_url(template: &str, domain: &str) -> Option<Url> {
    if !template.contains("{domain}") {
        return None;
    }
    let first = secure_url(&template.replace("{domain}", "first.invalid"))?;
    let second = secure_url(&template.replace("{domain}", "second.invalid"))?;
    if first.origin() != second.origin() {
        return None;
    }
    let target = secure_url(&template.replacen("{domain}", domain, 1))?;
    (target.origin() == first.origin()).then_some(target)
}

fn node(kind: &str, props: Value, children: Vec<Value>) -> Value {
    json!({"type":kind,"props":props,"children":children})
}

fn action(id: &str, title: &str, kind: &str) -> Value {
    json!({"id":id,"title":title,"kind":kind})
}

fn form() -> Value {
    let field = node(
        "Form.TextField",
        json!({"id":"input","title":"Domain or IP address","placeholder":"example.com or 1.1.1.1"}),
        vec![],
    );
    sdk::view(
        "Whois",
        node("Form", json!({"actionIds":["lookup"]}), vec![field]),
        vec![action("lookup", "Look Up", "Action.SubmitForm")],
    )
}

fn label(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control())
        .take(240)
        .collect()
}

fn summary(query: &str, data: &Value) -> Vec<(String, String)> {
    let mut rows = vec![("Lookup".into(), query.into())];
    for (field, name) in [
        ("ldhName", "Domain"),
        ("handle", "Handle"),
        ("name", "Network"),
        ("startAddress", "Start Address"),
        ("endAddress", "End Address"),
        ("country", "Country"),
        ("port43", "WHOIS Server"),
    ] {
        if let Some(value) = data[field].as_str() {
            rows.push((name.into(), label(value)));
        }
    }
    for event in values(&data["events"]).take(12) {
        if let (Some(name), Some(date)) =
            (event["eventAction"].as_str(), event["eventDate"].as_str())
        {
            rows.push((label(name), label(date)));
        }
    }
    for name in values(&data["nameservers"])
        .take(12)
        .filter_map(|ns| ns["ldhName"].as_str())
    {
        rows.push(("Nameserver".into(), label(name)));
    }
    for entity in values(&data["entities"]).take(16) {
        let roles = values(&entity["roles"])
            .filter_map(Value::as_str)
            .take(4)
            .map(label)
            .collect::<Vec<_>>()
            .join(", ");
        let name = values(&entity["vcardArray"][1])
            .find(|card| card[0] == "fn")
            .and_then(|card| card[3].as_str())
            .or_else(|| entity["handle"].as_str());
        if let Some(name) = name.filter(|_| !roles.is_empty()) {
            rows.push((roles, label(name)));
        }
    }
    rows
}

async fn result(input: &str, prefs: &Value, state: &mut Value) -> Value {
    let mut rows = Vec::new();
    let mut actions = vec![action("form", "New Lookup", "Action")];
    let message = match Query::parse(input) {
        Ok(query) => match lookup(&query).await {
            Ok(Some(response)) => {
                rows = summary(&query.key(), &response);
                state["report"] = json!(rows
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}"))
                    .collect::<Vec<_>>()
                    .join("\n"));
                actions.insert(
                    0,
                    action("copy", "Copy Registration Data", "Action.CopyToClipboard"),
                );
                "Registration Data".into()
            }
            Ok(None) => {
                if let Query::Domain(domain) = query {
                    let name = prefs["registrarName"].as_str().unwrap_or("").trim();
                    let template = prefs["registrarUrl"].as_str().unwrap_or("").trim();
                    if !name.is_empty() {
                        if let Some(url) = registrar_url(template, &domain) {
                            state["registrar"] = json!(url.as_str());
                            actions.insert(
                                0,
                                action(
                                    "registrar",
                                    &format!("Check with {}", label(name)),
                                    "Action.OpenInBrowser",
                                ),
                            );
                        }
                    }
                }
                "No RDAP registration record found".into()
            }
            Err(error) => error,
        },
        Err(error) => error,
    };
    let rows = rows
        .into_iter()
        .map(|(k, v)| node("Detail.Metadata.Label", json!({"title":k,"text":v}), vec![]))
        .collect();
    let root = node(
        "Detail",
        json!({"navigationTitle":"Whois","markdown":format!("# {message}")}),
        vec![node("Detail.Metadata", json!({}), rows)],
    );
    sdk::view("Whois", root, actions)
}

struct Whois;

impl Extension for Whois {
    fn id(&self) -> &'static str {
        "com.tezbar.native.whois"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        &[COMMAND]
    }
    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if command != COMMAND {
                return Err("Unknown Whois command".into());
            }
            let input = match operation {
                "extension:run-command" => {
                    *state = json!({"preferences":payload["preferences"]});
                    payload["argumentValues"]["input"].as_str().unwrap_or("")
                }
                "extension:invoke-action" => match payload["actionId"].as_str() {
                    Some("lookup") => payload["formValues"]["input"].as_str().unwrap_or(""),
                    Some("form") => {
                        state["report"] = Value::Null;
                        state["registrar"] = Value::Null;
                        return Ok(form());
                    }
                    Some("copy") => {
                        sdk::copy(ctx, state["report"].as_str().ok_or("No registration data")?)
                            .await?;
                        return Ok(sdk::unchanged());
                    }
                    Some("registrar") => {
                        sdk::open(ctx, state["registrar"].as_str().ok_or("No registrar link")?)
                            .await?;
                        return Ok(sdk::unchanged());
                    }
                    _ => return Err("Unknown action".into()),
                },
                _ => return Ok(sdk::unchanged()),
            };
            state["report"] = Value::Null;
            state["registrar"] = Value::Null;
            if input.trim().is_empty() {
                return Ok(form());
            }
            let prefs = state["preferences"].clone();
            Ok(result(input, &prefs, state).await)
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_visible_replies::serve(Whois).await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_the_most_specific_bootstrap_match() {
        let table = json!({"services":[[["1.0.0.0/8"],["https://broad.example/"]],[["1.1.0.0/16"],["https://exact.example/rdap/"]]]});
        assert_eq!(
            authority(&Query::parse("1.1.1.1").unwrap(), &table)
                .unwrap()
                .host_str(),
            Some("exact.example")
        );
        assert!(Query::parse("https://user@example.org").is_err());
        assert!(Query::parse("127.0.0.1").is_err());
        assert_eq!(
            Query::parse("https://Example.org/path").unwrap().key(),
            "example.org"
        );
        assert_eq!(
            Query::parse("https://www.sub.Example.co.uk/path")
                .unwrap()
                .key(),
            "example.co.uk"
        );
        assert!(registrar_url("https://{domain}/", "example.com").is_none());
    }
}
