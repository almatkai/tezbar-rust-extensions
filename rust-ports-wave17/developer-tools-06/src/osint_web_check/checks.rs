//! The twelve checks of a website. They run at the same time, and one that fails says why.
use super::net::{self, Page};
use crate::kit;
use chrono::DateTime;
use hickory_resolver::proto::rr::RecordType;
use ring::digest::{digest, Algorithm, SHA256, SHA512};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::future::Future;
use std::net::IpAddr;
use std::time::Duration;
use tezbar_port_kit::{ui, web::Request};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::JoinSet;
use url::Url;
use x509_parser::prelude::{FromDer, X509Certificate};

const WHOIS: &str = "whois.internic.net";
/// Rules of robots.txt shown at first, of each sort.
const RULES: usize = 25;
const TEXT: usize = 200_000;

type Facts = Vec<(String, String)>;

#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Check {
    pub id: String,
    pub title: String,
    pub info: String,
    /// Whether the thing exists or is safe; `None` when there is nothing to judge.
    pub good: Option<bool>,
    pub markdown: String,
    pub facts: Facts,
    /// Title and content of the copy actions.
    pub copies: Facts,
    pub open: String,
    /// Text and facts without a limit, when the ones above are cut.
    pub whole: Option<(String, Facts)>,
}

type Found = Result<Check, String>;

const SECURITY: [&str; 5] = ["strict-transport-security", "content-security-policy", "x-frame-options", "x-content-type-options", "x-xss-protection"];

const PORTS: [u16; 32] = [
    20, 21, 22, 23, 25, 53, 80, 67, 68, 69, 110, 119, 123, 143, 156, 161, 162, 179, 194, 389, 443, 587, 993, 995, 3000, 3306, 3389, 5060, 5900, 8000, 8080, 8888,
];

/// Header, text in its value (empty: any) and the firewall that sends it. The facts come from the
/// project web-check of Alicia Sykes, like those of the original.
const FIREWALLS: [(&str, &str, &str); 24] = [
    ("server", "cloudflare", "Cloudflare"),
    ("x-powered-by", "aws lambda", "AWS WAF"),
    ("server", "akamai ghost", "Akamai"),
    ("server", "sucuri", "Sucuri"),
    ("server", "barracudawaf", "Barracuda WAF"),
    ("server", "big-ip", "F5 BIG-IP"),
    ("server", "f5 big-ip", "F5 BIG-IP"),
    ("x-sucuri-id", "", "Sucuri CloudProxy WAF"),
    ("x-sucuri-cache", "", "Sucuri CloudProxy WAF"),
    ("server", "fortiweb", "Fortinet FortiWeb WAF"),
    ("server", "imperva", "Imperva SecureSphere WAF"),
    ("x-protected-by", "sqreen", "Sqreen"),
    ("x-waf-event-info", "", "Reblaze WAF"),
    ("set-cookie", "_citrix_ns_id", "Citrix NetScaler"),
    ("x-denied-reason", "", "WangZhanBao WAF"),
    ("x-wzws-requested-method", "", "WangZhanBao WAF"),
    ("x-webcoment", "", "Webcoment Firewall"),
    ("server", "yundun", "Yundun WAF"),
    ("x-yd-waf-info", "", "Yundun WAF"),
    ("x-yd-info", "", "Yundun WAF"),
    ("server", "safe3waf", "Safe3 Web Application Firewall"),
    ("server", "naxsi", "NAXSI WAF"),
    ("x-datapower-transactionid", "", "IBM WebSphere DataPower"),
    ("server", "vercel", "Vercel"),
];

fn fact(name: &str, value: impl Into<String>) -> (String, String) {
    (name.into(), value.into())
}

fn yes(value: bool) -> &'static str {
    if value { "✓ Yes" } else { "✕ No" }
}

fn header<'a>(page: &'a Page, name: &str) -> Option<&'a str> {
    page.headers.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str())
}

async fn address(host: &str) -> Found {
    let ip = net::lookup(host).await?;
    let family = if ip.is_ipv4() { "v4" } else { "v6" };
    Ok(Check { facts: vec![fact("IP Address", ip.to_string()), fact("IP Family", family)], copies: vec![fact("IP Address", ip.to_string())], ..Check::default() })
}

