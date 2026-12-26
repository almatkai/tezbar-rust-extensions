//! Text and numbers of Dokploy, without any requests.
use crate::kit;
use serde_json::Value;
use tezbar_port_kit::ui;

/// Why Dokploy refused: its message and, for a wrong form, the fields it names.
pub fn reason(body: &Value) -> String {
    let error = if body["error"]["json"].is_object() { &body["error"]["json"] } else { body };
    let message = ui::text(error, "message").to_owned();
    let issues: Vec<String> = kit::array(&error["issues"])
        .iter()
        .map(|issue| {
            let path: Vec<String> = kit::array(&issue["path"]).iter().map(kit::id).collect();
            format!("{}: {}", if path.is_empty() { "?".into() } else { path.join(".") }, ui::text(issue, "message"))
        })
        .collect();
    if issues.is_empty() { message } else { format!("{message} - {}", issues.join("; ")) }
}

const MASK: &str = "••••••••";

fn closes(text: &str, quote: char) -> bool {
    let mut escaped = false;
    for c in text.chars() {
        if c == quote && !escaped {
            return true;
        }
        escaped = c == '\\' && !escaped;
    }
    false
}

/// The quote that a value opens and does not close on its line.
fn left_open(value: &str) -> Option<char> {
    let value = value.trim_start();
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\'' | '`'))?;
    (!closes(&value[quote.len_utf8()..], quote)).then_some(quote)
}

/// Environment variables with every value hidden, and how many there are.
///
/// The lines after an open quote belong to the value above them, whatever they look like. A comment
/// with a `=` in it may be a variable that was switched off, so it is hidden too.
pub fn masked(env: &str) -> (String, usize) {
    let (mut count, mut open, mut lines) = (0, None, vec![]);
    for raw in env.split('\n') {
        let line = raw.trim();
        let hidden = if let Some(quote) = open {
            if closes(raw, quote) {
                open = None;
            }
            MASK.to_owned()
        } else if line.is_empty() || (line.starts_with('#') && !line.contains('=')) {
            raw.to_owned()
        } else if let Some((key, value)) = raw.split_once('=').filter(|_| !line.starts_with('#')) {
            count += 1;
            open = left_open(value);
            format!("{}={MASK}", key.trim())
        } else {
            MASK.to_owned()
        };
        lines.push(hidden);
    }
    (lines.join("\n"), count)
}

/// Removes the color codes of a terminal, which would otherwise show as `[32m`.
pub fn plain(log: &str) -> String {
    let mut out = String::with_capacity(log.len());
    let mut chars = log.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
            Some(']') => while chars.next().is_some_and(|c| c != '\u{7}' && c != '\u{1b}') {},
            _ => {}
        }
    }
    ui::bounded(&out.replace("\r\n", "\n").replace('\r', "\n"), 900_000)
}

fn encoded(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
    out
}

/// The port of a database inside Dokploy's own network.
pub fn inner_port(kind: &str) -> u64 {
    match kind {
        "postgres" => 5432,
        "mongo" => 27017,
        "redis" => 6379,
        _ => 3306,
    }
}

/// The connection string that Dokploy's own pages show. Nothing while a part of it is missing.
pub fn connection(kind: &str, database: &Value, host: &str, port: u64) -> Option<String> {
    let get = |name: &str| Some(ui::text(database, name)).filter(|text| !text.is_empty()).map(encoded);
    let password = get("databasePassword")?;
    if host.is_empty() {
        return None;
    }
    Some(match kind {
        "redis" => format!("redis://default:{password}@{host}:{port}"),
        "mongo" => {
            let direct = if database["replicaSets"] == true { "" } else { "&directConnection=true" };
            format!("mongodb://{}:{password}@{host}:{port}/?authSource=admin{direct}", get("databaseUser")?)
        }
        "postgres" | "mysql" | "mariadb" => {
            let scheme = if kind == "postgres" { "postgresql" } else { kind };
            format!("{scheme}://{}:{password}@{host}:{port}/{}", get("databaseUser")?, get("databaseName")?)
        }
        _ => return None,
    })
}

