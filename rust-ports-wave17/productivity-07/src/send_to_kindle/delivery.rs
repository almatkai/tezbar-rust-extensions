//! How books reach the Kindle: the saved settings, the sending itself, and the history of it.
use super::{book::{self, Book}, covers, mail::{self, Account}};
use crate::{files, kit::{self, array, text, Fault}, secrets};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, time::{Duration, SystemTime}};
use tezbar_extension_sdk::{read_store, ExtensionContext};
use url::Url;

const SETTINGS: &str = "settings";
const PASSWORD: &str = "smtp";
pub const HISTORY: &str = "history";
const MOST_ENTRIES: usize = 100;
const MOST_PICTURES: usize = 200;

pub const AMAZON: &str = "https://www.amazon.com/sendtokindle/email";
pub const GMAIL: &str = "https://support.google.com/mail/answer/7104828";
pub const APP_PASSWORDS: &str = "https://support.google.com/mail/answer/185833";

pub enum Way {
    App,
    Email(Account),
}

impl Way {
    /// The Kindle address, or nothing for the app.
    pub fn address(&self) -> &str {
        match self {
            Self::App => "",
            Self::Email(account) => &account.kindle,
        }
    }
}

fn account(values: &Value, password: String) -> Account {
    let field = |name: &str| text(values, name).trim().to_owned();
    Account {
        kindle: field("kindleEmail"),
        sender: field("senderEmail"),
        host: field("smtpHost"),
        port: field("smtpPort").parse().unwrap_or_default(),
        security: field("smtpSecurity"),
        user: field("smtpUsername"),
        password,
    }
}

/// The saved settings without the password.
pub async fn saved(ctx: &ExtensionContext) -> Result<Value, String> {
    read_store(ctx, SETTINGS).await
}

/// The way that was set up, if there is one.
pub async fn way(ctx: &ExtensionContext) -> Result<Option<Way>, Fault> {
    let saved = saved(ctx).await?;
    Ok(match text(&saved, "sendMethod") {
        "app" => Some(Way::App),
        "email" => {
            let secret = secrets::load(ctx, PASSWORD).await?;
            Some(Way::Email(account(&saved, text(&secret, "password").to_owned())))
        }
        _ => None,
    })
}

/// Addresses end up in the conversation with the mail server, so only plain ones are taken.
fn is_address(raw: &str) -> bool {
    let plain = raw.len() <= 254 && raw.bytes().all(|b| b.is_ascii_graphic() && !b"<>()[],;:\\\"".contains(&b));
    let parts = raw.split_once('@').filter(|(name, domain)| !name.is_empty() && !domain.contains('@'));
    plain && parts.is_some_and(|(_, domain)| domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.'))
}

/// What is wrong with the settings for e-mail, except the password.
fn mistakes(account: &Account) -> Vec<(&'static str, String)> {
    let one_word = |raw: &str| !raw.is_empty() && !raw.contains(|c: char| c.is_whitespace() || c.is_control() || c == '/');
    let checks = [
        ("kindleEmail", is_address(&account.kindle), "Enter the e-mail address of your Kindle"),
        ("senderEmail", is_address(&account.sender), "Enter the e-mail address you send from"),
        ("smtpHost", one_word(&account.host), "Enter the name of the mail server"),
        ("smtpPort", account.port > 0, "Enter a port from 1 to 65535"),
        ("smtpSecurity", ["ssl", "starttls", "none"].contains(&account.security.as_str()), "Choose the security"),
        ("smtpUsername", !account.user.is_empty() && !account.user.contains(char::is_control), "Enter the username"),
    ];
    checks.into_iter().filter(|(_, good, _)| !good).map(|(field, _, error)| (field, error.to_owned())).collect()
}

/// Checks the form, asks the mail server whether it would take a mail, and saves. Returns what to
/// say. Without a new password the saved one stays, but only for the same server and user.
pub async fn save(ctx: &ExtensionContext, screen: &mut Value, payload: &Value) -> Result<String, Fault> {
    let values = &payload["formValues"];
    if text(values, "sendMethod") == "app" {
        secrets::save(ctx, PASSWORD, json!({})).await?;
        store(ctx, json!({"sendMethod": "app"})).await?;
        return Ok("Articles go to the Send to Kindle app.".into());
    }
    let mut account = account(values, text(values, "smtpPassword").to_owned());
    let mut errors = mistakes(&account);
    if account.password.is_empty() {
        let (old, secret) = (saved(ctx).await?, secrets::load(ctx, PASSWORD).await.unwrap_or_default());
        if old["smtpHost"] == account.host.as_str() && old["smtpUsername"] == account.user.as_str() {
            account.password = text(&secret, "password").into();
        }
    }
    if account.password.is_empty() {
        errors.push(("smtpPassword", "Enter the password".into()));
    }
    if !errors.is_empty() {
        return Err(kit::invalid(screen, payload, &errors));
    }
    kit::typed(screen, payload);
    mail::test(&account).await?;
    secrets::save(ctx, PASSWORD, json!({"password": account.password})).await?;
    let settings = json!({
        "sendMethod": "email", "kindleEmail": account.kindle, "senderEmail": account.sender, "smtpHost": account.host,
        "smtpPort": account.port.to_string(), "smtpSecurity": account.security, "smtpUsername": account.user,
    });
    store(ctx, settings).await?;
    Ok(format!("The mail server accepts mail for {}.", account.kindle))
}

async fn store(ctx: &ExtensionContext, settings: Value) -> Result<(), String> {
    kit::change(ctx, SETTINGS, move |store| {
        *store = settings;
        Ok(())
    })
    .await
}

pub struct Parcel<'a> {
    pub url: &'a Url,
    /// The website, as the author of the book.
    pub site: &'a str,
    pub title: &'a str,
    pub markdown: &'a str,
    pub language: &'a str,
    pub cover: Option<Vec<u8>>,
    pub links: bool,
}