async fn ask_whois(name: &str) -> Result<String, String> {
    let mut stream = net::connect(WHOIS, 43).await?;
    let broken = |_| format!("The connection to {WHOIS} dropped");
    stream.write_all(format!("{name}\r\n").as_bytes()).await.map_err(broken)?;
    let mut answer = vec![];
    stream.take(256 * 1024).read_to_end(&mut answer).await.map_err(broken)?;
    Ok(String::from_utf8_lossy(&answer).replace('\r', ""))
}

fn read_whois(raw: &str) -> Facts {
    let names = ["Domain Name", "Name Server", "Creation Date", "Updated Date", "Registry Expiry Date", "Registry Domain ID", "Registrar", "Registrar IANA ID", "Domain Status", "DNSSEC"];
    let lines: Vec<(&str, &str)> = raw.lines().filter_map(|line| line.split_once(':')).map(|(name, value)| (name.trim(), value.trim())).collect();
    let mut facts = vec![];
    for name in names {
        let mut values: Vec<&str> = lines.iter().filter(|(known, value)| *known == name && !value.is_empty()).map(|(_, value)| *value).collect();
        values.dedup();
        if !values.is_empty() {
            facts.push(fact(name, values.join(", ")));
        }
    }
    facts
}

async fn whois(host: &str) -> Found {
    if host.parse::<IpAddr>().is_ok() {
        return Err("Only domains are registered this way. This is an IP address.".into());
    }
    let mut raw = ask_whois(host).await?;
    let mut facts = read_whois(&raw);
    // The registry knows `site.com`, not `www.site.com`.
    let short = host.rmatch_indices('.').nth(1).and_then(|(at, _)| host.get(at + 1..));
    if let Some(short) = short.filter(|_| facts.is_empty()) {
        raw = ask_whois(short).await?;
        facts = read_whois(&raw);
    }
    Ok(Check { good: Some(!facts.is_empty()), markdown: kit::fenced(ui::bounded(raw.trim(), TEXT).as_str(), ""), facts, ..Check::default() })
}

fn headers(page: &Page) -> Check {
    let mut facts = vec![fact("Status", page.status.to_string())];
    facts.extend(SECURITY.map(|name| fact(name, header(page, name).map_or_else(|| "✕ Missing".into(), |value| format!("✓ {value}")))));
    facts.extend(page.headers.iter().cloned());
    Check { good: Some(SECURITY.iter().all(|name| header(page, name).is_some())), markdown: "Security headers first, then every header of the answer.".into(), facts, copies: page.headers.clone(), ..Check::default() }
}

fn hsts(page: &Page) -> Check {
    let value = header(page, "strict-transport-security").unwrap_or_default().to_lowercase();
    let age: Option<u64> = value.split_once("max-age=").and_then(|(_, rest)| {
        let digits: String = rest.trim_start_matches('"').chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    });
    let missing = if value.is_empty() {
        Some("The site sends no HSTS header.")
    } else if age.is_none_or(|age| age < 10_886_400) {
        Some("The max-age is shorter than 18 weeks (10886400 seconds).")
    } else if !value.contains("includesubdomains") {
        Some("The header leaves out the subdomains.")
    } else if !value.contains("preload") {
        Some("The header has no preload directive.")
    } else {
        None
    };
    let title = if missing.is_none() { "HSTS Enabled ✅" } else { "HSTS Not Enabled ❌" };
    Check { good: Some(missing.is_none()), markdown: format!("## {title}\n\n{}", missing.unwrap_or("The site tells browsers to use only secure connections.")), ..Check::default() }
}

fn redirects(page: &Page) -> Check {
    let lines: Vec<String> = page.hops.iter().map(|(from, to)| kit::fenced(&format!("{from}\n→ {to}"), "")).collect();
    let markdown = if lines.is_empty() { "## No Redirects".to_owned() } else { format!("## Redirects\n\n{}", lines.join("\n\n")) };
    Check { markdown, ..Check::default() }
}

