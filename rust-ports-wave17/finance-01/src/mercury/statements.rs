//! Statements and Treasury documents: listing them and saving their PDFs in Downloads.
use super::{api::{self, Login, Mercury, Refusal}, logins};
use crate::{files, kit::{self, text, After, Fault, Page, Row, View}};
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::{Path, PathBuf}};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};
use url::Url;

/// Where each statement was saved, by its id.
const STORE: &str = "downloads";
const TREASURY: &str = "treasury:";
const LARGEST: usize = 40 * 1024 * 1024;

fn slim(row: &Value) -> Value {
    let pick = |a: &str, b: &str| ui::clean_line([text(row, a), text(row, b)].into_iter().find(|value| !value.is_empty()).unwrap_or_default(), 40);
    json!({
        "id": kit::id(&row["id"]), "start": pick("startDate", "periodStart"), "end": pick("endDate", "periodEnd"), "url": row["downloadUrl"], "type": ui::clean_line(text(row, "documentType"), 60),
        "ending": if row["endingBalance"].is_null() { Value::Null } else { json!(api::cents(&row["endingBalance"])) },
    })
}

/// The documents of one account.
async fn of_account(mercury: Mercury, login: &Login, id: &str, title: &str) -> Result<Value, Refusal> {
    let place = if title == "Treasury" { "treasury" } else { "account" };
    let mut rows: Vec<Value> = mercury.pages(&login.token, &format!("/{place}/{}/statements", api::segment(id)), "statements").await?.iter().map(slim).collect();
    rows.sort_by(|a, b| text(b, "start").cmp(text(a, "start")));
    Ok(json!({"id": id, "login": login.id, "owner": login.name, "title": title, "rows": rows}))
}

/// Statements of several accounts. One that fails does not hide the others.
async fn collect(mercury: Mercury, accounts: Vec<(Login, String, String)>) -> (Vec<Value>, Vec<Value>) {
    let answers = kit::fan_out(accounts, 6, |(login, id, title)| async move { of_account(mercury, &login, &id, &title).await.map_err(|refusal| refusal.json(&login, &format!("the statements for {title}"))) }).await;
    let (good, bad): (Vec<_>, Vec<_>) = answers.into_iter().partition(Result::is_ok);
    (good.into_iter().filter_map(Result::ok).collect(), bad.into_iter().filter_map(Result::err).collect())
}

/// The accounts of every login. Treasury is slow and only asked when it is chosen.
async fn bank(mercury: Mercury, logins: &[Login]) -> (Vec<Value>, Vec<Value>) {
    let answers = kit::fan_out(logins.to_vec(), 4, |login| async move {
        let answer = mercury.accounts(&login.token).await;
        (login, answer)
    })
    .await;
    let (mut accounts, mut failures) = (vec![], vec![]);
    for (login, answer) in answers {
        match answer {
            Ok(rows) => accounts.extend(rows.iter().map(|account| (login.clone(), kit::id(&account["id"]), api::label(account)))),
            Err(refusal) => failures.push(refusal.json(&login, "the accounts")),
        }
    }
    let (groups, more) = collect(mercury, accounts).await;
    failures.extend(more);
    (groups, failures)
}

async fn treasury(ctx: &ExtensionContext, mercury: Mercury, login: &Login) -> (Vec<Value>, Vec<Value>) {
    let known = logins::kept(ctx).await.remove(&login.id).and_then(|kept| kept.treasury);
    let accounts = match known {
        Some(accounts) => accounts,
        None => match mercury.treasury(&login.token).await {
            Ok(accounts) => accounts,
            Err(refusal) => return (vec![], vec![refusal.json(login, "Treasury")]),
        },
    };
    collect(mercury, accounts.iter().map(|account| (login.clone(), kit::id(&account["id"]), "Treasury".to_owned())).collect()).await
}

/// Saved files that are still where they were put.
async fn saved(ctx: &ExtensionContext) -> Result<Value, String> {
    let store = sdk::read_store(ctx, STORE).await?;
    let check = move || {
        let entries = store.as_object().into_iter().flatten();
        entries.filter(|(_, path)| path.as_str().is_some_and(|path| Path::new(path).is_file())).map(|(id, path)| (id.clone(), path.clone())).collect()
    };
    tokio::task::spawn_blocking(check).await.map(Value::Object).map_err(|_| "Looking for your files was interrupted".into())
}