/// Where Amazon's own program is.
fn kindle_app(apps: &Value) -> Option<String> {
    let found = array(apps).iter().find(|app| {
        let name = text(app, "name").trim().to_lowercase();
        !text(app, "path").is_empty() && (name == "send to kindle" || name.starts_with("send to kindle for "))
    });
    found.map(|app| text(app, "path").to_owned())
}

/// Books that were handed to the app earlier. The newest stay, because the app may still read them.
fn sweep(folder: &Path) {
    let old = |entry: &std::fs::DirEntry| {
        let changed = entry.metadata().and_then(|data| data.modified()).unwrap_or_else(|_| SystemTime::now());
        entry.path().extension().is_some_and(|ending| ending == "epub") && changed.elapsed().is_ok_and(|age| age > Duration::from_secs(24 * 3600))
    };
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten().filter(old) {
        let _ = std::fs::remove_file(entry.path());
    }
}

pub fn folder(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("books")
}

/// Makes the book and sends it once. Returns a title and a message for the user.
pub async fn deliver(ctx: &ExtensionContext, way: &Way, parcel: Parcel<'_>) -> Result<(String, String), Fault> {
    // Mail servers refuse large mails, commonly those over 25 MB.
    let (app, room) = match way {
        Way::Email(_) => (String::new(), 16_000_000),
        Way::App => {
            let apps = ctx.host("host.apps.list", json!({})).await?;
            let missing = || Fault { link: Some(("Get Send to Kindle".into(), "https://www.amazon.com/sendtokindle".into())), ..Fault::titled("App Not Found", "Install Amazon's Send to Kindle app, or choose e-mail with “Set / Change Sending Method”.") };
            (kindle_app(&apps).ok_or_else(missing)?, 60_000_000)
        }
    };
    let mut wanted = book::pictures(parcel.markdown);
    let all = wanted.len();
    wanted.truncate(MOST_PICTURES);
    let fetched = covers::fetch_all(wanted.clone(), parcel.url, room).await;
    let pictures: Vec<_> = wanted.into_iter().zip(fetched).filter_map(|(address, picture)| Some((address, picture?))).collect();
    let missing = all - pictures.len();
    let cover = match parcel.cover {
        Some(bytes) => covers::as_cover(bytes).await,
        None => None,
    };
    let heading = matches!(way, Way::Email(_));
    let book = Book { title: parcel.title, author: parcel.site, language: parcel.language, markdown: parcel.markdown, links: parcel.links, heading, pictures, cover }.build()?;
    let (title, mut message) = match way {
        Way::Email(account) => {
            let file = format!("{}.epub", files::name(parcel.title, "Article"));
            mail::send(account, parcel.title, &file, &book).await.map_err(|failure| match failure {
                mail::Failure::NotSent(fault) => fault,
                mail::Failure::Unclear => Fault::titled("May Have Been Sent", "The connection ended before the mail server confirmed the mail. Look at your Kindle before you send it again."),
            })?;
            ("Sent to Kindle", format!("“{}” is on its way to {}.", parcel.title, account.kindle))
        }
        Way::App => {
            let folder = folder(ctx);
            let made = folder.clone();
            kit::blocking(move || std::fs::create_dir_all(&made).map(|()| sweep(&made))).await?.map_err(|_| "The folder for the books could not be created")?;
            let path = files::save(folder, parcel.title, "Article", ".epub", book).await?;
            let params = json!({"path": path.to_string_lossy(), "appPath": app});
            kit::effect(ctx, "host.shell.openWithApp", params, "The Send to Kindle app did not open the book").await?;
            ("Opened in Send to Kindle", format!("Finish sending “{}” in the app.", parcel.title))
        }
    };
    if missing > 0 {
        message += &format!(" {} could not be included.", kit::plural(missing, "picture"));
    }
    // The book is out: trouble with the history must not look as if it were not.
    if remember(ctx, parcel.url.as_str(), parcel.title).await.is_err() {
        message += " The history could not be saved.";
    }
    Ok((title.into(), message))
}

