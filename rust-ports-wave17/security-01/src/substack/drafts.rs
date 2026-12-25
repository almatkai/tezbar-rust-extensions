//! Substack accounts and what Substack's own editor does with drafts. Accounts have session
//! cookies, so they are kept encrypted. Nothing is sent twice: a request without an answer may
//! have created a draft.
use super::body;
use crate::{
    secrets,
    shared::{self, int, list, show},
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web::{Body, Request}};

const STORE: &str = "substack";
const LINKS: usize = 100;
pub const PAGE: i64 = 25;
const UNKNOWN: &str = "Substack sent an answer that Tezbar does not understand. Check your drafts in Substack.";

// ---- Accounts ----

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Account {
    pub id: String,
    pub label: String,
    /// The part before `.substack.com`.
    pub publication: String,
    pub session: String,
    pub connect: String,
}

/// A draft that Tezbar made or changed. Without `checked` its content was never confirmed.
#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Debug)]
#[serde(default)]
pub struct Link {
    pub account: String,
    pub id: i64,
    pub title: String,
    pub checked: bool,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Book {
    pub accounts: Vec<Account>,
    pub usual: String,
    pub links: Vec<Link>,
    /// The connection from the settings is taken over once, so that it can be removed for good.
    pub imported: bool,
}

impl Book {
    pub fn find(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|account| account.id == id)
    }

    /// The account to begin with: the chosen one, the default one, or the only one.
    pub fn first(&self, chosen: &str) -> Option<&Account> {
        self.find(chosen).or_else(|| self.find(&self.usual)).or_else(|| self.accounts.first().filter(|_| self.accounts.len() == 1))
    }

    fn put(&mut self, account: Account) {
        match self.accounts.iter_mut().find(|old| old.id == account.id) {
            Some(old) => {
                if old.publication != account.publication {
                    // They belong to the old publication.
                    self.links.retain(|link| link.account != account.id);
                }
                *old = account;
            }
            None => self.accounts.push(account),
        }
    }

    fn remember(&mut self, link: Link) {
        self.links.retain(|old| old.account != link.account || old.id != link.id);
        self.links.insert(0, link);
        self.links.truncate(LINKS);
    }
}

fn opened(value: &Value) -> Result<Book, String> {
    serde_json::from_value(value.clone()).map_err(|_| "The saved Substack accounts are damaged".into())
}

pub async fn book(ctx: &ExtensionContext) -> Result<Book, String> {
    opened(&secrets::load(ctx, STORE).await?)
}

async fn change(ctx: &ExtensionContext, work: impl FnOnce(&mut Book) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    secrets::update(ctx, STORE, move |value| {
        let mut book = opened(value)?;
        work(&mut book)?;
        *value = json!(book);
        Ok(())
    })
    .await
}

/// `name` from "name", "name.substack.com" or "https://name.substack.com/".
pub fn publication(input: &str) -> Result<String, String> {
    let lower = input.trim().to_lowercase();
    let host = lower.strip_prefix("https://").unwrap_or(&lower);
    let host = host.strip_suffix('/').unwrap_or(host);
    let name = host.strip_suffix(".substack.com").unwrap_or(host);
    let fits = !name.is_empty() && name.len() < 64 && !name.starts_with('-') && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if fits { Ok(name.to_owned()) } else { Err("Enter the Substack address of your publication, like name.substack.com, even when it has its own domain".into()) }
}

fn cookie(input: &str) -> Result<String, String> {
    let value = input.trim();
    let whole = value.starts_with("substack.sid=") || value.starts_with("connect.sid=");
    if value.is_empty() || whole || value.contains(';') || !value.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("Enter only the value of the session cookie, without its name and without other cookies".into());
    }
    Ok(value.to_owned())
}

