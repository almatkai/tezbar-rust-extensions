//! A short mail to one of the user's own addresses, over the mail server in the settings.
use crate::{kit::{self, array, text, After, App, Fault, Page, View}, smtp::{self, Account, Mail}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

struct Notes;

/// An address that cannot end a command or a header.
fn is_address(raw: &str) -> bool {
    let plain = raw.len() <= 254 && raw.bytes().all(|b| b.is_ascii_graphic() && !b"<>()[],;:\\\"".contains(&b));
    plain && raw.split_once('@').is_some_and(|(user, domain)| !user.is_empty() && !domain.contains('@') && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.'))
}

/// The entries of the setting as pairs of address and label. Commas and new lines are between them.
fn recipients(raw: &str) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = vec![];
    for entry in raw.split(['\n', ',']).map(str::trim).filter(|entry| !entry.is_empty()) {
        let named = entry.strip_suffix('>').and_then(|entry| entry.split_once('<'));
        let (name, address) = named.map_or(("", entry), |(name, address)| (name.trim().trim_matches('"').trim(), address.trim()));
        if !address.is_empty() && !all.iter().any(|(known, _)| known.eq_ignore_ascii_case(address)) {
            all.push((address.to_owned(), kit::line(if name.is_empty() { address } else { name })));
        }
    }
    all
}

struct Settings {
    account: Account,
    from: String,
    name: String,
    recipients: Vec<(String, String)>,
}

impl Settings {
    fn new(payload: &Value) -> Result<Self, Fault> {
        let pref = |name: &str| kit::pref(payload, name);
        let wrong = |title: &str, message: String| Err(Fault::setup(title, message));
        let host = pref("smtpHost");
        if host.is_empty() {
            return wrong("Mail Server Needed", "Enter the server, the port and your address in the extension settings.".into());
        }
        if host.len() > 253 || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:[]".contains(&b)) {
            return wrong("Check the SMTP Host", "It is only the name of the server, for example smtp.example.com.".into());
        }
        let Some(port) = pref("smtpPort").parse::<u16>().ok().filter(|port| *port > 0) else {
            return wrong("Check the SMTP Port", "The port is a number, usually 465 or 587.".into());
        };
        let starttls = match pref("encryption").as_str() {
            "ssl_tls" | "" => false,
            "starttls" => true,
            _ => return wrong("Encryption Needed", "This extension sends mail only over an encrypted connection. Choose SSL / TLS or STARTTLS in the extension settings.".into()),
        };
        let from = pref("senderEmail");
        if !is_address(&from) {
            return wrong("Check the Sender Email", "Enter your own address in the extension settings, for example me@example.com.".into());
        }
        let recipients = recipients(text(&payload["preferences"], "recipientList"));
        if recipients.is_empty() {
            return wrong("Recipient Needed", "Enter at least one address under Recipients in the extension settings.".into());
        }
        if let Some((bad, _)) = recipients.iter().find(|(address, _)| !is_address(address)) {
            return wrong("Check the Recipients", format!("“{}” is not a mail address.", kit::line(bad)));
        }
        // A password may begin or end with a space, so it is taken as it is.
        let password = text(&payload["preferences"], "smtpPassword").to_owned();
        Ok(Self { account: Account { host, port, starttls, user: pref("smtpUsername"), password }, from, name: pref("senderName"), recipients })
    }
}

impl App for Notes {
    fn home(&self, _payload: &Value) -> Value {
        json!({})
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let settings = Settings::new(payload)?;
        let first = settings.recipients.first().map(|(address, _)| address.clone()).unwrap_or_default();
        let last = kit::remembered(ctx, "recipient").await.filter(|last| settings.recipients.iter().any(|(address, _)| address == last));
        screen["selected"] = json!(last.unwrap_or(first));
        screen["recipients"] = json!(settings.recipients);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let all = array(&screen["recipients"]);
        let to = if all.len() > 1 {
            kit::field("Dropdown", "recipient", "Recipient", screen, screen["selected"].clone(), json!({"options": all}))
        } else {
            kit::describe("Recipient", all.first().and_then(|one| one[1].as_str()).unwrap_or_default())
        };
        let fields = vec![
            to,
            kit::input("subject", "Subject", screen, "", "Reminder"),
            kit::field("TextArea", "body", "Body", screen, json!(""), json!({"placeholder": "What you do not want to forget"})),
        ];
        Page::new("Mail to Self", kit::form(fields, vec![view.submit("Send Email", "send", Value::Null)]))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "send" {
            return Err(Fault::unknown());
        }
        kit::typed(screen, payload);
        let settings = Settings::new(payload)?;
        let wanted = Some(kit::entry(payload, "recipient")).filter(|wanted| !wanted.is_empty());
        let chosen = settings.recipients.iter().find(|(address, _)| wanted.is_none_or(|wanted| wanted == address));
        let (to, label) = chosen.cloned().ok_or_else(|| Fault::titled("Recipient Is Missing", "Choose a recipient, or check the extension settings."))?;
        let subject = Some(kit::entry(payload, "subject")).filter(|subject| !subject.is_empty()).unwrap_or("(no subject)").to_owned();
        let question = format!("To: {to}\nFrom: {}\nSubject: {}\nServer: {}", settings.from, kit::line(&subject), settings.account.host);
        if !kit::confirm(ctx, "Send this mail?", &question, "Send").await? {
            return Ok(After::Stay);
        }
        let body = text(&payload["formValues"], "body").to_owned();
        smtp::send(&settings.account, &Mail { from: settings.from, name: settings.name, to: to.clone(), subject, body }).await?;
        // The mail is on its way. A choice that was not kept is only chosen again.
        let _ = kit::remember(ctx, "recipient", json!(to)).await;
        Ok(After::Done("Sent".into(), label))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Notes, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipients_have_labels_and_appear_once() {
        let pair = |address: &str, label: &str| (address.to_owned(), label.to_owned());
        assert_eq!(recipients("a@x.org, \"Анна\" <b@x.org>\nA@X.org,, <c@x.org>,Z <>"), [pair("a@x.org", "a@x.org"), pair("b@x.org", "Анна"), pair("c@x.org", "c@x.org")]);
        assert!(recipients(" ,\n").is_empty());
    }

    #[test]
    fn addresses_cannot_carry_a_command() {
        assert!(is_address("a.b+c@mail.example.org"));
        for bad in ["", "a", "a@b", "@x.org", "a@x.org>\r\nRCPT TO:<e@x.org", "a b@x.org", "a@b@x.org", "а@x.org", "a@.org", "a@x."] {
            assert!(!is_address(bad), "{bad}");
        }
    }

    #[test]
    fn settings_have_to_be_complete_and_encrypted() {
        let with = |name: &str, value: &str| {
            let mut all = json!({"smtpHost": "smtp.x.org", "smtpPort": "587", "encryption": "starttls", "senderEmail": "me@x.org", "recipientList": "me@x.org", "smtpPassword": " p "});
            all[name] = json!(value);
            Settings::new(&json!({"preferences": all}))
        };
        let good = with("senderName", "Me").ok().unwrap();
        assert_eq!((good.account.port, good.account.starttls, good.account.password.as_str()), (587, true, " p "));
        for (name, value) in [("smtpHost", ""), ("smtpHost", "https://x.org"), ("smtpPort", "0"), ("smtpPort", "70000"), ("encryption", "none"), ("senderEmail", "me"), ("recipientList", ""), ("recipientList", "me@x.org, you")] {
            assert!(with(name, value).is_err_and(|fault| fault.settings), "{name} {value}");
        }
    }
}