/// The last useful line of a failed test of a storage. Dokploy repeats the whole command line,
/// the secret included.
pub fn storage_trouble(message: &str, secret: &str) -> String {
    let line = message.lines().map(str::trim).rfind(|line| !line.is_empty() && !line.contains("--s3-")).unwrap_or_default();
    // "2026/01/02 03:04:05 ERROR : " says nothing to the user.
    let stamped = line.len() > 20 && line.is_char_boundary(19) && line[..19].chars().all(|c| c.is_ascii_digit() || matches!(c, '/' | ' ' | ':'));
    let line = if stamped { line.split_once(": ").map_or(line, |(_, rest)| rest) } else { line };
    let line = kit::redact(&ui::bounded(line, 4000), &[secret]);
    let length = line.chars().count();
    if length <= 160 {
        return line;
    }
    let tail: String = line.chars().skip(length - 160).collect();
    format!("…{}", tail.split_once(' ').map_or(tail.as_str(), |(_, rest)| rest))
}

/// A tag's color, when Dokploy sent a real one.
pub fn color(tag: &Value) -> &str {
    let color = ui::text(tag, "color");
    let digits = color.strip_prefix('#').unwrap_or_default();
    if matches!(digits.len(), 3 | 6) && digits.chars().all(|c| c.is_ascii_hexdigit()) { color } else { "secondary-text" }
}

/// The rule of Dokploy's own form for the name of a tag.
pub fn tag_name(name: &str) -> Result<(), &'static str> {
    let edge = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    match name.chars().count() {
        0 => Err("Enter a name"),
        1 => Err("Must be at least 2 characters"),
        51.. => Err("Must be 50 characters or fewer"),
        _ if !name.starts_with(edge) || !name.ends_with(edge) || !name.chars().all(|c| edge(c) || c == '.' || c.is_whitespace()) => Err("Start and end with a letter, number, - or _"),
        _ => Ok(()),
    }
}

/// The app name that Dokploy suggests for a new service.
pub fn app_name(environment: &str) -> String {
    format!("{}-", environment.to_lowercase().replace(' ', "-"))
}

/// Whether Docker Swarm runs this container: `<service>.<slot>.<id of 25 characters>`.
pub fn swarm(name: &str) -> bool {
    let mut parts = name.rsplitn(3, '.');
    let (task, slot, service) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    task.len() == 25
        && task.chars().all(|c| c.is_ascii_digit() || c.is_ascii_lowercase())
        && !slot.is_empty()
        && slot.chars().all(|c| c.is_ascii_digit())
        && !service.is_empty()
}

pub fn gigabytes(bytes: &Value) -> String {
    format!("{:.1} GB", bytes.as_f64().unwrap_or(0.) / 1e9)
}

pub fn percent(health: &Value) -> f64 {
    let part = |name: &str| health["disk"][name].as_f64().unwrap_or(0.);
    if part("totalBytes") > 0. { part("usedBytes") / part("totalBytes") * 100. } else { 0. }
}

/// The limit from the settings; 90 when it is no percentage.
pub fn threshold(raw: &str) -> f64 {
    raw.trim().parse().ok().filter(|limit| (0. ..=100.).contains(limit)).unwrap_or(90.)
}

pub fn website(domain: &Value) -> String {
    let scheme = if domain["https"] == true { "https" } else { "http" };
    let path = ui::text(domain, "path");
    format!("{scheme}://{}{}", ui::text(domain, "host"), if path == "/" { "" } else { path })
}