pub async fn load(ctx: &ExtensionContext, mercury: Mercury, logins: Vec<Login>, screen: &mut Value) -> Result<(), Fault> {
    kit::set(screen, "copies", saved(ctx).await?);
    let kept = logins::kept(ctx).await;
    let has = |login: &Login| kept.get(&login.id).and_then(|kept| kept.treasury.as_ref()).is_some_and(|accounts| !accounts.is_empty());
    let filter = text(screen, "filter").to_owned();
    let chosen = filter.strip_prefix(TREASURY).and_then(|id| logins.iter().find(|login| login.id == id)).cloned();
    let offered: Vec<Value> = logins.iter().filter(|login| has(login) || Some(&login.id) == chosen.as_ref().map(|login| &login.id)).map(|login| json!({"id": login.id, "name": login.name})).collect();
    kit::set(screen, "treasuries", Value::Array(offered));
    kit::set(screen, "several", json!(logins.len() > 1));
    if let Some(login) = &chosen {
        let (groups, failures) = treasury(ctx, mercury, login).await;
        kit::set(screen, "treasury", json!({"login": login.id, "groups": groups, "failures": failures}));
        // The bank accounts are needed for the filter, but not again and again.
        if screen["groups"].is_array() {
            return Ok(());
        }
    }
    let (groups, failures) = bank(mercury, &logins).await;
    // A filter handed over may name an account that is gone.
    let known = filter.is_empty() || filter == "downloaded" || chosen.is_some() || !failures.is_empty() || groups.iter().any(|group| group["id"] == filter.as_str());
    if !known {
        kit::set(screen, "filter", json!(""));
    }
    kit::set(screen, "groups", Value::Array(groups));
    kit::set(screen, "failures", Value::Array(failures));
    Ok(())
}

/// Whether the filter names Treasury documents that were not fetched yet.
pub fn missing(screen: &Value) -> bool {
    text(screen, "filter").strip_prefix(TREASURY).is_some_and(|id| text(&screen["treasury"], "login") != id)
}

/// Groups and failures for the filter.
fn shown(screen: &Value) -> (&[Value], &[Value]) {
    let place = if text(screen, "filter").starts_with(TREASURY) { &screen["treasury"] } else { screen };
    (kit::array(&place["groups"]), kit::array(&place["failures"]))
}

/// "September 2026", "Trade Confirmation" or "Form 1099 · 2025".
fn title(statement: &Value) -> String {
    let start = text(statement, "start");
    let year = start.get(..4).unwrap_or_default();
    match text(statement, "type") {
        "" | "MonthlyStatement" => day(start).map_or_else(|| "Statement".into(), |day| day.format("%B %Y").to_string()),
        "TradeConfirmation" => "Trade Confirmation".into(),
        "FMV" => format!("Fair Market Value · {year}"),
        "SDIRA" => format!("Self-Directed IRA Statement · {year}"),
        other => format!("Form {other} · {year}"),
    }
}

/// The calendar day as Mercury means it, not moved into the user's time.
fn day(raw: &str) -> Option<chrono::NaiveDate> {
    raw.get(..10).and_then(|day| day.parse().ok())
}

fn range(statement: &Value) -> String {
    let ends = [text(statement, "start"), text(statement, "end")].map(|raw| day(raw).map(|day| day.format("%b %-d").to_string()));
    match ends {
        [Some(start), Some(end)] => format!("{start} – {end}"),
        _ => String::new(),
    }
}

/// "Mercury Checking 1234 2026-09".
fn file_name(account: &str, statement: &Value) -> String {
    let account = account.replace('•', "");
    let account = if account.starts_with("Mercury") { account } else { format!("Mercury {account}") };
    let kind = Some(text(statement, "type")).filter(|kind| !kind.is_empty() && *kind != "MonthlyStatement").map(|kind| format!(" {kind}")).unwrap_or_default();
    format!("{account} {}{kind}", text(statement, "start").get(..7).unwrap_or_default())
}