/// Puts an article on top of the history. Each address is in there once.
async fn remember(ctx: &ExtensionContext, url: &str, title: &str) -> Result<(), String> {
    let entry = json!({"url": url, "title": title, "timestamp": chrono::Utc::now().timestamp_millis()});
    kit::change(ctx, HISTORY, move |store| {
        let old = array(&store["entries"]).iter().filter(|old| old["url"] != entry["url"]).cloned();
        let entries: Vec<Value> = std::iter::once(entry.clone()).chain(old).take(MOST_ENTRIES).collect();
        *store = json!({"entries": entries});
        Ok(())
    })
    .await
}

/// Forgets one article, or all of them.
pub async fn forget(ctx: &ExtensionContext, url: Option<String>) -> Result<(), String> {
    kit::change(ctx, HISTORY, move |store| {
        let left: Vec<Value> = array(&store["entries"]).iter().filter(|entry| url.as_ref().is_some_and(|url| entry["url"] != url.as_str())).cloned().collect();
        *store = json!({"entries": left});
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_plain() {
        for good in ["reader@kindle.example", "first.last+x@mail.a.example"] {
            assert!(is_address(good), "{good}");
        }
        for bad in ["", "a", "a@b", "@a.example", "a@b@c.example", "a b@c.example", "a@c.example>\r\nDATA", "имя@a.example", "a@.example", "a@b."] {
            assert!(!is_address(bad), "{bad}");
        }
    }

    #[test]
    fn settings_are_checked() {
        let form = json!({"kindleEmail": " reader@kindle.example ", "senderEmail": "me@a.example", "smtpHost": "smtp.a.example", "smtpPort": "587", "smtpSecurity": "starttls", "smtpUsername": "me"});
        let good = account(&form, "x".into());
        assert_eq!((good.kindle.as_str(), good.port, mistakes(&good).len()), ("reader@kindle.example", 587, 0));
        let fields: Vec<&str> = mistakes(&account(&json!({"smtpPort": "70000", "smtpHost": "a b"}), String::new())).iter().map(|(field, _)| *field).collect();
        assert_eq!(fields, ["kindleEmail", "senderEmail", "smtpHost", "smtpPort", "smtpSecurity", "smtpUsername"]);
    }

    #[test]
    fn the_app_is_found_by_its_name() {
        let apps = json!([{"name": "Kindle", "path": "/k"}, {"name": "Send to Kindle", "path": ""}, {"name": "Send to Kindle for PC", "path": "/s"}]);
        assert_eq!(kindle_app(&apps).as_deref(), Some("/s"));
        assert!(kindle_app(&Value::Null).is_none());
    }

    #[test]
    fn only_old_books_are_swept() {
        let folder = tempfile::tempdir().unwrap();
        let old = folder.path().join("old.epub");
        std::fs::File::create(&old).unwrap().set_modified(SystemTime::now() - Duration::from_secs(48 * 3600)).unwrap();
        std::fs::write(folder.path().join("new.epub"), "").unwrap();
        sweep(folder.path());
        assert!(!old.exists() && folder.path().join("new.epub").exists());
    }
}
