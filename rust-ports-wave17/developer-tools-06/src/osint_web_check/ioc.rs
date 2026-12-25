//! Tells what an indicator is (address, domain, URL or file hash) and where it can be looked up.
use base64::{engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD}, Engine};
use std::net::{Ipv4Addr, Ipv6Addr};
use tezbar_extension_sdk as sdk;
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Ip,
    Ipv6,
    Domain,
    Url,
    Hash,
}

#[derive(Debug, PartialEq)]
pub struct Ioc {
    pub kind: Kind,
    pub value: String,
}

pub struct Source {
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    pub category: &'static str,
    pub kinds: &'static [Kind],
}

use Kind::{Domain, Hash, Ip, Ipv6, Url as Address};

const fn source(id: &'static str, name: &'static str, about: &'static str, category: &'static str, kinds: &'static [Kind]) -> Source {
    Source { id, name, about, category, kinds }
}

const ANYTHING: &[Kind] = &[Ip, Ipv6, Domain, Address, Hash];

pub const SOURCES: [Source; 14] = [
    source("virustotal", "VirusTotal", "Verdicts of many scanners", "Multi-Purpose", ANYTHING),
    source("alienvault", "AlienVault OTX", "Threat reports shared by a community", "Multi-Purpose", ANYTHING),
    source("pulsedive", "Pulsedive", "Risk ratings and related indicators", "Multi-Purpose", ANYTHING),
    source("opentip", "Kaspersky OpenTIP", "What Kaspersky knows about a file", "Multi-Purpose", &[Hash]),
    source("abuseipdb", "AbuseIPDB", "Reports of abuse from an address", "IP Intelligence", &[Ip, Ipv6]),
    source("shodan", "Shodan", "Services that a device shows to the internet", "IP Intelligence", &[Ip]),
    source("ipinfo", "ipinfo.io", "Owner and location of an address", "IP Intelligence", &[Ip, Ipv6]),
    source("greynoise", "GreyNoise", "Whether an address scans the internet", "IP Intelligence", &[Ip]),
    source("urlscan", "URLScan.io", "Earlier scans of a website", "URL Analysis", &[Address, Domain]),
    source("webcheck", "WebCheck", "Overview of a website", "URL Analysis", &[Domain, Address]),
    source("whois", "WHOIS", "Registration of a domain", "Domain Analysis", &[Domain]),
    source("malwarebazaar", "MalwareBazaar", "Collected malware samples", "Malware Analysis", &[Hash]),
    source("censys", "Censys", "Hosts and certificates on the internet", "Certificate Analysis", &[Ip, Ipv6, Domain]),
    source("crtsh", "crt.sh", "Certificates issued for a domain", "Certificate Analysis", &[Domain]),
];

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Ip => "ip",
            Ipv6 => "ipv6",
            Domain => "domain",
            Address => "url",
            Hash => "hash",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        [Ip, Ipv6, Domain, Address, Hash].into_iter().find(|kind| kind.name() == name)
    }

    pub fn tint(self) -> &'static str {
        match self {
            Ip => "blue",
            Ipv6 => "purple",
            Domain => "green",
            Address => "orange",
            Hash => "red",
        }
    }
}

/// Undoes the marks that keep an indicator from being clicked: `hxxps://evil[.]com`.
pub fn refang(raw: &str) -> String {
    let text = raw.trim().replace("[.]", ".").replace("[:]", ":").replace("[@]", "@");
    // Lower case of ASCII letters keeps every position.
    let low = text.to_ascii_lowercase();
    let (mut out, mut at) = (String::with_capacity(text.len()), 0);
    for (start, found) in low.match_indices("hxxp") {
        out.push_str(&text[at..start]);
        out.push_str("http");
        at = start + found.len();
    }
    out + &text[at..]
}