/// Saves what was entered. Empty cookie fields keep the saved cookies, because those are never
/// shown again.
pub async fn save_account(ctx: &ExtensionContext, entered: Account) -> Result<(), String> {
    let publication = publication(&entered.publication)?;
    let session = if entered.session.is_empty() { String::new() } else { cookie(&entered.session)? };
    let connect = if entered.connect.is_empty() { String::new() } else { cookie(&entered.connect)? };
    let label = if entered.label.is_empty() { publication.clone() } else { shared::clip(&show(&json!(entered.label)), 80) };
    let fresh = shared::below(usize::MAX)?;
    change(ctx, move |book| {
        let old = book.find(&entered.id).cloned();
        if old.is_none() && !entered.id.is_empty() {
            return Err("This account was removed in the meantime".into());
        }
        let session = match &old {
            Some(old) if session.is_empty() => old.session.clone(),
            None if session.is_empty() => return Err("Enter the value of the session cookie substack.sid".into()),
            _ => session,
        };
        // A new session makes the old second cookie useless.
        let connect = match &old {
            Some(old) if connect.is_empty() && old.session == session => old.connect.clone(),
            _ => connect,
        };
        let id = old.map_or_else(|| format!("{fresh:x}"), |old| old.id);
        book.put(Account { id, label, publication, session, connect });
        Ok(())
    })
    .await
}

pub async fn remove_account(ctx: &ExtensionContext, id: String) -> Result<(), String> {
    change(ctx, move |book| {
        book.accounts.retain(|account| account.id != id);
        book.links.retain(|link| link.account != id);
        if book.usual == id {
            book.usual.clear();
        }
        Ok(())
    })
    .await
}

pub async fn choose_account(ctx: &ExtensionContext, id: String) -> Result<(), String> {
    change(ctx, move |book| {
        book.find(&id).ok_or("This account was removed in the meantime")?;
        book.usual = id;
        Ok(())
    })
    .await
}

/// Takes the connection from the command's settings over, once.
pub async fn import(ctx: &ExtensionContext, payload: &Value) -> Result<(), String> {
    let set = |name| shared::preference(payload, name);
    let (address, session, connect) = (set("publication"), set("sessionCookie"), set("connectCookie"));
    if address.is_empty() || session.is_empty() || book(ctx).await?.imported {
        return Ok(());
    }
    let wrong = |reason: String| format!("{reason} (extension settings)");
    let publication = publication(&address).map_err(wrong)?;
    let session = cookie(&session).map_err(wrong)?;
    let connect = if connect.is_empty() { String::new() } else { cookie(&connect).map_err(wrong)? };
    let id = format!("{:x}", shared::below(usize::MAX)?);
    change(ctx, move |book| {
        if !book.imported {
            book.imported = true;
            if book.accounts.is_empty() {
                book.usual.clone_from(&id);
            }
            book.accounts.push(Account { id, label: publication.clone(), publication, session, connect });
        }
        Ok(())
    })
    .await
}

// ---- Requests ----

impl Account {
    pub fn editor(&self, id: i64) -> String {
        format!("https://{}.substack.com/publish/post/{id}", self.publication)
    }

    async fn ask(&self, method: Method, path: &str, payload: Value) -> Result<Value, String> {
        let mut cookies = format!("substack.sid={}", self.session);
        if !self.connect.is_empty() {
            cookies.push_str(&format!("; connect.sid={}", self.connect));
        }
        let mut request = Request::new(method, format!("https://{}.substack.com/api/v1/{path}", self.publication)).header("Cookie", cookies).timeout(30);
        if !payload.is_null() {
            request = request.body(Body::Json(payload));
        }
        let reply = request.send().await?;
        match reply.status {
            200..=299 => reply.json().map_err(|_| UNKNOWN.into()),
            401 | 403 => Err("Substack refused the connection. Enter fresh session cookies in Manage Accounts, and check that you may write for this publication.".into()),
            404 => Err("Substack does not have this draft or publication".into()),
            429 => Err("Substack wants a pause. Try again in a few minutes.".into()),
            status => Err(format!("Substack answered with an error (HTTP {status}). Check your drafts before you try again.")),
        }
    }
}

