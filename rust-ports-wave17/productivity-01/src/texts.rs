//! Texts: starts a WhatsApp or Telegram chat, or an email in the mail service of your choice.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Mail services and the address of their compose window. The recipient goes to the end.
const SERVICES: [(&str, &str); 9] = [
    ("Gmail", "https://mail.google.com/mail/?view=cm&fs=1&tf=1&to="),
    ("Outlook", "https://outlook.live.com/owa/?path=/mail/action/compose&to="),
    ("Yahoo Mail", "https://compose.mail.yahoo.com/?to="),
    ("Yandex Mail", "https://mail.yandex.com/compose?to="),
    ("AOL Mail", "https://mail.aol.com/webmail-std/en-us/suite#/mail/compose-message?to="),
    ("Zoho Mail", "https://mail.zoho.com/mail/addressexists.do?to="),
    ("Mail.com", "https://mail.com/mail/addressexists.do?to="),
    ("Proton Mail", "https://mail.protonmail.com/compose?to="),
    ("iCloud Mail", "https://www.icloud.com/#mail?to="),
];

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let given = |name: &str| ui::text(&payload["argumentValues"], name).trim().to_owned();
    match (command, op) {
        ("whatsapp", "extension:run-command") => {
            let number = phone(&given("phone")).ok_or("Enter a phone number with its country code, for example +1 555 0100")?;
            ui::open_url(ctx, &format!("https://api.whatsapp.com/send?phone={number}")).await?;
            Ok(sdk::no_view("Opening WhatsApp"))
        }
        ("telegram", "extension:run-command") => {
            let name = telegram(&given("username")).ok_or("Enter a Telegram username: 4 to 32 letters, digits or underscores")?;
            ui::open_url(ctx, &format!("https://t.me/{name}")).await?;
            Ok(sdk::no_view("Opening Telegram"))
        }
        ("mail", "extension:run-command") => {
            let address = given("address");
            if !is_mail(&address) {
                return Err("Enter an email address, for example name@example.com".into());
            }
            state["address"] = json!(address);
            Ok(services(state))
        }
        ("mail", "extension:invoke-action") => match ui::route(state, payload) {
            Some((verb, name)) if verb == "write" => {
                let address = sdk::encode_component(ui::text(state, "address"));
                match SERVICES.iter().find(|(known, _)| name == *known) {
                    Some((_, start)) => ui::open_url(ctx, &format!("{start}{address}")).await,
                    None => {
                        // The kit opens only web links; this one was checked and encoded here.
                        ui::checked(sdk::open(ctx, &format!("mailto:{address}")).await?, "Tezbar could not open your mail app")?;
                        Ok(sdk::unchanged())
                    }
                }
            }
            _ => Ok(services(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

fn services(state: &mut Value) -> Value {
    let address = ui::text(state, "address").to_owned();
    let mut view = View::default();
    let names = std::iter::once("Default Mail App").chain(SERVICES.iter().map(|(name, _)| *name));
    let rows = names.map(|name| {
        let write = view.action("Write Email", "write", name);
        ui::list_item(name, name, "", None, vec![write])
    });
    let rows = rows.collect();
    let props = json!({"navigationTitle": "Mail", "searchBarPlaceholder": "Choose a mail service"});
    let root = ui::node("List", props, vec![ui::section(&format!("New email to {}", ui::clean_line(&address, 254)), rows)]);
    kit::show(view, state, "Mail", root)
}

/// The digits of a phone number. The longest international number has 15.
fn phone(raw: &str) -> Option<String> {
    let known = |c: char| c.is_ascii_digit() || c.is_whitespace() || matches!(c, '+' | '-' | '(' | ')' | '.' | '/' | '\u{2011}' | '\u{2013}');
    if !raw.chars().all(known) {
        return None;
    }
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.strip_prefix("00").unwrap_or(&digits);
    (5..=15).contains(&digits.len()).then(|| digits.to_owned())
}

/// The last part of a `t.me` link: a username, or a phone number that starts with "+".
fn telegram(raw: &str) -> Option<String> {
    let bare = ["https://t.me/", "http://t.me/", "t.me/", "@"].iter().find_map(|start| raw.strip_prefix(start)).unwrap_or(raw);
    if bare.starts_with('+') {
        return phone(bare).map(|digits| format!("+{digits}"));
    }
    let name = bare.trim_end_matches('/');
    let fits = (4..=32).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    (fits && name.starts_with(|c: char| c.is_ascii_alphabetic())).then(|| name.to_owned())
}

fn is_mail(address: &str) -> bool {
    let odd = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | ',' | ';' | '"' | '(' | ')');
    let Some((name, host)) = address.split_once('@') else { return false };
    let host_fits = !host.contains('@') && host.contains('.') && host.split('.').all(|part| !part.is_empty());
    address.len() <= 254 && !name.is_empty() && host_fits && !address.contains(odd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phone_numbers_keep_only_their_digits() {
        assert_eq!(phone("+7 (701) 555-01-02").as_deref(), Some("77015550102"));
        assert_eq!(phone("0049 30 555").as_deref(), Some("4930555"));
        for bad in ["", "+", "1234", "12345678901234567", "555&text=hi", "пять"] {
            assert_eq!(phone(bad), None, "{bad}");
        }
    }

    #[test]
    fn telegram_names_in_every_form() {
        for raw in ["durov", "@durov", "t.me/durov", "https://t.me/durov/"] {
            assert_eq!(telegram(raw).as_deref(), Some("durov"), "{raw}");
        }
        assert_eq!(telegram("+1 555 01 00").as_deref(), Some("+15550100"));
        for bad in ["", "@", "abc", "a/../b", "имя_имя", "a?start=1", "1name", "joinchat/abc"] {
            assert_eq!(telegram(bad), None, "{bad}");
        }
    }

    #[test]
    fn mail_addresses_cannot_carry_more_than_a_recipient() {
        for good in ["a@b.co", "first.last+tag@mail.example.org", "имя@пример.рф"] {
            assert!(is_mail(good), "{good}");
        }
        for bad in ["", "a", "@b.co", "a@b", "a@.co", "a@b.co,c@d.co", "a@b@c.co", "a b@c.co", "a@b.co\nBcc:x@y.zz"] {
            assert!(!is_mail(bad), "{bad}");
        }
    }
}
