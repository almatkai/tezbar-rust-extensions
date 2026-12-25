//! Two-factor codes: the accounts with their current codes, a backup file and its restoring.
//!
//! The secrets are kept by `secrets`. They never appear in a view, a notice or an error; only the
//! backup file, which the user asks for, contains them.
use crate::{
    secrets,
    shared::{self, blocking, entered, field, push, top, Step},
};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha1::Sha1;
use sha2::{Sha256, Sha512};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::Mutex,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::{form_urlencoded, Url};

const STORE: &str = "accounts";
const LARGEST_BACKUP: u64 = 5 * 1024 * 1024;
const ALGORITHMS: [&str; 3] = ["SHA1", "SHA256", "SHA512"];

// ---- Accounts ----

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Account {
    name: String,
    secret: String,
    period: u64,
    digits: u32,
    algorithm: String,
    /// When its code was last copied or pasted.
    #[serde(default)]
    used: i64,
}

/// The bytes of a base32 key. Spaces, dashes and padding are how services print it.
fn decode(secret: &str) -> Option<Vec<u8>> {
    let (mut out, mut buffer, mut bits) = (vec![], 0u32, 0u32);
    for c in secret.chars().filter(|c| !c.is_whitespace() && !matches!(c, '-' | '=')) {
        let digit = match c.to_ascii_uppercase() {
            letter @ 'A'..='Z' => u32::from(letter) - u32::from('A'),
            digit @ '2'..='7' => u32::from(digit) - u32::from('2') + 26,
            _ => return None,
        };
        buffer = (buffer << 5 | digit) & 0xfff;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from(buffer >> bits & 0xff).ok()?);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn sign<M: Mac + hmac::digest::KeyInit>(key: &[u8], counter: u64) -> Option<Vec<u8>> {
    let mut mac = <M as Mac>::new_from_slice(key).ok()?;
    mac.update(&counter.to_be_bytes());
    Some(mac.finalize().into_bytes().to_vec())
}

impl Account {
    /// Checks everything that comes from a form, a link or a backup.
    fn new(name: &str, secret: &str, period: u64, digits: u32, algorithm: &str) -> Result<Self, String> {
        let name = shared::show(&json!(name));
        if name.is_empty() {
            return Err("Enter a name for the account".into());
        }
        let secret: String = secret.chars().filter(|c| !c.is_whitespace() && !matches!(c, '-' | '=')).map(|c| c.to_ascii_uppercase()).collect();
        if secret.len() > 1024 || decode(&secret).is_none() {
            return Err("That secret is not valid. It has only the letters A to Z and the digits 2 to 7.".into());
        }
        if !(1..=3600).contains(&period) {
            return Err("The period must be between 1 and 3600 seconds".into());
        }
        if !(6..=8).contains(&digits) {
            return Err("A code has 6, 7 or 8 digits".into());
        }
        let algorithm = algorithm.replace('-', "").to_ascii_uppercase();
        if !ALGORITHMS.contains(&algorithm.as_str()) {
            return Err("The algorithm must be SHA1, SHA256 or SHA512".into());
        }
        Ok(Self { name, secret, period, digits, algorithm, used: 0 })
    }

    fn code(&self, time: i64) -> Option<String> {
        let key = decode(&self.secret)?;
        let counter = u64::try_from(time).ok()?.checked_div(self.period)?;
        let hash = match self.algorithm.as_str() {
            "SHA256" => sign::<Hmac<Sha256>>(&key, counter),
            "SHA512" => sign::<Hmac<Sha512>>(&key, counter),
            _ => sign::<Hmac<Sha1>>(&key, counter),
        }?;
        let start = usize::from(hash.last()? & 15);
        let bytes: [u8; 4] = hash.get(start..start + 4)?.try_into().ok()?;
        let number = (u32::from_be_bytes(bytes) & 0x7fff_ffff) % 10u32.checked_pow(self.digits)?;
        Some(format!("{number:0width$}", width = usize::try_from(self.digits).ok()?))
    }

    fn left(&self, time: i64) -> i64 {
        let period = i64::try_from(self.period).unwrap_or(30).max(1);
        period - time.rem_euclid(period)
    }

    fn url(&self) -> String {
        let label: String = form_urlencoded::byte_serialize(self.name.as_bytes()).collect::<String>().replace('+', "%20");
        format!("otpauth://totp/{label}?secret={}&algorithm={}&digits={}&period={}", self.secret, self.algorithm, self.digits, self.period)
    }
}

/// An account from an `otpauth://totp/…` link.
fn from_url(raw: &str) -> Result<Account, String> {
    let raw = raw.trim();
    if raw.starts_with("otpauth-migration:") {
        return Err("Export links of Google Authenticator hold several accounts and are not supported. Add each account with its own link or secret.".into());
    }
    let url = Url::parse(raw).ok().filter(|url| url.scheme() == "otpauth" && raw.len() <= 8192).ok_or("That is not an otpauth:// link")?;
    if !url.host_str().is_some_and(|host| host.eq_ignore_ascii_case("totp")) {
        return Err("Only links for time-based codes (otpauth://totp/…) are supported".into());
    }
    let value = |name: &str| url.query_pairs().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.into_owned());
    let path = url.path().strip_prefix('/').unwrap_or_default().replace('+', "%2B").replace('&', "%26");
    let label = form_urlencoded::parse(format!("l={path}").as_bytes()).next().map(|(_, label)| label.into_owned()).unwrap_or_default();
    let label = label.trim();
    let name = match value("issuer").map(|issuer| issuer.trim().to_owned()).filter(|issuer| !issuer.is_empty()) {
        Some(issuer) if label.is_empty() => issuer,
        Some(issuer) if !label.contains(':') => format!("{issuer}: {label}"),
        _ => label.to_owned(),
    };
    let period = value("period").map_or(Ok(30), |period| period.parse()).map_err(|_| "The period in that link is not a number")?;
    let digits = value("digits").map_or(Ok(6), |digits| digits.parse()).map_err(|_| "The number of digits in that link is not a number")?;
    let algorithm = value("algorithm").unwrap_or_else(|| "SHA1".into());
    Account::new(&name, &value("secret").ok_or("That link has no secret")?, period, digits, &algorithm)
}

