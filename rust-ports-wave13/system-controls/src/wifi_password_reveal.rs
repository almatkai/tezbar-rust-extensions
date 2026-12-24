//! WiFi Password Reveal: saved networks, and the password of the one you open.
//!
//! A password is read only when asked for and is never kept: the session state holds the
//! network's name, and copying reads the password again.
use crate::shared::{blocking, with_notice};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

#[cfg(all(windows, feature = "fixture-network"))]
#[path = "wifi_password_reveal/fake.rs"]
mod system;
#[cfg(any(target_os = "macos", test))]
#[path = "wifi_password_reveal/macos.rs"]
mod macos;
/// Test builds use the same code with stand-ins for the system's programs and disks.
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(all(windows, not(feature = "fixture-network")))]
#[path = "wifi_password_reveal/windows.rs"]
mod system;

const ROW_LIMIT: usize = 500;

/// The macOS keychain only knows passwords.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, PartialEq)]
enum Key {
    Password(String),
    /// The network has no password.
    Open,
    /// Each person signs in with an account or a certificate.
    Enterprise,
    /// Saved, but Windows returned it encrypted.
    Hidden,
}

struct Network {
    security: String,
    key: Key,
}

impl Network {
    fn explanation(&self) -> &'static str {
        match self.key {
            Key::Password(_) => "",
            Key::Open => "This is an open network. It has no password.",
            Key::Enterprise => {
                "This network signs you in with an account or a certificate, so no shared password is saved."
            }
            Key::Hidden => {
                "The system does not show this password to your account. Start Tezbar as administrator and try again."
            }
        }
    }
}

/// Reads a Windows WLAN profile, the same document in every display language.
#[cfg(windows)]
fn parse_profile(xml: &str) -> Result<Network, String> {
    let document = roxmltree::Document::parse(xml)
        .map_err(|_| "The saved network's settings could not be read".to_string())?;
    let field = |name: &str| {
        document
            .descendants()
            .find(|node| node.tag_name().name() == name)
            .and_then(|node| node.text())
    };
    let authentication = field("authentication").unwrap_or_default();
    let encryption = field("encryption").unwrap_or_default();
    let enterprise = field("useOneX") == Some("true")
        || matches!(authentication, "WPA" | "WPA2" | "WPA3" | "WPA3ENT" | "WPA3ENT192");
    let key = match field("keyMaterial") {
        // Spaces belong to a password, so the text is taken as it is.
        Some(key) if field("protected") == Some("false") => Key::Password(key.into()),
        Some(_) => Key::Hidden,
        None if enterprise => Key::Enterprise,
        None if matches!(authentication, "open" | "OWE") && encryption != "WEP" => Key::Open,
        None => return Err("No password is saved for this network".into()),
    };
    let security = match authentication {
        "open" if encryption == "WEP" => "WEP",
        "open" => "Open",
        "shared" => "WEP (shared key)",
        "WPA" => "WPA Enterprise",
        "WPAPSK" => "WPA Personal",
        "WPA2" => "WPA2 Enterprise",
        "WPA2PSK" => "WPA2 Personal",
        "WPA3" | "WPA3ENT" | "WPA3ENT192" => "WPA3 Enterprise",
        "WPA3SAE" => "WPA3 Personal",
        "OWE" => "Enhanced Open",
        other => other,
    };
    Ok(Network { security: security.into(), key })
}

fn no_password(name: &str, network: Result<Network, String>) -> Result<String, String> {
    let network = network?;
    match network.key {
        Key::Password(key) => Ok(key),
        _ => Err(format!("{name}: {}", network.explanation())),
    }
}

async fn list(state: &mut Value) -> Value {
    state["network"] = Value::Null;
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let children = match blocking(system::networks).await {
        Err(error) => {
            vec![ui::empty("List.EmptyView", "Could not list saved networks", &error, &[refresh])]
        }
        Ok(names) if names.is_empty() => vec![ui::empty(
            "List.EmptyView",
            "No saved Wi-Fi networks",
            "Networks appear here after this computer has joined them.",
            &[refresh],
        )],
        Ok(names) => names
            .iter()
            .take(ROW_LIMIT)
            .map(|name| {
                let actions = vec![
                    view.action("Show Password", "show", name.as_str()),
                    view.action("Copy Password", "copy-password", name.as_str()),
                    view.action("Copy Network Name", "copy-name", name.as_str()),
                    refresh.clone(),
                ];
                ui::list_item(name, &ui::clean_line(name, 200), "", None, actions)
            })
            .collect(),
    };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search saved networks"}), children);
    let mut reply = view.finish(state, "Saved Wi-Fi Networks", root);
    reply["refreshMs"] = Value::Null;
    reply
}