fn firewall(page: &Page) -> Check {
    let values = |name: &'static str| page.headers.iter().filter(move |(known, _)| known == name);
    let found = FIREWALLS.iter().find_map(|(name, part, product)| {
        values(name).find(|(_, value)| !value.is_empty() && value.to_lowercase().contains(part)).map(|(_, value)| (name, value, product))
    });
    let markdown = match found {
        // A cookie may identify a session, so its value stays out.
        Some((name, value, product)) => {
            let value = if *name == "set-cookie" { "a known cookie" } else { value.as_str() };
            format!("## Firewall Detected\n\n{}\n\n{}", ui::escape_markdown(product), kit::fenced(&format!("{name}: {value}"), ""))
        }
        None => "## Firewall Not Detected\n\nNothing in the headers of the answer points to a firewall.".into(),
    };
    Check { good: Some(found.is_some()), markdown, ..Check::default() }
}

fn fingerprint(algorithm: &'static Algorithm, bytes: &[u8]) -> String {
    digest(algorithm, bytes).as_ref().iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(":")
}

fn read_certificate(der: &[u8], trusted: bool) -> Found {
    let (_, certificate) = X509Certificate::from_der(der).map_err(|_| "The certificate cannot be read")?;
    let date = |time: i64| DateTime::from_timestamp(time, 0).map(|when| when.format("%b %-d, %Y %H:%M:%S GMT").to_string()).unwrap_or_default();
    let first = |value: Option<&x509_parser::x509::AttributeTypeAndValue>| value.and_then(|one| one.as_str().ok()).unwrap_or_default().to_owned();
    let mut facts = vec![
        fact("Subject", first(certificate.subject().iter_common_name().next())),
        fact("Issuer", first(certificate.issuer().iter_organization().next())),
        fact("Expires", date(certificate.validity().not_after.timestamp())),
        fact("Renews", date(certificate.validity().not_before.timestamp())),
        fact("Serial Number", certificate.raw_serial_as_string().replace(':', "").to_uppercase()),
        fact("Fingerprint (SHA256)", fingerprint(&SHA256, der)),
        fact("Fingerprint (SHA512)", fingerprint(&SHA512, der)),
    ];
    let copies = facts.clone();
    if let Ok(Some(usage)) = certificate.extended_key_usage() {
        let usage = usage.value;
        let known = [
            (usage.server_auth, "TLS Web Server Authentication"), (usage.client_auth, "TLS Web Client Authentication"), (usage.code_signing, "Code Signing"),
            (usage.email_protection, "Email Protection (SMIME)"), (usage.time_stamping, "Time Stamping"), (usage.ocsp_signing, "OCSP Signing"), (usage.any, "Any"),
        ];
        let mut names: Vec<String> = known.iter().filter(|(on, _)| *on).map(|(_, name)| (*name).to_owned()).collect();
        names.extend(usage.other.iter().map(|id| id.to_id_string()));
        facts.push(fact("Extended Key Usage", names.join(", ")));
    }
    facts.insert(0, fact("Trusted", yes(trusted)));
    Ok(Check { good: Some(trusted), facts, copies, ..Check::default() })
}

async fn certificate(url: &Url) -> Found {
    let (der, trusted) = net::certificate(url).await?;
    read_certificate(&der, trusted)
}

async fn dns(host: &str) -> Found {
    if host.parse::<IpAddr>().is_ok() {
        return Err("An IP address has no such records.".into());
    }
    let resolver = net::resolver()?;
    let kinds = [RecordType::A, RecordType::AAAA, RecordType::CNAME, RecordType::MX, RecordType::TXT, RecordType::NS, RecordType::SOA];
    let mut asked = JoinSet::new();
    for (place, kind) in kinds.into_iter().enumerate() {
        // The dot at the end keeps the search domains of this computer out.
        let (resolver, name) = (resolver.clone(), format!("{}.", host.trim_end_matches('.')));
        asked.spawn(async move {
            let answer = resolver.lookup(name.as_str(), kind).await;
            let records = answer.map(|found| found.answers().iter().filter(|one| one.record_type() == kind).map(|one| one.data.to_string()).collect::<Vec<_>>());
            (place, kind, records.unwrap_or_default())
        });
    }
    let mut answers = asked.join_all().await;
    answers.sort_by_key(|(place, _, _)| *place);
    let facts: Facts = answers.into_iter().flat_map(|(_, kind, records)| records.into_iter().map(move |record| fact(&kind.to_string(), record))).collect();
    if facts.is_empty() {
        return Err("No records were found, or the name server did not answer.".into());
    }
    Ok(Check { facts, ..Check::default() })
}