/// The first of "name", "name (2)", "name (3)" … that no account has.
fn free_name(accounts: &[Account], name: &str) -> String {
    let taken = |name: &str| accounts.iter().any(|account| account.name == name);
    if !taken(name) {
        return name.to_owned();
    }
    let mut number = 2usize;
    while taken(&format!("{name} ({number})")) {
        number += 1;
    }
    format!("{name} ({number})")
}

#[derive(Debug, Default, PartialEq)]
struct Restored {
    added: usize,
    known: usize,
    unreadable: usize,
}

fn restore(accounts: &mut Vec<Account>, backup: &str) -> Restored {
    let mut result = Restored::default();
    for line in backup.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|line| !line.is_empty()) {
        let Ok(mut account) = from_url(line) else {
            result.unreadable += 1;
            continue;
        };
        // An earlier restore may have given the account a new name because of another one.
        let numbered = format!("{} (", account.name);
        if accounts.iter().any(|known| known.secret == account.secret && (known.name == account.name || known.name.starts_with(&numbered))) {
            result.known += 1;
            continue;
        }
        account.name = free_name(accounts, &account.name);
        accounts.push(account);
        result.added += 1;
    }
    result
}

// ---- Saved accounts ----

/// The accounts as last read, so that the list does not decrypt them every second.
static KNOWN: Mutex<Option<Vec<Account>>> = Mutex::new(None);

fn know(accounts: &[Account]) {
    if let Ok(mut known) = KNOWN.lock() {
        *known = Some(accounts.to_vec());
    }
}

fn read(store: &Value) -> Result<Vec<Account>, String> {
    match &store["accounts"] {
        Value::Null => Ok(vec![]),
        accounts => serde_json::from_value(accounts.clone()).map_err(|_| "The saved accounts are damaged".into()),
    }
}

async fn load(ctx: &ExtensionContext) -> Result<Vec<Account>, String> {
    if let Some(known) = KNOWN.lock().ok().and_then(|known| known.clone()) {
        return Ok(known);
    }
    let accounts = read(&secrets::load(ctx, STORE).await?)?;
    know(&accounts);
    Ok(accounts)
}

async fn change<T: Send + 'static>(ctx: &ExtensionContext, work: impl FnOnce(&mut Vec<Account>) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let (accounts, result) = secrets::update(ctx, STORE, move |store| {
        let mut accounts = read(store)?;
        let result = work(&mut accounts)?;
        *store = json!({"accounts": accounts});
        Ok((accounts, result))
    })
    .await?;
    know(&accounts);
    Ok(result)
}

