//! Update Clash Subscription: downloads a configuration, puts the user's own rules in front of its
//! rules and replaces the file of Clash. The old file stays until the new one is complete and checked.
use crate::kit::{self, text, Fault};
use serde_json::Value;
use serde_yaml::Value as Yaml;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::web::Request;
use url::Url;

const LIMIT: usize = 16 * 1024 * 1024;

#[derive(Debug, PartialEq)]
struct Subscription {
    name: String,
    url: Url,
}

/// The setting is "name | address". The address usually contains a secret, so no message repeats it.
fn subscription(raw: &str) -> Result<Subscription, Fault> {
    let wrong = |why: &str| Err(Fault::setup("Subscription Not Valid", format!("{why} Write it in the extension settings as: name | https://address")));
    if raw.trim().is_empty() {
        return wrong("There is no subscription yet.");
    }
    let Some((name, url)) = raw.split_once('|') else { return wrong("The subscription needs a name and an address with | between them.") };
    let name = name.trim().trim_end_matches(".yaml");
    let device = name.split('.').next().unwrap_or_default().to_ascii_lowercase();
    let numbered = (device.starts_with("com") || device.starts_with("lpt")) && device.len() == 4;
    if name.is_empty() || name.len() > 100 || name.starts_with('.') || name.ends_with([' ', '.']) || name.chars().any(|c| c.is_control() || "/\\:*?\"<>|".contains(c)) || numbered || ["con", "prn", "aux", "nul"].contains(&device.as_str()) {
        return wrong("The name of the subscription becomes the name of a file and has characters that are not possible there.");
    }
    let Some(url) = Url::parse(url.trim()).ok().filter(allowed) else {
        return wrong("The address has to start with https://. Plain http is only possible inside your own network.");
    };
    Ok(Subscription { name: name.into(), url })
}

fn allowed(url: &Url) -> bool {
    url.host_str().is_some() && (url.scheme() == "https" || url.scheme() == "http" && kit::at_home(url, true))
}

/// Downloads the configuration. Redirects are followed here, because the HTTP client would tell the
/// next server the address it came from, with the secret in it.
async fn download(start: &Url) -> Result<String, Fault> {
    let mut url = start.clone();
    for _ in 0..6 {
        let mut request = Request::get(url.as_str()).timeout(15).limit(LIMIT);
        if url.scheme() == "http" {
            request = request.allow_http();
        }
        let reply = request.send().await.map_err(|error| Fault::titled("Download Failed", format!("{error}. Your configuration was not changed.")))?;
        if matches!(reply.status, 301 | 302 | 303 | 307 | 308) {
            let next = reply.header("location").and_then(|to| url.join(to).ok());
            // Only a server in the user's own network may lead to another one without https.
            url = next.filter(|next| allowed(next) && (next.scheme() == "https" || url.scheme() == "http")).ok_or_else(|| Fault::titled("Download Failed", "The server leads to an address that is not secure. Your configuration was not changed."))?;
            continue;
        }
        if matches!(reply.status, 401 | 403 | 404) {
            return Err(Fault::setup("Download Refused", format!("The server refused the subscription (HTTP {}). It may have expired: check the address in the extension settings. Your configuration was not changed.", reply.status)));
        }
        let kept = |fault: Fault| Fault { message: format!("{} Your configuration was not changed.", fault.message), ..fault };
        let reply = kit::accepted(reply, "The subscription server").map_err(kept)?;
        return String::from_utf8(reply.body).map_err(|_| not_clash("It is not a text."));
    }
    Err(Fault::titled("Download Failed", "The server redirects in circles. Your configuration was not changed."))
}

fn not_clash(why: &str) -> Fault {
    Fault::titled("Not a Clash Configuration", format!("The server sent something else than a Clash configuration. {why} Your configuration was not changed."))
}

/// The user's rules, from a file like {"rules": ["- DOMAIN-SUFFIX,example.com,DIRECT"]}.
fn own_rules(raw: &str) -> Result<Vec<String>, String> {
    let wrong = "The file with your rules has to look like this: {\"rules\": [\"- DOMAIN-SUFFIX,example.com,DIRECT\"]}";
    let file: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|_| wrong)?;
    if file.is_object() && file["rules"].is_null() {
        return Ok(vec![]);
    }
    let rules = file["rules"].as_array().ok_or(wrong)?;
    let rule = |rule: &Value| {
        let rule = rule.as_str()?.trim();
        let rule = rule.strip_prefix('-').unwrap_or(rule).trim();
        (!rule.is_empty() && rule.contains(',') && !rule.chars().any(char::is_control)).then(|| rule.to_owned())
    };
    rules.iter().map(|one| rule(one).ok_or_else(|| wrong.to_owned())).collect()
}