fn read_dnssec(kind: &str, answer: &Value) -> (bool, Facts) {
    let found = !kit::array(&answer["Answer"]).is_empty();
    let mut facts = vec![fact(kind, if found { "✓ Found" } else { "✕ Not Found" })];
    let flags = [("RD", "Recursion Desired (RD)"), ("RA", "Recursion Available (RA)"), ("TC", "TrunCation (TC)"), ("AD", "Authentic Data (AD)"), ("CD", "Checking Disabled (CD)")];
    facts.extend(flags.map(|(flag, name)| fact(name, if answer[flag] == true { "Yes" } else { "No" })));
    (found, facts)
}

async fn dnssec(host: &str) -> Found {
    if host.parse::<IpAddr>().is_ok() {
        return Err("DNSSEC protects names. This is an IP address.".into());
    }
    let ask = |kind: &'static str| {
        let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("name", host).append_pair("type", kind).finish();
        Request::get(format!("https://dns.google/resolve?{query}")).header("Accept", "application/dns-json").timeout(8).json()
    };
    let (key, signer, signature) = tokio::join!(ask("DNSKEY"), ask("DS"), ask("RRSIG"));
    let mut check = Check { good: Some(true), ..Check::default() };
    for (kind, answer) in [("DNSKEY", key?), ("DS", signer?), ("RRSIG", signature?)] {
        let (found, facts) = read_dnssec(kind, &answer);
        // Many servers do not answer a question for signatures alone.
        if !found && kind != "RRSIG" {
            check.good = Some(false);
        }
        check.facts.extend(facts);
    }
    Ok(check)
}

async fn ports(host: &str) -> Found {
    let mut tried = JoinSet::new();
    for port in PORTS {
        let host = host.to_owned();
        tried.spawn(async move { (port, matches!(tokio::time::timeout(Duration::from_millis(1500), net::connect(&host, port)).await, Ok(Ok(_)))) });
    }
    let open: Vec<u16> = tried.join_all().await.into_iter().filter(|(_, open)| *open).map(|(port, _)| port).collect();
    let part = |wanted: bool, name: &str| -> Facts { PORTS.iter().filter(|port| open.contains(port) == wanted).map(|port| fact(name, format!("Port {port}"))).collect() };
    let mut facts = part(true, "Open Port");
    facts.extend(part(false, "Closed Port"));
    Ok(Check { markdown: format!("{} of {} ports are open.", open.len(), PORTS.len()), facts, ..Check::default() })
}

fn read_robots(body: &str) -> Check {
    let (mut allowed, mut disallowed, mut sitemaps): (Facts, Facts, Facts) = (vec![], vec![], vec![]);
    for (name, value) in body.lines().filter_map(|line| line.split('#').next()?.split_once(':')) {
        // An address has a colon of its own, but the first one ends the name.
        let value = value.trim();
        match name.trim().to_lowercase().as_str() {
            _ if value.is_empty() => {}
            "allow" => allowed.push(fact("Allowed", value)),
            "disallow" => disallowed.push(fact("Disallowed", value)),
            "sitemap" => sitemaps.push(fact("Sitemap", value)),
            _ => {}
        }
    }
    let cut = |list: &Facts, name: &str| -> Facts {
        let rest = list.len().saturating_sub(RULES);
        list.iter().take(RULES).cloned().chain((rest > 0).then(|| fact(name, format!("{rest} more")))).collect()
    };
    let facts = [cut(&sitemaps, "Sitemap"), cut(&allowed, "Allowed"), cut(&disallowed, "Disallowed")].concat();
    let part = body.lines().take(2 * RULES + 10).collect::<Vec<_>>().join("\n");
    let body = ui::bounded(body, TEXT);
    let mut check = Check { good: Some(true), facts, copies: vec![fact("robots.txt", body.as_str())], ..Check::default() };
    let hidden = part.trim_end().len() < body.trim_end().len() || [&sitemaps, &allowed, &disallowed].iter().any(|list| list.len() > RULES);
    check.markdown = kit::fenced(&ui::bounded(&part, TEXT), "");
    if hidden {
        check.markdown.push_str("\n\n“Show All Items” shows the rest.");
        let mut all = [sitemaps, allowed, disallowed].concat();
        all.truncate(3000);
        check.whole = Some((kit::fenced(&body, ""), all));
    }
    check
}