async fn detail(state: &mut Value, name: String) -> Value {
    let wanted = name.clone();
    let network = blocking(move || system::network(&wanted)).await;
    let mut view = ui::View::default();
    let mut actions = vec![];
    let mut labels = vec![];
    let heading = ui::escape_markdown(&ui::clean_line(&name, 200));
    let body = match network {
        Ok(network) => {
            labels.push(("Security", network.security.clone()));
            match &network.key {
                Key::Password(key) => {
                    actions.push(view.action("Copy Password", "copy-password", name.as_str()));
                    labels.push(("Password length", format!("{} characters", key.chars().count())));
                    format!("**Password**\n\n{}", ui::escape_markdown(key))
                }
                _ => network.explanation().to_owned(),
            }
        }
        Err(error) => {
            actions.push(view.action("Try Again", "show", name.as_str()));
            format!("The password could not be read.\n\n{}", ui::escape_markdown(&error))
        }
    };
    actions.push(view.action("Copy Network Name", "copy-name", name.as_str()));
    actions.push(view.action("Back to Networks", "back", Value::Null));
    let back = view.callback("back", Value::Null);
    let mut root = ui::node(
        "Detail",
        json!({"markdown": format!("# {heading}\n\n{body}"), "actionIds": actions, "backActionId": back}),
        vec![],
    );
    let labels = labels
        .into_iter()
        .map(|(title, text)| {
            ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![])
        })
        .collect();
    root["metadata"] = ui::node("Detail.Metadata", json!({}), labels);
    state["network"] = name.into();
    let mut reply = view.finish(state, "Wi-Fi Password", root);
    reply["refreshMs"] = Value::Null;
    reply
}

async fn current(state: &mut Value) -> Value {
    match state["network"].as_str().map(str::to_owned) {
        Some(name) => detail(state, name).await,
        None => list(state).await,
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => Ok(list(state).await),
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else {
                return Ok(current(state).await);
            };
            let name = data.as_str().unwrap_or_default().to_owned();
            match verb.as_str() {
                "show" => Ok(detail(state, name).await),
                "copy-name" => ui::copy_text(ctx, &name, "Copied the network name").await,
                "copy-password" => {
                    let wanted = name.clone();
                    let network = blocking(move || system::network(&wanted)).await;
                    match no_password(&name, network) {
                        Ok(password) => ui::copy_text(ctx, &password, "Copied the Wi-Fi password").await,
                        Err(reason) => Ok(with_notice(current(state).await, Err(reason))),
                    }
                }
                _ => Ok(list(state).await),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn profile(security: &str) -> Result<Network, String> {
        parse_profile(&format!(
            r#"<?xml version="1.0"?>
<WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1"><name>Test</name>
<SSIDConfig><SSID><name>Test</name></SSID></SSIDConfig><MSM><security>{security}</security></MSM></WLANProfile>"#
        ))
    }

    #[cfg(windows)]
    fn auth(authentication: &str, encryption: &str, one_x: bool) -> String {
        format!("<authEncryption><authentication>{authentication}</authentication><encryption>{encryption}</encryption><useOneX>{one_x}</useOneX></authEncryption>")
    }

    #[cfg(windows)]
    fn shared(protected: bool, key: &str) -> String {
        format!("<sharedKey><keyType>passPhrase</keyType><protected>{protected}</protected><keyMaterial>{key}</keyMaterial></sharedKey>")
    }

    #[cfg(windows)]
    #[test]
    fn passwords_keep_every_character() {
        let xml = auth("WPA2PSK", "AES", false) + &shared(false, " a&amp;b&lt;c&gt; пароль 🙂 ");
        let network = profile(&xml).ok().unwrap();
        assert!(network.key == Key::Password(" a&b<c> пароль 🙂 ".into()));
        assert_eq!(network.security, "WPA2 Personal");
    }

    #[cfg(windows)]
    #[test]
    fn networks_without_a_readable_password_say_why() {
        let hidden = profile(&(auth("WPA3SAE", "AES", false) + &shared(true, "01000000D08C"))).ok().unwrap();
        assert!(hidden.key == Key::Hidden && hidden.explanation().contains("administrator"));
        assert!(profile(&auth("open", "none", false)).ok().unwrap().key == Key::Open);
        assert!(profile(&auth("WPA2", "AES", true)).ok().unwrap().key == Key::Enterprise);
        assert!(profile(&auth("open", "WEP", false)).is_err());
        assert!(parse_profile("not xml").is_err() && parse_profile("").is_err());
    }

    #[test]
    fn mac_output_is_parsed() {
        let ports = "Hardware Port: Ethernet\nDevice: en0\n\nHardware Port: Wi-Fi\nDevice: en1\nEthernet Address: aa\n";
        assert_eq!(macos::interface(ports), "en1");
        assert_eq!(macos::interface(""), "en0");
        assert_eq!(macos::interface("Hardware Port: Wi-Fi\nHardware Port: Other\nDevice: en7"), "en0");
        let saved = "Preferred networks on en1:\n\tHome\n\t  Кафе 🙂\n\n\tHome\n";
        assert_eq!(macos::saved(saved), ["Home", "  Кафе 🙂"]);
    }

    /// Asks Windows only whether the list can be read. It reads no key and prints no name.
    #[cfg(windows)]
    #[test]
    fn windows_answers_or_explains() {
        match system::networks() {
            Ok(names) => assert!(names.iter().all(|name| !name.is_empty())),
            Err(reason) => assert!(!reason.is_empty()),
        }
    }
}