// ---- Drafts ----

#[derive(Clone, Default, Debug, Deserialize, Serialize, PartialEq)]
pub struct Draft {
    pub id: i64,
    pub title: String,
    pub subtitle: String,
    /// The document as Substack sent it.
    pub body: String,
    pub changed: String,
    authors: Vec<Value>,
    section: Option<i64>,
}

/// What went wrong, and the draft that now exists in Substack in an unknown state.
pub struct Trouble {
    pub reason: String,
    pub draft: Option<i64>,
}

impl From<String> for Trouble {
    fn from(reason: String) -> Self {
        Self { reason, draft: None }
    }
}

fn positive(value: &Value) -> Option<i64> {
    value.as_i64().filter(|n| *n > 0)
}

fn document(text: &str) -> Option<Value> {
    serde_json::from_str::<Value>(text).ok().filter(|value| value["type"] == "doc")
}

/// The authors in the form in which they are saved again. Substack names them differently
/// depending on where the draft comes from.
fn authors(raw: &Value) -> Result<Vec<Value>, String> {
    for key in ["draft_bylines", "draftBylines", "publishedBylines"] {
        let all = list(&raw[key]);
        if all.is_empty() {
            continue;
        }
        let known = |author: &Value| {
            let id = positive(&author["id"])?;
            Some(if key == "draft_bylines" { author.clone() } else { json!({"id": id, "is_guest": key == "draftBylines" && author["is_guest"] == true}) })
        };
        return all.iter().map(known).collect::<Option<_>>().ok_or_else(|| UNKNOWN.into());
    }
    Ok(vec![])
}

fn read(raw: &Value, id: i64) -> Result<Draft, String> {
    if raw["id"] != id || raw["type"] != "newsletter" || raw["is_published"] != false {
        return Err("Only newsletter drafts that are not published yet can be edited here".into());
    }
    let words = |key: &str| match &raw[key] {
        Value::Null => Ok(String::new()),
        Value::String(text) => Ok(text.clone()),
        _ => Err(UNKNOWN.to_owned()),
    };
    let mut body = words("draft_body")?;
    if body.is_empty() {
        body = json!({"type": "doc", "content": []}).to_string();
    }
    document(&body).ok_or(UNKNOWN)?;
    let section = [&raw["draft_section_id"], &raw["section_id"]].into_iter().find(|value| !value.is_null());
    let section = section.map(|value| positive(value).ok_or(UNKNOWN)).transpose()?;
    Ok(Draft { id, title: words("draft_title")?, subtitle: words("draft_subtitle")?, body, changed: words("draft_updated_at")?, authors: authors(raw)?, section })
}

pub async fn load(account: &Account, id: i64) -> Result<Draft, String> {
    read(&account.ask(Method::GET, &format!("drafts/{id}"), Value::Null).await?, id)
}

/// Whether Substack has exactly this title, subtitle and body.
fn holds(draft: &Draft, title: &str, subtitle: &str, text: &str) -> bool {
    let same = || document(&draft.body).zip(document(text)).is_some_and(|(saved, sent)| body::same(&saved, &sent));
    draft.title == title && draft.subtitle == subtitle && (draft.body == text || same())
}

async fn remember(ctx: &ExtensionContext, account: &Account, id: i64, title: &str, checked: bool) -> Result<(), String> {
    let (account, title) = (account.clone(), shared::clip(&show(&json!(title)), 200));
    change(ctx, move |book| {
        if book.find(&account.id).is_none_or(|now| now.publication != account.publication) {
            return Err("The account was changed in the meantime".into());
        }
        book.remember(Link { account: account.id, id, title, checked });
        Ok(())
    })
    .await
}

fn unsure(id: i64) -> impl Fn(String) -> Trouble {
    move |reason| Trouble { reason, draft: Some(id) }
}