pub fn page(screen: &Value, view: &mut View) -> Page {
    let filter = text(screen, "filter");
    let several = screen["several"] == true;
    let named = |title: &str, owner: &str| if several { format!("{title} · {owner}") } else { title.to_owned() };
    let mut options = vec![(String::new(), "All Accounts".to_owned()), ("downloaded".into(), "Downloaded".into())];
    options.extend(kit::array(&screen["groups"]).iter().map(|group| (text(group, "id").to_owned(), named(text(group, "title"), text(group, "owner")))));
    options.extend(kit::array(&screen["treasuries"]).iter().map(|login| (format!("{TREASURY}{}", text(login, "id")), named("Treasury", text(login, "name")))));
    let menu = view.dropdown("Filter Statements", filter, "filter", options.iter().map(|(value, title)| (value.as_str(), title.as_str())));
    let (groups, failures) = shown(screen);
    let mut children = super::failures(failures, view);
    let (single, mut room) = (!matches!(filter, "" | "downloaded") && !filter.starts_with(TREASURY), 500usize);
    let refresh = kit::refresh(view);
    for group in groups.iter().filter(|group| !single || text(group, "id") == filter) {
        let all = kit::array(&group["rows"]);
        let rows: Vec<&Value> = all.iter().filter(|row| filter != "downloaded" || screen["copies"][text(row, "id")].is_string()).take(room).collect();
        room = room.saturating_sub(rows.len());
        if rows.is_empty() {
            continue;
        }
        let years: BTreeSet<&str> = all.iter().filter_map(|row| text(row, "start").get(..4)).collect();
        let id = text(group, "id");
        let batches: Vec<String> = years.into_iter().rev().take(15).map(|year| {
            let count = all.iter().filter(|row| text(row, "start").starts_with(year)).count();
            view.action(&format!("Download All of {year} ({})", kit::count(count, "Statement")), "year", json!({"group": id, "year": year}))
        }).collect();
        let heading = [named(text(group, "title"), text(group, "owner")), kit::count(rows.len(), "statement")].join(" · ");
        let items = rows.into_iter().map(|row| item(row, id, screen, &batches, &refresh, view)).collect();
        children.push(ui::section(&heading, items));
    }
    if children.is_empty() {
        let actions = vec![refresh];
        let (title, message) = if filter == "downloaded" { ("No Statements Downloaded Yet", "Statements you download will appear here.") } else { ("No Statements Yet", "Mercury issues a statement after each full month an account is open.") };
        children.push(ui::empty("List.EmptyView", title, message, &actions));
    }
    Page::new("Mercury Statements", kit::list(children, json!({"searchBarPlaceholder": "Search statements", "searchBarAccessory": menu})))
}

fn item(row: &Value, group: &str, screen: &Value, batches: &[String], refresh: &str, view: &mut View) -> Value {
    let id = text(row, "id");
    let place = json!({"group": group, "id": id});
    let copy = text(&screen["copies"], id);
    let mut actions = vec![view.action("Download Statement", "download", place.clone()), view.action("Open Statement PDF", "read", place)];
    if !copy.is_empty() {
        actions.push(view.action("Show in Folder", "reveal", copy));
    }
    actions.extend_from_slice(batches);
    actions.push(refresh.to_owned());
    let mut accessories = vec![kit::note(row["ending"].as_i64().map(|cents| format!("Ending {}", api::dollars(cents))).unwrap_or_default())];
    match text(row, "type") {
        "" | "MonthlyStatement" => {}
        "TradeConfirmation" => accessories.push(kit::tag("Trade", "blue")),
        _ => accessories.push(kit::tag("Tax Form", "orange")),
    }
    if !copy.is_empty() {
        accessories.push(kit::tag("Downloaded", "green"));
    }
    let year = text(row, "start").get(..4).unwrap_or_default().to_owned();
    Row { id: &format!("{group}-{id}"), title: &title(row), subtitle: &range(row), accessories, keywords: vec![year], actions, ..Row::default() }.build()
}

/// The only place the token may go to.
fn trusted(url: &Url) -> bool {
    url.scheme() == "https" && url.host_str() == Some("api.mercury.com") && url.port().is_none()
}

/// Loads a PDF. Mercury may send on to a storage service, which must not see the token.
async fn pdf(mercury: Mercury, login: &Login, address: &str) -> Result<Vec<u8>, String> {
    let mut url = Url::parse(address).map_err(|_| "Mercury gave no valid address for this statement")?;
    for _ in 0..5 {
        let request = Request::get(url.as_str()).limit(LARGEST).timeout(60);
        let request = if trusted(&url) { request.bearer(&login.token) } else { request };
        let reply = request.send().await?;
        // Never the address: a storage link is as good as a key.
        mercury.log(&format!("statement download -> {}", reply.status));
        if (300..400).contains(&reply.status) {
            let next = reply.header("location").and_then(|place| url.join(place).ok());
            url = next.ok_or("Mercury sent the download to nowhere")?;
            continue;
        }
        if !reply.ok() {
            return Err(if reply.status == 401 { "Mercury rejected the token. Update it in Manage Accounts.".into() } else { format!("The download was answered with HTTP {}. Try again later.", reply.status) });
        }
        return if reply.body.starts_with(b"%PDF") { Ok(reply.body) } else { Err("Mercury did not send a PDF. Try again later.".into()) };
    }
    Err("The download was sent from one address to the next".into())
}

struct Job {
    login: Login,
    account: String,
    statement: Value,
}

async fn fetch(mercury: Mercury, job: Job) -> Result<(String, PathBuf), String> {
    let bytes = pdf(mercury, &job.login, text(&job.statement, "url")).await?;
    let path = files::save(&file_name(&job.account, &job.statement), ".pdf", bytes).await?;
    Ok((text(&job.statement, "id").to_owned(), path))
}