async fn add(ctx: &ExtensionContext, account: Account) -> Result<(), String> {
    change(ctx, move |accounts| {
        if accounts.iter().any(|known| known.name == account.name) {
            return Err("There is already an account with that name".into());
        }
        accounts.push(account);
        Ok(())
    })
    .await
}

// ---- Screens ----

/// An action whose id stays the same while the list is redrawn every second, so that a key press
/// between two drawings is not lost.
fn steady(view: &mut ui::View, account: &str, title: &str, verb: &str) -> String {
    let mut hasher = DefaultHasher::new();
    account.hash(&mut hasher);
    let id = format!("{verb}-{:016x}", hasher.finish());
    view.routes.insert(id.clone(), json!({"verb": verb, "data": account}));
    view.actions.push(json!({"kind": "action", "id": id, "title": title}));
    id
}

/// "123 456"
fn spaced(code: &str) -> String {
    let (start, end) = code.split_at_checked(code.len() / 2).unwrap_or((code, ""));
    format!("{start} {end}")
}

async fn draw_list(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let mut accounts = match load(ctx).await {
        Ok(accounts) => accounts,
        Err(reason) => return Ok(shared::failed(state, "Your accounts could not be opened", &reason)),
    };
    let mut view = ui::View::default();
    let new = [steady(&mut view, "", "Add Account", "add"), steady(&mut view, "", "Add Account from URL", "add-url")];
    if accounts.is_empty() {
        let text = "Add an account with the secret or the otpauth:// link that the website shows.";
        return Ok(shared::notice(state, view, "No accounts yet", text, &new, None));
    }
    accounts.sort_by(|a, b| b.used.cmp(&a.used).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    let (now, paste_first) = (shared::now(), shared::preference(payload, "defaultAction") == "paste");
    let mut rows = vec![];
    for account in &accounts {
        let name = account.name.as_str();
        let mut actions = vec![steady(&mut view, name, "Copy Code", "code"), steady(&mut view, name, "Paste Code", "paste-code")];
        if paste_first {
            actions.reverse();
        }
        actions.extend(new.iter().cloned());
        actions.push(steady(&mut view, name, "Rename Account", "rename"));
        actions.push(steady(&mut view, name, "Remove Account", "remove"));
        let left = account.left(now);
        let facts = [format!("{} {left}s", if left <= 5 { "🔴" } else { "🟢" })];
        let code = account.code(now).map_or_else(|| "The secret is damaged".into(), |code| spaced(&code));
        rows.push(shared::row(name, name, &code, "🔑", &facts, &actions));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search accounts"}), rows);
    Ok(shared::finish(state, view, "2FA Codes", root))
}

fn draw_form(state: &mut Value, screen: &Value) -> Value {
    let mut view = ui::View::default();
    let (title, submit, fields) = match ui::text(screen, "form") {
        "url" => {
            let hint = "otpauth://totp/Example:me@example.com?secret=…";
            ("Add Account from URL", view.submit("Add Account", "save-url", Value::Null), vec![field("PasswordField", "url", "URL", "", hint)])
        }
        "rename" => {
            let name = ui::text(screen, "name");
            ("Rename Account", view.submit("Rename Account", "save-name", name), vec![field("TextField", "name", "Name", name, "")])
        }
        _ => (
            "Add Account",
            view.submit("Add Account", "save", Value::Null),
            vec![
                field("TextField", "name", "Name", "", "Example (me@example.com)"),
                field("PasswordField", "secret", "Secret", "", "The key that the website shows"),
                field("TextField", "period", "Period in Seconds", "30", "30"),
                shared::choice("digits", "Digits", "6", &[("6", "6"), ("7", "7"), ("8", "8")]),
                shared::choice("algorithm", "Algorithm", "SHA1", &[("SHA1", "SHA1"), ("SHA256", "SHA256"), ("SHA512", "SHA512")]),
            ],
        ),
    };
    shared::finish(state, view, title, shared::form(&[submit], fields))
}

async fn use_code(ctx: &ExtensionContext, name: String, paste: bool) -> Result<&'static str, String> {
    let accounts = load(ctx).await?;
    let account = accounts.iter().find(|account| account.name == name).ok_or("That account no longer exists")?;
    let code = account.code(shared::now()).ok_or("The secret of this account is damaged")?;
    if paste {
        shared::paste(ctx, &code).await?;
    } else {
        ui::copy_text(ctx, &code, "").await?;
    }
    // Only the order of the list depends on this, so a failure does not matter.
    let _ = change(ctx, move |accounts| {
        if let Some(account) = accounts.iter_mut().find(|account| account.name == name) {
            account.used = shared::now();
        }
        Ok(())
    })
    .await;
    Ok(if paste { "Code pasted" } else { "Code copied" })
}

async fn index(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:refresh-session" {
        // The list counts down; a form keeps what was entered.
        let listed = top(state).is_object() && !top(state)["form"].is_string();
        return if listed { draw_list(ctx, payload, state).await } else { Ok(sdk::unchanged()) };
    }
    let mut done = "";
    if let Step::Verb(verb, data) = match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => return Ok(reply),
        step => step,
    } {
        let name = data.as_str().unwrap_or_default().to_owned();
        match verb.as_str() {
            "add" => push(state, json!({"form": "new"})),
            "add-url" => push(state, json!({"form": "url"})),
            "rename" => push(state, json!({"form": "rename", "name": name})),
            "code" | "paste-code" => done = use_code(ctx, name, verb == "paste-code").await?,
            "save" => {
                let period = entered(payload, "period").parse().map_err(|_| "The period must be a number of seconds")?;
                let digits = entered(payload, "digits").parse().map_err(|_| "A code has 6, 7 or 8 digits")?;
                add(ctx, Account::new(&entered(payload, "name"), &entered(payload, "secret"), period, digits, &entered(payload, "algorithm"))?).await?;
                shared::pop(state);
                done = "Account added";
            }
            "save-url" => {
                add(ctx, from_url(&entered(payload, "url"))?).await?;
                shared::pop(state);
                done = "Account added";
            }
            "save-name" => {
                let new = shared::show(&json!(entered(payload, "name")));
                if new.is_empty() {
                    return Err("Enter a name for the account".into());
                }
                change(ctx, move |accounts| {
                    if new != name && accounts.iter().any(|account| account.name == new) {
                        return Err("There is already an account with that name".into());
                    }
                    accounts.iter_mut().find(|account| account.name == name).ok_or("That account no longer exists")?.name = new;
                    Ok(())
                })
                .await?;
                shared::pop(state);
                done = "Account renamed";
            }
            "remove" => {
                let text = "Its secret is deleted. Without another copy you can no longer make codes for this account.";
                if !shared::confirm(ctx, &format!("Remove “{}”?", shared::clip(&name, 80)), text, "Remove").await? {
                    return Ok(sdk::unchanged());
                }
                change(ctx, move |accounts| {
                    accounts.retain(|account| account.name != name);
                    Ok(())
                })
                .await?;
                done = "Account removed";
            }
            _ => {}
        }
    }
    let screen = top(state);
    let reply = if screen["form"].is_string() { draw_form(state, &screen) } else { draw_list(ctx, payload, state).await? };
    Ok(if done.is_empty() { reply } else { shared::say(reply, done) })
}