/// Creates a draft and checks that Substack kept all of it.
pub async fn create(ctx: &ExtensionContext, account: &Account, title: &str, subtitle: &str, markdown: &str) -> Result<i64, Trouble> {
    if markdown.trim().is_empty() {
        return Err("Enter some text for the draft".to_owned().into());
    }
    let text = body::from_markdown(markdown)?.to_string();
    let own = account.ask(Method::GET, "publication_user", Value::Null).await?;
    let author = positive(&own["pub_users"][0]["user_id"]).ok_or_else(|| "Substack did not say who writes for this publication. Check the publication and the cookies in Manage Accounts.".to_owned())?;
    let authors = json!([{"id": author, "is_guest": false}]);
    let first = json!({"draft_title": title, "draft_subtitle": subtitle, "draft_bylines": authors, "type": "newsletter"});
    let made = account.ask(Method::POST, "drafts", first).await?;
    let id = positive(&made["id"]).ok_or_else(|| UNKNOWN.to_owned())?;
    // Before anything else can fail.
    remember(ctx, account, id, title, false).await.map_err(unsure(id))?;
    let whole = json!({"draft_title": title, "draft_subtitle": subtitle, "draft_body": text, "draft_bylines": authors, "detect_language": true});
    account.ask(Method::PUT, &format!("drafts/{id}"), whole).await.map_err(unsure(id))?;
    confirm(ctx, account, id, (title, subtitle, &text)).await?;
    Ok(id)
}

async fn confirm(ctx: &ExtensionContext, account: &Account, id: i64, wanted: (&str, &str, &str)) -> Result<(), Trouble> {
    let saved = load(account, id).await.map_err(unsure(id))?;
    if !holds(&saved, wanted.0, wanted.1, wanted.2) {
        return Err(unsure(id)("Substack did not keep everything as it was sent".into()));
    }
    remember(ctx, account, id, wanted.0, true).await.map_err(unsure(id))
}

/// Saves a changed draft, unless somebody else changed it since it was loaded.
pub async fn save(ctx: &ExtensionContext, account: &Account, old: &Draft, title: &str, subtitle: &str, text: &str) -> Result<(), Trouble> {
    let now = load(account, old.id).await?;
    if (&now.title, &now.subtitle, &now.body, &now.changed) != (&old.title, &old.subtitle, &old.body, &old.changed) {
        return Err("This draft was changed in Substack in the meantime. Reload it before you save.".to_owned().into());
    }
    remember(ctx, account, old.id, title, false).await?;
    let whole = json!({
        "draft_title": title, "draft_subtitle": subtitle, "draft_body": text, "draft_bylines": now.authors,
        "draft_section_id": now.section, "section_chosen": now.section.is_some(), "detect_language": true,
    });
    account.ask(Method::PUT, &format!("drafts/{}", old.id), whole).await.map_err(unsure(old.id))?;
    confirm(ctx, account, old.id, (title, subtitle, text)).await
}

/// One page of the unpublished newsletters, and where the next one starts.
pub async fn page(account: &Account, offset: i64) -> Result<(Vec<Value>, Option<i64>), String> {
    let path = format!("post_management/drafts?offset={offset}&limit={PAGE}&order_by=draft_updated_at&order_direction=desc");
    drafts(&account.ask(Method::GET, &path, Value::Null).await?, offset)
}

