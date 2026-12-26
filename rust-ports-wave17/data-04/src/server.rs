//! The address of a server the user runs or chose. Plain http is for the own network only.
use crate::kit::Fault;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use tezbar_port_kit::web;
use url::{Host, Url};

fn private4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    // The last range is shared address space, which Tailscale uses.
    ip.is_loopback() || ip.is_private() || ip.is_link_local() || (a == 100 && (64..128).contains(&b))
}

fn private6(ip: Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    ip.is_loopback() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80 || ip.to_ipv4_mapped().is_some_and(private4)
}

/// Whether an address belongs to this computer or the network around it. A name without a dot has
/// no meaning on the internet, and neither do the endings below.
fn nearby(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => private4(ip),
        Some(Host::Ipv6(ip)) => private6(ip),
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            name.parse::<IpAddr>().is_err() && (!name.contains('.') || [".local", ".lan", ".internal", ".home.arpa", ".localhost"].iter().any(|end| name.ends_with(end)))
        }
        None => false,
    }
}

#[derive(Debug, PartialEq)]
pub struct Server {
    /// Without a slash at the end.
    pub base: String,
    http: bool,
}

impl Server {
    /// Reads the address from the settings. `service` names the server in what is said about it.
    pub fn read(raw: &str, service: &str) -> Result<Self, Fault> {
        let raw = raw.trim();
        let wrong = |why: &str| Fault::setup(&format!("Check the {service} Address"), why, None);
        if raw.is_empty() {
            return Err(Fault::setup(&format!("{service} Address Missing"), format!("Enter the address of your {service} server in the settings."), None));
        }
        let full = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
        let mut url = Url::parse(&full).map_err(|_| wrong("This is not a web address. It looks like https://example.com."))?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(wrong("Leave out the name and password in the address."));
        }
        if url.host().is_none() || !matches!(url.scheme(), "https" | "http") {
            return Err(wrong("The address has to begin with https://."));
        }
        let http = url.scheme() == "http";
        if http && !nearby(&url) {
            return Err(wrong("http:// sends everything readable for others. It is only used for servers in your own network; use https:// for this one."));
        }
        url.set_query(None);
        url.set_fragment(None);
        Ok(Self { base: url.as_str().trim_end_matches('/').to_owned(), http })
    }

    /// Lets a request use plain http when the address of the server does.
    pub fn allow(&self, request: web::Request) -> web::Request {
        if self.http { request.allow_http() } else { request }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_http_stays_in_the_own_network() {
        for (raw, base) in [
            ("https://chat.example.com/", "https://chat.example.com"),
            ("chat.example.com/team//", "https://chat.example.com/team"),
            ("https://a.example/x?y=1#z", "https://a.example/x"),
            ("http://localhost:3000/", "http://localhost:3000"),
            ("http://192.168.1.9", "http://192.168.1.9"),
            ("http://100.77.1.2", "http://100.77.1.2"),
            ("http://nas.local/bin/", "http://nas.local/bin"),
            ("http://chat:8080", "http://chat:8080"),
            ("http://[fd12::1]/", "http://[fd12::1]"),
        ] {
            assert_eq!(Server::read(raw, "X").unwrap().base, base, "{raw}");
        }
        for raw in ["", "http://example.com", "http://8.8.8.8", "http://100.128.0.1", "http://[2001:db8::1]", "ftp://a.example", "https://u:p@a.example", "http://localhost.example.com", "https://", "javascript:alert(1)"] {
            let fault = Server::read(raw, "X").unwrap_err();
            assert!(fault.settings, "{raw}");
        }
    }
}