async fn backup(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if let Step::Verb(verb, data) = match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => return Ok(reply),
        step => step,
    } {
        match verb.as_str() {
            "reveal" => {
                shared::reveal(ctx, std::path::Path::new(data.as_str().unwrap_or_default())).await?;
                return Ok(sdk::unchanged());
            }
            "save" => {
                let folder = entered(payload, "folder");
                if !shared::expand_home(&folder).is_absolute() {
                    return Err("Enter the full path of a folder".into());
                }
                let accounts = load(ctx).await?;
                let text = "The file is not encrypted: whoever reads it can make your codes. Keep it in a safe place and delete it when you no longer need it.";
                if !shared::confirm(ctx, "Save your secrets to a file?", text, "Save Backup").await? {
                    return Ok(sdk::unchanged());
                }
                let lines: String = accounts.iter().map(|account| format!("{}\n", account.url())).collect();
                let name = chrono::Local::now().format("two-factor-codes-%Y-%m-%d-%H%M%S").to_string();
                let path = shared::save(&folder, &name, "txt", lines.into_bytes()).await?;
                push(state, json!({"path": path, "count": accounts.len()}));
            }
            _ => {}
        }
    }
    let screen = top(state);
    let mut view = ui::View::default();
    if let Some(path) = screen["path"].as_str() {
        let reveal = view.action("Show in Folder", "reveal", path);
        let count = shared::int(&screen["count"]).and_then(|count| usize::try_from(count).ok()).unwrap_or_default();
        let text = format!("# Backup saved\n\n{} in the file\n\n{}\n\nThe file is not encrypted. Keep it in a safe place.", shared::count(count, "account"), ui::escape_markdown(path));
        return Ok(shared::finish(state, view, "Backup 2FA Codes", shared::detail(&text, vec![], &[reveal])));
    }
    match load(ctx).await {
        Err(reason) => Ok(shared::failed(state, "Your accounts could not be opened", &reason)),
        Ok(accounts) if accounts.is_empty() => {
            let codes = view.action("Open 2FA Codes", "codes", Value::Null);
            Ok(shared::notice(state, view, "No accounts yet", "There is nothing to back up.", &[codes], None))
        }
        Ok(accounts) => {
            let submit = view.submit("Save Backup", "save", Value::Null);
            let fields = vec![
                field("TextField", "folder", "Folder", "~/Downloads", "Full path of a folder"),
                shared::remark("Accounts", &accounts.len().to_string()),
                shared::remark("Important", "The backup is a plain text file with all secrets. Anyone who can read it can make your codes."),
            ];
            Ok(shared::finish(state, view, "Backup 2FA Codes", shared::form(&[submit], fields)))
        }
    }
}