fn is_page(body: &str) -> bool {
    let low = body.to_lowercase();
    low.contains("<html") || low.trim_start().starts_with("<!doctype")
}

async fn text_file(site: &Url, path: &str) -> Result<Option<(Url, String)>, String> {
    let url = site.join(path).map_err(|error| error.to_string())?;
    let page = net::fetch(&url, TEXT).await?;
    // Many sites answer every unknown path with their home page.
    Ok(((200..300).contains(&page.status) && !page.body.trim().is_empty() && !is_page(&page.body)).then_some((url, page.body)))
}

async fn robots(url: &Url) -> Found {
    let missing = || Check { good: Some(false), markdown: "### robots.txt not found".into(), ..Check::default() };
    Ok(text_file(url, "/robots.txt").await?.map_or_else(missing, |(_, body)| read_robots(&body)))
}

fn read_security(body: &str) -> Facts {
    let lines = body.lines().filter(|line| !line.starts_with('#') && !line.starts_with("-----"));
    lines.filter_map(|line| line.split_once(':')).map(|(name, value)| fact(name.trim(), value.trim())).filter(|(name, value)| !name.is_empty() && !value.is_empty()).take(200).collect()
}

async fn security(url: &Url) -> Found {
    let (first, second) = tokio::join!(text_file(url, "/security.txt"), text_file(url, "/.well-known/security.txt"));
    let found = match (first, second) {
        (Ok(Some(found)), _) | (_, Ok(Some(found))) => found,
        (Err(why), Err(_)) => return Err(why),
        _ => return Ok(Check { good: Some(false), facts: vec![fact("Present?", yes(false))], ..Check::default() }),
    };
    let (at, body) = found;
    let mut facts = vec![fact("Present?", yes(true)), fact("Is PGP Signed?", yes(body.contains("-----BEGIN PGP SIGNED MESSAGE-----"))), fact("Found At", at.path())];
    facts.extend(read_security(&body));
    Ok(Check { good: Some(true), markdown: kit::fenced(&ui::bounded(&body, TEXT), ""), facts, copies: vec![fact("Contents", body)], open: at.into(), ..Check::default() })
}

async fn limited<T>(work: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::time::timeout(Duration::from_secs(12), work).await.unwrap_or_else(|_| Err("This check took too long.".into()))
}