/// How much a thing is used lately. Each use counts one and halves within ten days.
pub fn heat(entry: &Value, now: i64) -> f64 {
    let age = now.saturating_sub(entry["t"].as_i64().unwrap_or(0)).max(0);
    entry["n"].as_f64().unwrap_or(0.) * 0.5f64.powf(age as f64 / (10. * 86_400_000.))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_never_show_in_a_masked_file() {
        let env = "# заметка\n#OLD=тайна\n\nKEY = a=b\nPEM=\"-----BEGIN\n# not a comment\n\nX=1\n-----END\"\nQ=\"a\\\"b\"\nZ=1\nжурнал";
        let (text, count) = masked(env);
        assert_eq!(count, 4);
        assert_eq!(text, format!("# заметка\n{MASK}\n\nKEY={MASK}\nPEM={MASK}\n{MASK}\n{MASK}\n{MASK}\n{MASK}\nQ={MASK}\nZ={MASK}\n{MASK}"));
        assert_eq!(masked(""), (String::new(), 0));
        // An escaped quote does not close the value.
        assert_eq!(masked("A='x\\'\nB=2'\nC=3").0, format!("A={MASK}\n{MASK}\nC={MASK}"));
    }

    #[test]
    fn logs_lose_their_colors() {
        assert_eq!(plain("\u{1b}[32mготово\u{1b}[0m\r\nb\u{1b}]0;title\u{7}c\u{1b}"), "готово\nbc");
    }

    #[test]
    fn connection_strings_match_the_panel() {
        let database = json!({"databaseUser": "u", "databasePassword": "p@:/", "databaseName": "база"});
        assert_eq!(connection("postgres", &database, "db", 5432).unwrap(), "postgresql://u:p%40%3A%2F@db:5432/%D0%B1%D0%B0%D0%B7%D0%B0");
        assert_eq!(connection("mongo", &database, "db", 1).unwrap(), "mongodb://u:p%40%3A%2F@db:1/?authSource=admin&directConnection=true");
        assert_eq!(connection("mongo", &kit::with(database.clone(), json!({"replicaSets": true})), "db", 1).unwrap(), "mongodb://u:p%40%3A%2F@db:1/?authSource=admin");
        assert_eq!(connection("redis", &json!({"databasePassword": "p"}), "db", inner_port("redis")).unwrap(), "redis://default:p@db:6379");
        assert!(connection("mariadb", &database, "db", 1).unwrap().starts_with("mariadb://"));
        assert_eq!((connection("mysql", &json!({"databasePassword": "p"}), "db", 1), connection("mysql", &database, "", 1), connection("libsql", &database, "db", 1)), (None, None, None));
    }

    #[test]
    fn storage_errors_hide_the_secret() {
        let message = "Command failed: rclone ls --s3-secret=topsecret\n2026/01/02 03:04:05 ERROR : topsecret is wrong\n\n";
        assert_eq!(storage_trouble(message, "topsecret"), "••• is wrong");
        assert_eq!(storage_trouble("", "x"), "");
        let long = storage_trouble(&format!("{} конец", "слово ".repeat(100)), "topsecret");
        assert!(long.starts_with('…') && long.ends_with("конец") && long.chars().count() < 162);
    }

    #[test]
    fn names_and_numbers() {
        assert_eq!((tag_name("прод"), tag_name("a b.c")), (Ok(()), Ok(())));
        for bad in ["", "a", " a", "a.", "a/b", &"x".repeat(51)] {
            assert!(tag_name(bad).is_err(), "{bad}");
        }
        assert!(swarm(&format!("app-web.1.{}", "a1".repeat(12) + "b")));
        assert!(!swarm("app-web-1") && !swarm(&format!("app.x.{}", "a".repeat(25))) && !swarm(""));
        assert_eq!((threshold("0"), threshold(" 85.5 "), threshold("150"), threshold("80abc"), threshold(""), threshold("NaN")), (0., 85.5, 90., 90., 90., 90.));
        assert_eq!(gigabytes(&json!(12_345_678_901u64)), "12.3 GB");
        assert_eq!((percent(&json!({"disk": {"usedBytes": 1, "totalBytes": 4}})), percent(&json!({}))), (25., 0.));
        assert_eq!((website(&json!({"host": "a.example", "path": "/", "https": true})), website(&json!({"host": "b", "path": "/x"}))), ("https://a.example".into(), "http://b/x".into()));
        assert_eq!((color(&json!({"color": "#3b82f6"})), color(&json!({"color": "red;"})), color(&json!({}))), ("#3b82f6", "secondary-text", "secondary-text"));
        assert_eq!(app_name("My Env"), "my-env-");
    }

    #[test]
    fn reasons_name_the_wrong_field() {
        assert_eq!(reason(&json!({"message": "Bad", "issues": [{"path": ["a", 0], "message": "missing"}, {"message": "x"}]})), "Bad - a.0: missing; ?: x");
        assert_eq!(reason(&json!({"error": {"json": {"message": "Нет"}}})), "Нет");
        assert_eq!(reason(&json!([])), "");
    }

    #[test]
    fn use_fades() {
        let day = 86_400_000;
        assert_eq!(heat(&json!({"n": 4., "t": 0}), 10 * day), 2.);
        assert_eq!((heat(&json!({"n": 1., "t": 5}), 0), heat(&json!(null), day)), (1., 0.));
    }
}