pub fn defang(ioc: &Ioc) -> String {
    let value = &ioc.value;
    match ioc.kind {
        Address => {
            let split = value.find("://").unwrap_or(0);
            let (scheme, rest) = value.split_at(split);
            format!("{}{}", scheme.replace(['t', 'T'], "x"), rest.replace('.', "[.]"))
        }
        Domain => value.replace('.', "[.]"),
        Ip | Ipv6 => value.replace('.', "[.]").replace(':', "[:]"),
        Hash => value.clone(),
    }
}

/// The host in `host:80/path?query`, in the letters that DNS uses.
fn bare_domain(value: &str) -> Option<String> {
    let host = value.split(['/', '?', '#']).next()?;
    let host = match host.split_once(':') {
        Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => host,
    };
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_ascii() {
        return Some(host.to_lowercase());
    }
    match url::Host::parse(host).ok()? {
        url::Host::Domain(name) => Some(name),
        _ => None,
    }
}

fn is_domain(name: &str) -> bool {
    let fits = |label: &str| {
        (1..=63).contains(&label.len()) && !label.starts_with('-') && !label.ends_with('-') && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let end = name.rsplit('.').next().unwrap_or_default();
    name.len() <= 253 && name.contains('.') && name.split('.').all(fits) && end.len() >= 2 && end.chars().any(|c| c.is_ascii_alphabetic())
}

/// Names that never exist on the internet.
pub fn reserved(ending: &str) -> bool {
    ["test", "invalid", "example", "localhost", "local"].contains(&ending)
}

/// What a text is. For a domain the caller still has to check that its ending exists.
pub fn detect(raw: &str) -> Option<Ioc> {
    let text = refang(raw);
    let text = match text.rsplit_once('@') {
        Some((_, host)) if !text.contains("://") => host.trim(),
        _ => text.as_str(),
    };
    let found = |kind, value: &str| Some(Ioc { kind, value: value.to_owned() });
    let first = text.chars().next()?;
    if [32, 40, 64].contains(&text.len()) && text.chars().all(|c| c.is_ascii_hexdigit()) && text.chars().any(|c| c != first) {
        return found(Hash, &text.to_ascii_lowercase());
    }
    if Url::parse(text).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some()) {
        return found(Address, text);
    }
    if text.parse::<Ipv6Addr>().is_ok() {
        return found(Ipv6, text);
    }
    if text.parse::<Ipv4Addr>().is_ok() {
        return found(Ip, text);
    }
    let name = bare_domain(text).filter(|name| is_domain(name))?;
    found(Domain, &name)
}

impl Ioc {
    /// The address that the web check opens; a file has none.
    pub fn site(&self) -> Option<String> {
        match self.kind {
            Hash => None,
            Address => Some(self.value.clone()),
            Ipv6 => Some(format!("https://[{}]", self.value)),
            Ip | Domain => Some(format!("https://{}", self.value)),
        }
    }