async fn restoring(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if let Step::Verb(verb, _) = match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => return Ok(reply),
        step => step,
    } {
        if verb == "restore" {
            let path = shared::picked(payload, "files").ok_or("Choose the backup file")?;
            let text = blocking(move || {
                let failed = |_| "That file could not be read".to_owned();
                if std::fs::metadata(&path).map_err(failed)?.len() > LARGEST_BACKUP {
                    return Err("That file is too large to be a backup".into());
                }
                String::from_utf8(std::fs::read(&path).map_err(failed)?).map_err(|_| "That file is not a backup of 2FA codes".into())
            })
            .await?;
            let result = change(ctx, move |accounts| {
                let result = restore(accounts, &text);
                if result.added + result.known == 0 { Err("That file has no 2FA accounts".into()) } else { Ok(result) }
            })
            .await?;
            push(state, json!({"added": result.added, "known": result.known, "unreadable": result.unreadable}));
        }
    }
    let screen = top(state);
    let mut view = ui::View::default();
    if screen["added"].is_u64() {
        let number = |name: &str| shared::int(&screen[name]).and_then(|n| usize::try_from(n).ok()).unwrap_or_default();
        let mut text = format!("# Backup restored\n\n{} added", shared::count(number("added"), "account"));
        if number("known") > 0 {
            text.push_str(&format!("\n\n{} already here", shared::count(number("known"), "account")));
        }
        if number("unreadable") > 0 {
            text.push_str(&format!("\n\n{} skipped, because Tezbar could not read them", shared::count(number("unreadable"), "line")));
        }
        let codes = view.action("Open 2FA Codes", "codes", Value::Null);
        return Ok(shared::finish(state, view, "Restore 2FA Codes", shared::detail(&text, vec![], &[codes])));
    }
    let submit = view.submit("Restore", "restore", Value::Null);
    let file = ui::node("Form.FilePicker", json!({"id": "files", "title": "Backup File", "allowMultipleSelection": false, "canChooseDirectories": false}), vec![]);
    let note = shared::remark("Accounts", "Accounts you already have stay as they are.");
    Ok(shared::finish(state, view, "Restore 2FA Codes", shared::form(&[submit], vec![file, note])))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:invoke-action" && ui::route(state, payload).is_some_and(|(verb, _)| verb == "codes") {
        ctx.host("host.window.launchCommand", json!({"commandName": "index", "launchContext": {}})).await?;
        return Ok(sdk::unchanged());
    }
    match command {
        "backup" => backup(ctx, op, payload, state).await,
        "restore" => restoring(ctx, op, payload, state).await,
        _ => index(ctx, op, payload, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(name: &str, secret: &str) -> Account {
        Account::new(name, secret, 30, 6, "SHA1").unwrap()
    }

    #[test]
    fn codes_match_the_published_examples() {
        // RFC 6238, appendix B. The keys are the digits 1234567890 repeated, in base32.
        let key = |length: usize| {
            let digits: Vec<u8> = b"1234567890".iter().copied().cycle().take(length).collect();
            let bits: String = digits.iter().map(|byte| format!("{byte:08b}")).collect();
            let letters = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
            bits.as_bytes().chunks(5).map(|five| {
                let five = format!("{:0<5}", std::str::from_utf8(five).unwrap());
                char::from(letters[usize::from_str_radix(&five, 2).unwrap()])
            }).collect::<String>()
        };
        for (algorithm, length, expected) in [
            ("SHA1", 20, ["94287082", "07081804", "14050471", "65353130"]),
            ("SHA256", 32, ["46119246", "68084774", "67062674", "77737706"]),
            ("SHA512", 64, ["90693936", "25091201", "99943326", "47863826"]),
        ] {
            let account = Account::new("a", &key(length), 30, 8, algorithm).unwrap();
            let codes = [59, 1_111_111_109, 1_111_111_111, 20_000_000_000].map(|time| account.code(time).unwrap());
            assert_eq!(codes, expected, "{algorithm}");
        }
    }

    #[test]
    fn keys_are_read_the_way_services_print_them() {
        assert_eq!(decode("JBSW Y3DP-EHPK 3PXP=").unwrap(), b"Hello!\xde\xad\xbe\xef");
        assert_eq!(decode("jbswy3dpehpk3pxp"), decode("JBSWY3DPEHPK3PXP"));
        for bad in ["", "=", "A", "JBSW1", "ключ", "JBSW!"] {
            assert_eq!(decode(bad), None, "{bad}");
        }
        assert_eq!(decode(&"A".repeat(4000)).map(|key| key.len()), Some(2500));
    }

    #[test]
    fn links_are_checked() {
        let found = from_url("otpauth://totp/ACME%20Co:john.doe@email.com?secret=HXDMVJECJJWSRB3HWIZR4IFUGFTMXBOZ&issuer=ACME%20Co&algorithm=sha-256&digits=8&period=60").unwrap();
        assert_eq!((found.name.as_str(), found.digits, found.period, found.algorithm.as_str()), ("ACME Co:john.doe@email.com", 8, 60, "SHA256"));
        assert_eq!(from_url("otpauth://totp/bob?secret=MFRGG&issuer=GitHub").unwrap().name, "GitHub: bob");
        assert_eq!(from_url("otpauth://totp/?secret=MFRGG&issuer=GitHub").unwrap().name, "GitHub");
        for bad in [
            "", "https://example.com", "otpauth://hotp/a?secret=MFRGG&counter=1", "otpauth://totp/a", "otpauth://totp/a?secret=!!", "otpauth://totp/?secret=MFRGG",
            "otpauth://totp/a?secret=MFRGG&digits=40", "otpauth://totp/a?secret=MFRGG&period=0", "otpauth://totp/a?secret=MFRGG&algorithm=MD5",
            "otpauth-migration://offline?data=AAAA",
        ] {
            assert!(from_url(bad).is_err(), "{bad}");
        }
        // The secret must not appear in what the user sees.
        assert!(!from_url("otpauth://totp/a?secret=MFRGG1").err().unwrap().contains("MFRGG1"));
    }

    #[test]
    fn a_backup_brings_everything_back() {
        let names = ["GitHub: bob", "a+b & c=d/е?#%", "🔐 Банк", "x:y"];
        let all: Vec<Account> = names.iter().map(|name| account(name, "MFRGG")).collect();
        let backup: String = all.iter().map(|account| account.url() + "\r\n").collect();
        let mut empty = vec![];
        assert_eq!(restore(&mut empty, &format!("\u{feff}{backup}\nnot a link\n")), Restored { added: 4, known: 0, unreadable: 1 });
        assert!(empty == all);
        assert_eq!(restore(&mut empty, &backup), Restored { added: 0, known: 4, unreadable: 0 });
        // Another secret under a known name is a second account, and only once.
        let other = account("x:y", "GEZDG").url();
        assert_eq!(restore(&mut empty, &other).added, 1);
        assert_eq!(restore(&mut empty, &other).known, 1);
        assert_eq!(empty.last().unwrap().name, "x:y (2)");
    }

    #[test]
    fn time_left_counts_down() {
        let account = account("a", "MFRGG");
        assert_eq!([account.left(0), account.left(29), account.left(30), account.left(-1)], [30, 1, 30, 1]);
        assert_eq!(account.code(-1), None);
        assert_eq!([spaced("123456"), spaced("1234567"), spaced("12345678")], ["123 456", "123 4567", "1234 5678"]);
    }
}