/// Remembers where files were saved.
async fn note(ctx: &ExtensionContext, screen: &mut Value, new: Vec<(String, PathBuf)>) -> Result<(), String> {
    let new: Vec<(String, Value)> = new.into_iter().map(|(id, path)| (id, json!(path.to_string_lossy()))).collect();
    let added = new.clone();
    kit::change(ctx, STORE, move |store| {
        added.into_iter().for_each(|(id, path)| kit::set(store, &id, path));
        Ok(())
    })
    .await?;
    let mut copies = kit::take(screen, "copies");
    new.into_iter().for_each(|(id, path)| kit::set(&mut copies, &id, path));
    kit::set(screen, "copies", copies);
    Ok(())
}

pub async fn act(ctx: &ExtensionContext, mercury: Mercury, verb: &str, data: &Value, screen: &mut Value) -> Result<After, Fault> {
    let gone = || Fault::titled("Not Found", "This statement is no longer in the list. Refresh.");
    let group = shown(screen).0.iter().find(|group| group["id"] == data["group"]).ok_or_else(gone)?;
    let login = logins::one(ctx, text(group, "login")).await?;
    let account = text(group, "title").to_owned();
    let wanted = |row: &&Value| if verb == "year" { text(row, "start").starts_with(text(data, "year")) } else { row["id"] == data["id"] };
    let jobs: Vec<Job> = kit::array(&group["rows"]).iter().filter(wanted).map(|row| Job { login: login.clone(), account: account.clone(), statement: row.clone() }).collect();
    let name = jobs.first().map(|job| title(&job.statement)).ok_or_else(gone)?;
    if verb == "read" {
        let copy = text(&screen["copies"], text(data, "id")).to_owned();
        if !copy.is_empty() && Path::new(&copy).is_file() {
            ui::checked(sdk::open(ctx, &copy).await?, "No program could open the PDF")?;
            return Ok(After::Stay);
        }
    }
    let count = jobs.len();
    let (mut done, mut error) = (vec![], String::new());
    for answer in kit::fan_out(jobs, 4, move |job| fetch(mercury, job)).await {
        match answer {
            Ok(saved) => done.push(saved),
            Err(reason) => error = reason,
        }
    }
    let good = done.len();
    let first = done.first().map(|(_, path)| path.clone());
    note(ctx, screen, done).await?;
    if good < count {
        let title = if count == 1 { "Download Failed".to_owned() } else { format!("Downloaded {good} of {}", kit::count(count, "Statement")) };
        return Err(Fault::titled(&title, error));
    }
    if verb == "year" {
        return Ok(After::Said(format!("Downloaded {}", kit::count(count, "Statement")), "They are in Downloads".into()));
    }
    let path = first.ok_or_else(gone)?;
    if verb == "read" {
        ui::checked(sdk::open(ctx, &path.to_string_lossy()).await?, "The PDF is in Downloads, but no program could open it")?;
    }
    let file = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(After::Said(format!("Downloaded {name}"), file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_have_names() {
        let monthly = slim(&json!({"id": 5, "startDate": "2026-09-01T00:00:00Z", "endDate": "2026-09-30T00:00:00Z", "endingBalance": 0}));
        assert_eq!((title(&monthly), range(&monthly), &monthly["ending"]), ("September 2026".into(), "Sep 1 – Sep 30".into(), &json!(0)));
        assert_eq!((file_name("Mercury Checking ••1234", &monthly), file_name("Счёт", &monthly)), ("Mercury Checking 1234 2026-09".into(), "Mercury Счёт 2026-09".into()));
        let form = slim(&json!({"periodStart": "2025-01-01", "documentType": "1099"}));
        assert_eq!((title(&form), range(&form), file_name("Treasury", &form)), ("Form 1099 · 2025".into(), String::new(), "Mercury Treasury 2025-01 1099".into()));
        assert_eq!((title(&json!({"start": "ёё"})), file_name("A", &json!(null))), ("Statement".into(), "Mercury A ".into()));
    }

    #[test]
    fn the_token_goes_to_mercury_only() {
        let test = |raw: &str| trusted(&Url::parse(raw).unwrap());
        assert!(test("https://api.mercury.com/api/v1/x"));
        for bad in ["http://api.mercury.com/x", "https://api.mercury.com.evil.example/x", "https://api.mercury.com:8443/x", "https://app.mercury.com/x", "https://api.mercury.com@evil.example/"] {
            assert!(!test(bad), "{bad}");
        }
    }

    #[test]
    fn treasury_is_asked_once() {
        assert!(missing(&json!({"filter": "treasury:a"})) && missing(&json!({"filter": "treasury:a", "treasury": {"login": "b"}})));
        assert!(!missing(&json!({"filter": "treasury:a", "treasury": {"login": "a"}})) && !missing(&json!({"filter": "x"})));
    }
}