    /// The page of a source about this indicator.
    pub fn search(&self, source: &str) -> String {
        let (kind, raw) = (self.kind, self.value.as_str());
        let ioc = sdk::encode_component(raw);
        match source {
            "virustotal" => match kind {
                Ip | Ipv6 => format!("https://www.virustotal.com/gui/ip-address/{ioc}"),
                Domain => format!("https://www.virustotal.com/gui/domain/{ioc}"),
                Hash => format!("https://www.virustotal.com/gui/file/{ioc}"),
                Address => format!("https://www.virustotal.com/gui/url/{}", URL_SAFE_NO_PAD.encode(raw)),
            },
            "alienvault" => {
                let part = match kind {
                    Ip | Ipv6 => "ip",
                    Domain => "domain",
                    Address => "url",
                    Hash => "file",
                };
                format!("https://otx.alienvault.com/indicator/{part}/{ioc}")
            }
            "pulsedive" => format!("https://pulsedive.com/indicator/?ioc={}", sdk::encode_component(&STANDARD_NO_PAD.encode(raw))),
            "opentip" => format!("https://opentip.kaspersky.com/{ioc}"),
            "abuseipdb" => format!("https://www.abuseipdb.com/check/{ioc}"),
            "shodan" => format!("https://www.shodan.io/host/{ioc}"),
            "ipinfo" => format!("https://ipinfo.io/{ioc}"),
            "greynoise" => format!("https://viz.greynoise.io/ip/{ioc}"),
            "urlscan" if kind == Address => {
                let mut escaped = String::with_capacity(raw.len());
                for c in raw.chars() {
                    if "+-=&|><!(){}[]^\"~*?:/\\".contains(c) {
                        escaped.push('\\');
                    }
                    escaped.push(c);
                }
                format!("https://urlscan.io/search/?q=page.url.keyword:{}", sdk::encode_component(&escaped))
            }
            "urlscan" => format!("https://urlscan.io/search/?q=page.domain:{ioc}"),
            "webcheck" => format!("https://web-check.xyz/check/{ioc}"),
            "whois" => format!("https://who.is/whois/{ioc}"),
            "malwarebazaar" => format!("https://bazaar.abuse.ch/sample/{ioc}"),
            "censys" if kind == Domain => format!("https://search.censys.io/search?resource=hosts&q={ioc}"),
            "censys" => format!("https://search.censys.io/hosts/{ioc}"),
            _ => format!("https://crt.sh/?q={ioc}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is(raw: &str, kind: Kind, value: &str) {
        assert_eq!(detect(raw), Some(Ioc { kind, value: value.into() }), "{raw}");
    }

    #[test]
    fn indicators_are_recognised() {
        is("hxxps://Evil[.]com/a?b", Address, "https://Evil.com/a?b");
        is(" HXXP://a.b ", Address, "http://a.b");
        is("8[.]8.8.8", Ip, "8.8.8.8");
        is("2001:db8::1", Ipv6, "2001:db8::1");
        is("bob@mail.Example.COM", Domain, "mail.example.com");
        is("site.com:8080/path#x", Domain, "site.com");
        is("site.com.", Domain, "site.com");
        is("пример.рф", Domain, "xn--e1afmkfd.xn--p1ai");
        is("D41D8CD98F00B204E9800998ECF8427E", Hash, "d41d8cd98f00b204e9800998ecf8427e");
        for bad in ["", " ", "hello", "a..b", "-a.com", "1.2.3.4.5", "300.1.1.1", "00000000000000000000000000000000", "ftp://a.b", "привет мир", "a@", "🚀", "🚀.🚀 x", "https://"] {
            assert_eq!(detect(bad), None, "{bad}");
        }
        assert_eq!(detect(&"я".repeat(5000)), None);
    }

    #[test]
    fn defanged_text_can_be_read_again() {
        for raw in ["https://evil.com/t.html", "1.2.3.4", "2001:db8::1", "evil.com", "d41d8cd98f00b204e9800998ecf8427e"] {
            let ioc = detect(raw).unwrap();
            assert_eq!(detect(&defang(&ioc)), Some(ioc), "{raw}");
        }
        assert_eq!(defang(&detect("https://evil.com/t").unwrap()), "hxxps://evil[.]com/t");
    }

    #[test]
    fn searches_are_escaped() {
        let url = detect("https://evil.com/a b?q=ю").unwrap();
        for source in SOURCES.iter().filter(|source| source.kinds.contains(&url.kind)) {
            assert!(tezbar_port_kit::web::safe_link(&url.search(source.id)).is_some_and(|link| !link.contains(' ')), "{}", source.id);
        }
        assert!(url.search("urlscan").starts_with("https://urlscan.io/search/?q=page.url.keyword:https%5C%3A%5C%2F%5C%2Fevil.com"));
        let ip = detect("2001:db8::1").unwrap();
        assert_eq!((ip.search("ipinfo"), ip.site()), ("https://ipinfo.io/2001%3Adb8%3A%3A1".into(), Some("https://[2001:db8::1]".into())));
        assert_eq!(detect("site.com").unwrap().search("censys"), "https://search.censys.io/search?resource=hosts&q=site.com");
    }
}