fn drafts(raw: &Value, offset: i64) -> Result<(Vec<Value>, Option<i64>), String> {
    let all = raw["posts"].as_array().ok_or(UNKNOWN)?;
    let kept = all.iter().filter(|post| post["is_published"] == false && post["type"] == "newsletter").filter_map(|post| {
        let title = show(&post["draft_title"]);
        Some(json!({
            "id": positive(&post["id"])?, "title": if title.is_empty() { "Untitled draft" } else { &title },
            "subtitle": show(&post["draft_subtitle"]), "changed": ui::text(post, "draft_updated_at"),
        }))
    });
    let next = offset + int(&raw["limit"]).filter(|limit| *limit > 0).unwrap_or(PAGE);
    let more = !all.is_empty() && int(&raw["total"]).is_some_and(|total| next < total);
    Ok((kept.collect(), more.then_some(next)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_substack_addresses_get_a_cookie() {
        for good in ["name", " Name.substack.com ", "https://name.substack.com/", "https://name.substack.com"] {
            assert_eq!(publication(good).as_deref(), Ok("name"), "{good}");
        }
        for bad in ["", "name.com", "http://name.substack.com", "https://name.substack.com/p/x", "a.b.substack.com", "name.substack.com@evil.com", "https://evil.com/.substack.com", "имя", "-a", "a b", "name:80"] {
            assert!(publication(bad).is_err(), "{bad}");
        }
        assert_eq!(cookie(" s%3Aabc.def ").as_deref(), Ok("s%3Aabc.def"));
        for bad in ["", "substack.sid=x", "a; b=c", "a b", "a\r\nX: y", "я"] {
            assert!(cookie(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn links_follow_their_account() {
        let account = |publication: &str| Account { id: "1".into(), publication: publication.into(), ..Account::default() };
        let link = |id, checked| Link { account: "1".into(), id, title: "T".into(), checked };
        let mut book = Book::default();
        book.put(account("a"));
        book.remember(link(5, false));
        book.remember(link(6, false));
        book.remember(link(5, true));
        assert_eq!(book.links, [link(5, true), link(6, false)]);
        book.put(account("a"));
        assert_eq!((book.links.len(), book.accounts.len()), (2, 1));
        assert_eq!(book.first("none").map(|a| a.id.as_str()), Some("1"));
        book.put(account("b"));
        assert!(book.links.is_empty());
        assert!(opened(&json!({})).is_ok() && opened(&json!({"accounts": 5})).is_err());
    }

    #[test]
    fn a_draft_is_read_whole_or_not_at_all() {
        let mut raw = json!({"id": 7, "type": "newsletter", "is_published": false, "draft_title": "T", "draft_body": null, "draftBylines": [{"id": 3, "name": "x"}], "section_id": 4});
        let draft = read(&raw, 7).unwrap();
        assert_eq!((draft.title.as_str(), draft.section, &draft.authors), ("T", Some(4), &vec![json!({"id": 3, "is_guest": false})]));
        let empty = json!({"type": "doc"}).to_string();
        assert!(holds(&draft, "T", "", &empty) && !holds(&draft, "T", "x", &empty) && !holds(&draft, "T", "", "x"));
        assert!(read(&raw, 8).is_err());
        for (key, bad) in [("is_published", json!(true)), ("type", json!("podcast")), ("draft_body", json!("{}")), ("draft_title", json!(5)), ("section_id", json!("x")), ("draftBylines", json!([{"id": "x"}]))] {
            let kept = raw[key].take();
            raw[key] = bad;
            assert!(read(&raw, 7).is_err(), "{key}");
            raw[key] = kept;
        }
        assert!(read(&Value::Null, 7).is_err());
    }

    #[test]
    fn pages_skip_what_is_no_draft() {
        let post = |id: i64, published: bool, kind: &str| json!({"id": id, "is_published": published, "type": kind, "draft_title": " ", "draft_updated_at": "2026-12-01T10:00:00Z"});
        let raw = json!({"posts": [post(1, false, "newsletter"), post(2, true, "newsletter"), post(3, false, "podcast"), {"id": "x", "is_published": false, "type": "newsletter"}, null], "limit": 25, "total": 30});
        let (rows, next) = drafts(&raw, 0).unwrap();
        assert_eq!((rows.len(), &rows[0]["title"], next), (1, &json!("Untitled draft"), Some(25)));
        assert_eq!(drafts(&raw, 25).unwrap().1, None);
        assert_eq!(drafts(&json!({"posts": [], "total": 99}), 0).unwrap().1, None);
        assert!(drafts(&json!({"error": "x"}), 0).is_err());
    }
}