pub async fn run(url: &Url) -> Vec<Check> {
    let host = net::host(url);
    let page = limited(net::fetch(url, 0));
    let (ip, whois, page, certificate, dns, dnssec, ports, robots, security) = tokio::join!(
        limited(address(&host)), limited(whois(&host)), page, limited(certificate(url)), limited(dns(&host)), limited(dnssec(&host)), limited(ports(&host)), limited(robots(url)), limited(security(url)),
    );
    let from_page = |read: fn(&Page) -> Check| page.as_ref().map(read).map_err(Clone::clone);
    let all = [
        ("ip", "IP Info", "", ip),
        ("whois", "WHOIS", "", whois),
        ("headers", "HTTP Headers", "Headers accompany every answer of a web server. They can reveal its software, how pages are cached, and which protections against injected scripts, framing or downgraded connections are switched on.", from_page(headers)),
        ("ssl", "SSL Certificate", "A certificate proves that a server belongs to its name and lets the connection be encrypted. The issuer, the dates and the fingerprints help to connect sites with each other and to spot imitations.", certificate),
        ("dns", "DNS Records", "A and AAAA hold the addresses of a name, CNAME points to another name, MX names the mail servers, TXT holds notes such as proofs of ownership, NS names the servers in charge, and SOA describes the zone.", dns),
        ("dnssec", "DNSSEC Info", "", dnssec),
        ("ports", "Open Ports", "A port is the numbered door of a service. Well-known ones are 21 for FTP, 22 for SSH, 25 for mail, 53 for DNS, 80 for HTTP, 443 for HTTPS, 3306 for MySQL and 3389 for Remote Desktop.", ports),
        ("robots", "robots.txt / Crawl Rules", "This file asks search engines to leave parts of a site alone. It is public, so it often names folders that nobody links to.", robots),
        ("hsts", "HSTS Check", "With HSTS a site tells browsers to come back only over HTTPS. That stops attacks that move a visitor to an unprotected connection.", from_page(hsts)),
        ("redirects", "Redirects", "The way from the address you entered to the page that finally answered.", from_page(redirects)),
        ("firewall", "Firewall Enabled", "A web application firewall sorts out harmful requests before they reach a site. Many of them leave a trace in the headers of the answer, and that is what this check looks for.", from_page(firewall)),
        ("security", "Security.txt", "", security),
    ];
    all.into_iter()
        .map(|(id, title, info, found)| {
            let failed = |why: String| Check { markdown: format!("### Not Available\n\n{}", ui::escape_markdown(&why)), ..Check::default() };
            Check { id: id.into(), title: title.into(), info: info.into(), ..found.unwrap_or_else(failed) }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn page(headers: &[(&str, &str)]) -> Page {
        Page { status: 200, headers: headers.iter().map(|(name, value)| fact(name, *value)).collect(), ..Page::default() }
    }

    #[test]
    fn hsts_needs_every_part() {
        let of = |value: &str| hsts(&page(&[("strict-transport-security", value)])).markdown;
        assert!(of("max-age=31536000; includeSubDomains; preload").contains("HSTS Enabled"));
        assert!(of("max-age=\"31536000\"; includeSubDomains").contains("preload"));
        assert!(of("max-age=31536000").contains("subdomains"));
        assert!(of("max-age=1; preload").contains("shorter") && of("max-age=9999999999999999999999").contains("shorter"));
        assert!(hsts(&page(&[])).markdown.contains("no HSTS header"));
    }

    #[test]
    fn firewalls_leave_traces() {
        assert_eq!(firewall(&page(&[("server", "Cloudflare")])).good, Some(true));
        assert_eq!(firewall(&page(&[("server", "nginx"), ("x-sucuri-id", "1")])).good, Some(true));
        assert_eq!(firewall(&page(&[("server", "nginx")])).good, Some(false));
        let cookie = firewall(&page(&[("set-cookie", "a=1"), ("set-cookie", "_citrix_ns_id=SECRET")]));
        assert!(cookie.good == Some(true) && !cookie.markdown.contains("SECRET"));
    }

    #[test]
    fn whois_answers_are_read() {
        let facts = read_whois("   Domain Name: SITE.COM\n   Name Server: A\n   Name Server: B\nNOTICE: x\n   Updated Date: 2020-01-01T00:00:00Z\n:\n");
        assert_eq!(facts, [fact("Domain Name", "SITE.COM"), fact("Name Server", "A, B"), fact("Updated Date", "2020-01-01T00:00:00Z")]);
        assert!(read_whois("No match for \"X\".").is_empty());
    }

    #[test]
    fn crawl_rules_are_cut_and_kept() {
        let small = read_robots("# hi\nUser-agent: *\nDisallow: /тайна # why\nDisallow:\nallow: /a\nSitemap: https://a.b/s.xml\n");
        assert_eq!(small.facts, [fact("Sitemap", "https://a.b/s.xml"), fact("Allowed", "/a"), fact("Disallowed", "/тайна")]);
        assert!(small.whole.is_none());
        let long: String = (0..100).map(|n| format!("Disallow: /{n}\n")).collect();
        let long = read_robots(&long);
        assert_eq!((long.facts.len(), long.facts[RULES].1.as_str(), long.whole.unwrap().1.len()), (RULES + 1, "75 more", 100));
    }

    #[test]
    fn answers_about_dnssec() {
        let (found, facts) = read_dnssec("DS", &json!({"Status": 0, "RD": true, "AD": true, "Answer": [{}]}));
        assert!(found && facts.contains(&fact("Authentic Data (AD)", "Yes")) && facts.contains(&fact("TrunCation (TC)", "No")));
        assert!(!read_dnssec("DS", &Value::Null).0);
    }

    #[test]
    fn security_txt_fields() {
        assert_eq!(read_security("-----BEGIN PGP\n# c\nContact: mailto:a@b.c\nbad\nExpires:\n"), [fact("Contact", "mailto:a@b.c")]);
        assert!(is_page("<!DOCTYPE html>") && is_page("\n<HTML>") && !is_page("Contact: x"));
        assert!(read_certificate(b"nonsense", true).is_err());
    }
}