/// Checks the configuration and puts `own` in front of its rules, in the given order.
fn merged(config: &str, own: &[String]) -> Result<String, Fault> {
    let config = config.trim_start_matches('\u{feff}');
    let parsed: Yaml = serde_yaml::from_str(config).map_err(|_| not_clash("It is not valid YAML; some services have a special address for Clash."))?;
    if !parsed.is_mapping() || !["proxies", "proxy-providers", "proxy-groups"].iter().any(|name| parsed.get(name).is_some_and(|part| part.is_sequence() || part.is_mapping())) {
        return Err(not_clash("It contains no proxies; some services have a special address for Clash."));
    }
    if own.is_empty() {
        return Ok(config.to_owned());
    }
    let theirs = match parsed.get("rules") {
        Some(Yaml::Sequence(rules)) => rules.clone(),
        Some(Yaml::Null) => vec![],
        _ => return Err(Fault::titled("No Rules There", "The downloaded configuration has no rules, so yours cannot be added. Your configuration was not changed.")),
    };
    let cannot = || Fault::titled("Rules Not Added", "Your rules do not fit into the downloaded configuration. Your configuration was not changed.");
    let end = if config.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = String::with_capacity(config.len() + 100 * own.len());
    let mut lines = config.split_inclusive('\n').peekable();
    let mut added = false;
    while let Some(line) = lines.next() {
        let rest = line.strip_prefix("rules:").filter(|_| !added).map(str::trim);
        let Some(rest) = rest else {
            out.push_str(line);
            continue;
        };
        added = true;
        // An empty list can be written in the line itself. Other lists there are left alone.
        if !(rest.is_empty() || rest.starts_with('#') || rest == "[]") {
            return Err(cannot());
        }
        out.push_str("rules:");
        out.push_str(end);
        // The entries of a list have to stand below each other.
        let mut ahead = lines.clone();
        let first = ahead.find(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#')).filter(|line| line.trim_start().starts_with('-'));
        let indent = first.map_or("  ", |line| &line[..line.len() - line.trim_start().len()]);
        for rule in own {
            let plain = rule.starts_with(|c: char| c.is_alphanumeric()) && !rule.contains(": ") && !rule.contains(" #") && !rule.ends_with(':');
            let rule = if plain { rule.clone() } else { Value::from(rule.as_str()).to_string() };
            out.push_str(&format!("{indent}- {rule}{end}"));
        }
    }
    // Read the result again: it has to be the same configuration with more rules.
    let mut wanted = parsed;
    let rules = own.iter().cloned().map(Yaml::String).chain(theirs).collect();
    if let Some(place) = wanted.get_mut("rules") {
        *place = Yaml::Sequence(rules);
    }
    let result: Yaml = serde_yaml::from_str(&out).map_err(|_| cannot())?;
    if result == wanted { Ok(out) } else { Err(cannot()) }
}

/// The user's home folder. Test builds use only the folder the test names.
#[cfg(not(feature = "fixture-network"))]
fn home() -> Option<PathBuf> {
    dirs::home_dir()
}

#[cfg(feature = "fixture-network")]
fn home() -> Option<PathBuf> {
    std::env::var_os("TEZBAR_W17_HOME").map(PathBuf::from).filter(|home| home.is_absolute())
}

/// Writes beside the old file and swaps the two, so there is a whole file at any moment.
fn replace(file: &Path, content: &str) -> Result<(), String> {
    // The file may be a link into a folder that is kept in sync.
    let file = file.canonicalize().unwrap_or_else(|_| file.to_owned());
    let save = || -> std::io::Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(file.parent().unwrap_or(Path::new(".")))?;
        temp.write_all(content.as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist(&file)?;
        Ok(())
    };
    save().map_err(|_| "The new configuration could not be saved. The old one was not changed.".into())
}

async fn update(preferences: &Value) -> Result<(), Fault> {
    let Subscription { name, url } = subscription(text(preferences, "subscriptionUrl"))?;
    let chosen = &preferences["rules"];
    let chosen = chosen.as_str().or(chosen[0].as_str()).unwrap_or_default().trim().to_owned();
    let (own, folder) = kit::blocking(move || {
        let own = if chosen.is_empty() {
            vec![]
        } else {
            let small = fs::metadata(&chosen).is_ok_and(|file| file.is_file() && file.len() <= 1024 * 1024);
            let raw = small.then(|| fs::read_to_string(&chosen).ok()).flatten();
            own_rules(&raw.ok_or("The file with your rules cannot be read. Choose it again in the extension settings.")?)?
        };
        let folder = home().ok_or("Your home folder was not found")?.join(".config").join("clash");
        if !folder.is_dir() {
            return Err("Clash has no folder .config/clash in your home folder yet. Start Clash once, then try again.".into());
        }
        Ok((own, folder))
    })
    .await?;
    let config = download(&url).await?;
    let done = kit::blocking(move || {
        Ok(merged(&config, &own).and_then(|config| Ok(replace(&folder.join(format!("{name}.yaml")), &config)?)))
    });
    done.await?
}

pub async fn handle(_ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    update(&payload["preferences"]).await?;
    Ok(sdk::no_view("Subscription updated"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own() -> Vec<String> {
        own_rules(r#"{"rules": ["- DOMAIN-SUFFIX,пример.рф,DIRECT", "AND,((DOMAIN,a.example),(NETWORK,UDP)),REJECT", "- DOMAIN-KEYWORD,a #b,DIRECT"]}"#).unwrap()
    }

    #[test]
    fn a_subscription_has_a_name_and_an_address() {
        let one = subscription(" work.yaml | https://sub.example/x?token=a|b ").unwrap();
        assert_eq!((one.name.as_str(), one.url.as_str()), ("work", "https://sub.example/x?token=a|b"));
        assert!(subscription("local | http://127.0.0.1:25500/sub").is_ok());
        for bad in ["", "https://sub.example/secret", "../x | https://secret.example", "a/b | https://secret.example", "nul | https://secret.example", "Com1.x | https://secret.example", " | https://secret.example", "a | http://secret.example", "a | file:///secret", "a | secret"] {
            let fault = subscription(bad).unwrap_err();
            assert!(fault.settings && !fault.message.contains("secret"), "{bad}");
        }
    }

    #[test]
    fn own_rules_come_first_in_their_order() {
        let head = "# top\nproxies:\n  - {name: a, type: direct}\n";
        for (rules, indent) in [("rules:\n    - MATCH,DIRECT\n", "    "), ("rules: # list\n# note\n\n- MATCH,DIRECT\ndns: {}\n", ""), ("rules:\r\n  - MATCH,DIRECT", "  "), ("rules: []\n", "  "), ("rules:\n", "  ")] {
            let result = merged(&format!("{head}{rules}"), &own()).unwrap();
            assert!(result.starts_with(head), "{result}");
            assert!(result.contains(&format!("\n{indent}- DOMAIN-SUFFIX,пример.рф,DIRECT")), "{result}");
            let rules = serde_yaml::from_str::<Yaml>(&result).unwrap()["rules"].as_sequence().unwrap().clone();
            assert_eq!(rules[2].as_str(), Some("DOMAIN-KEYWORD,a #b,DIRECT"));
        }
        let plain = "proxies: []\n";
        assert_eq!(merged(plain, &[]).unwrap(), plain);
    }

    #[test]
    fn anything_else_is_refused() {
        let bomb = format!("proxies: []\nrules: {}", "[".repeat(100_000));
        for bad in ["", "<html>Sign in</html>", "dm1lc3M6Ly9hYmM=", "a: [", "- a", "port: 1\nrules: []", "proxies: 5", &bomb, "proxies: []\nproxies: []"] {
            assert!(merged(bad, &own()).is_err(), "{}", &bad[..bad.len().min(60)]);
        }
        for bad in ["proxies: []", "proxies: []\nrules: [\"MATCH,DIRECT\"]\n", "proxies: []\nrules: 5\n"] {
            assert!(merged(bad, &own()).unwrap_err().message.contains("not changed"), "{bad}");
        }
        for bad in ["", "[]", "{\"rules\": 5}", "{\"rules\": [5]}", "{\"rules\": [\"- a,b\\nport: 1\"]}", "{\"rules\": [\"-\"]}"] {
            assert!(own_rules(bad).is_err(), "{bad}");
        }
        assert!(own_rules("{}").unwrap().is_empty());
    }
}
