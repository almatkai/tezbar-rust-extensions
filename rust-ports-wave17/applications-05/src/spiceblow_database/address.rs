//! A connection string, taken apart. It holds a password, so nothing here implements `Debug`, and
//! every text that came from a driver goes through `scrub` before anybody sees it.
use url::Url;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Postgres,
    Mysql,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::Mysql => "mysql",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Postgres => "PostgreSQL",
            Self::Mysql => "MySQL",
        }
    }

    pub fn from_word(word: &str) -> Self {
        if word == "mysql" { Self::Mysql } else { Self::Postgres }
    }
}

/// Whether the connection is encrypted. The certificate of the server is checked whenever it is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tls {
    Off,
    /// Encrypted when the server can do it.
    Prefer,
    Require,
}

#[derive(Clone)]
pub struct Address {
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: Option<String>,
    pub database: Option<String>,
    /// Start options of PostgreSQL, such as `-c search_path=app`.
    pub options: Option<String>,
    pub tls: Tls,
    /// A file with the certificate authority of the server.
    pub authority: Option<String>,
    pub raw: String,
}

/// Undoes percent-encoding. A stray `%` stays as it is.
fn decoded(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        let pair = bytes.get(at + 1..at + 3).and_then(|pair| std::str::from_utf8(pair).ok());
        match pair.filter(|_| byte == b'%').and_then(|pair| u8::from_str_radix(pair, 16).ok()) {
            Some(value) => {
                out.push(value);
                at += 3;
            }
            None => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn mode(value: &str) -> Tls {
    match value.trim().to_ascii_lowercase().as_str() {
        "disable" | "disabled" | "false" | "0" | "off" | "no" => Tls::Off,
        "prefer" | "preferred" | "allow" => Tls::Prefer,
        // Also "no-verify" and "rejectUnauthorized": false: an unchecked certificate is never accepted.
        _ => Tls::Require,
    }
}

fn is_local(host: &str) -> bool {
    host == "localhost" || host.starts_with('/') || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

impl Address {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err("Enter a connection string".into());
        }
        const SHAPE: &str = "This is not a valid address. It looks like postgresql://user:password@host:5432/database; characters such as @ : / ? # % in the password have to be percent-encoded.";
        let url = Url::parse(raw).map_err(|_| SHAPE)?;
        let kind = match url.scheme() {
            "postgres" | "postgresql" => Kind::Postgres,
            "mysql" => Kind::Mysql,
            _ => return Err("Only postgresql:// and mysql:// addresses are supported".into()),
        };
        // An unencoded # in a password would end up here, next to the wrong host.
        if url.fragment().is_some() || url.cannot_be_a_base() {
            return Err(SHAPE.into());
        }
        let mut host = decoded(url.host_str().unwrap_or_default());
        let mut port = url.port();
        let mut user = decoded(url.username());
        let mut password = url.password().map(decoded);
        let mut database = Some(decoded(url.path().trim_start_matches('/'))).filter(|name| !name.is_empty());
        let (mut options, mut tls, mut authority) = (None, None, None);
        for (name, value) in url.query_pairs() {
            let value = value.into_owned();
            match name.to_ascii_lowercase().replace('_', "-").as_str() {
                "host" if !value.is_empty() => host = value,
                "port" => port = Some(value.parse().map_err(|_| "The port in the address is not a number")?),
                "user" => user = value,
                "password" => password = Some(value),
                "dbname" | "database" if !value.is_empty() => database = Some(value),
                "options" if !value.is_empty() => options = Some(value),
                "sslmode" | "ssl-mode" | "ssl" | "tls" => tls = Some(mode(&value)),
                "sslrootcert" | "sslca" | "ssl-ca" if !value.is_empty() && value != "system" => authority = Some(value),
                // The other parameters belong to other clients.
                _ => {}
            }
        }
        let host = host.trim_start_matches('[').trim_end_matches(']').to_owned();
        let host = if host.is_empty() { "localhost".into() } else { host };
        let tls = tls.unwrap_or(if authority.is_some() || host.ends_with("psdb.cloud") {
            Tls::Require
        } else if is_local(&host) {
            Tls::Off
        } else {
            Tls::Prefer
        });
        if host.ends_with("psdb.cloud") && tls != Tls::Require {
            return Err("PlanetScale accepts only encrypted connections. Remove the parameter that turns encryption off.".into());
        }
        let port = port.unwrap_or(if kind == Kind::Postgres { 5432 } else { 3306 });
        Ok(Self { kind, host, port, user, password, database, options, tls, authority, raw: raw.to_owned() })
    }

    /// The address without the user, the password and any parameter.
    pub fn shown(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        format!("{}://{host}:{}/{}", self.kind.word(), self.port, self.database.as_deref().unwrap_or_default())
    }

    /// Takes the password and the address out of a text from a driver or a server.
    pub fn scrub(&self, text: &str) -> String {
        let mut text = text.replace(&self.raw, "(address)");
        let encoded = Url::parse(&self.raw).ok().and_then(|url| url.password().map(str::to_owned));
        for secret in [self.password.as_deref(), encoded.as_deref()].into_iter().flatten() {
            if !secret.is_empty() {
                text = text.replace(secret, "•••");
            }
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &str) -> Address {
        Address::parse(raw).unwrap_or_else(|error| panic!("{raw}: {error}"))
    }

    #[test]
    fn an_address_is_taken_apart() {
        let a = parse("postgresql://%D0%90%D0%BD%D1%8F:p%40ss%2Fw@db.example.org:6543/shop%20one?sslmode=require&pgbouncer=true&options=-c%20search_path%3Dapp");
        assert_eq!((a.kind, a.host.as_str(), a.port, a.user.as_str()), (Kind::Postgres, "db.example.org", 6543, "Аня"));
        assert_eq!((a.password.as_deref(), a.database.as_deref(), a.options.as_deref()), (Some("p@ss/w"), Some("shop one"), Some("-c search_path=app")));
        assert_eq!(a.tls, Tls::Require);
        let b = parse(" mysql://root@localhost ");
        assert_eq!((b.kind, b.port, b.password.is_none(), b.database.is_none(), b.tls), (Kind::Mysql, 3306, true, true, Tls::Off));
        let c = parse("postgres:///app?host=/var/run/postgresql&user=me");
        assert_eq!((c.host.as_str(), c.user.as_str(), c.tls), ("/var/run/postgresql", "me", Tls::Off));
        assert_eq!(parse("postgres://u:p@[::1]:5433/x").host, "::1");
        assert_eq!((parse("postgres://u:50%25@h/x").password.as_deref(), decoded("a%zz%4").as_str()), (Some("50%"), "a%zz%4"));
    }

    #[test]
    fn encryption_follows_the_address() {
        for (raw, tls) in [
            ("postgres://u:p@db.example.org/x", Tls::Prefer),
            ("postgres://u:p@127.0.0.1/x", Tls::Off),
            ("postgres://u:p@127.0.0.1/x?sslmode=verify-full", Tls::Require),
            ("postgres://u:p@db.example.org/x?sslmode=no-verify", Tls::Require),
            ("postgres://u:p@db.example.org/x?sslmode=disable", Tls::Off),
            ("postgres://u:p@localhost/x?sslrootcert=/ca.pem", Tls::Require),
            ("mysql://u:p@db.example.org/x?ssl-mode=PREFERRED", Tls::Prefer),
            ("mysql://u:p@db.example.org/x?ssl={\"rejectUnauthorized\":false}", Tls::Require),
            ("mysql://u:p@aws.connect.psdb.cloud/x", Tls::Require),
        ] {
            assert_eq!(parse(raw).tls, tls, "{raw}");
        }
        assert!(Address::parse("mysql://u:p@aws.connect.psdb.cloud/x?ssl=false").is_err());
    }

    #[test]
    fn bad_addresses_are_explained_without_repeating_them() {
        for raw in ["", "nope", "sqlite://x", "https://hunter2.example", "postgres://u:hun#ter2@host/db", "postgres://u:hunter2@host:99999/db", "postgres:hunter2", "postgres://h/x?port=hunter2"] {
            let error = Address::parse(raw).err().unwrap_or_else(|| panic!("{raw} was accepted"));
            assert!(!error.contains("hunter2") && !error.contains("ter2"), "{error}");
        }
    }

    #[test]
    fn nobody_sees_the_password() {
        let a = parse("postgres://bob:p%40ss@db.example.org/shop?password=p%40ss&sslmode=require");
        assert_eq!(a.shown(), "postgres://db.example.org:5432/shop");
        let said = a.scrub(&format!("cannot use p@ss or p%40ss from {}", a.raw));
        assert_eq!(said, "cannot use ••• or ••• from (address)");
        assert_eq!(parse("postgres://[::1]/x").shown(), "postgres://[::1]:5432/x");
    }
}
