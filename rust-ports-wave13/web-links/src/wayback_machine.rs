//! Wayback Machine: open and save archived pages, and list what the archive holds for a site.
mod tab;

use crate::shared::{self, list, ACTION, MORE, REFRESH, RUN, SEARCH};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const ARCHIVE: &str = "https://web.archive.org";
const PAGE: usize = 20;
const MAX_ROWS: usize = 200;
const MAX_SAVES: usize = 50;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match (command, op) {
        ("open", RUN) => {
            let url = target(ctx, payload).await?;
            open_page(ctx, payload, &url).await
        }
        ("browser", RUN) => {
            let raw = tab::current().await?;
            let url = shared::web_url(&raw).ok_or("The current tab does not show a web page")?;
            open_page(ctx, payload, &url).await
        }
        ("save", RUN) => {
            let url = target(ctx, payload).await?;
            let title = "Save this page to the Internet Archive?";
            let note = format!("{}\n\nAnyone will be able to see the saved copy.", shared::brief(url.as_str()));
            if !shared::confirm(ctx, title, &note, "Save Page").await? {
                return Ok(sdk::no_view("Nothing was saved"));
            }
            save_page(&url).await.map(sdk::no_view)
        }
        ("saveMultiple", _) => save_many(ctx, op, payload, state).await,
        ("search-pages", _) => search_pages(ctx, op, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

/// The typed address, or else the first one in the text selected in another app.
async fn target(ctx: &ExtensionContext, payload: &Value) -> Result<Url, String> {
    let typed = ui::text(&payload["argumentValues"], "url").trim();
    if !typed.is_empty() {
        return shared::web_url(typed).ok_or_else(|| "That is not a web address. Try one like example.com.".into());
    }
    shared::hide_window(ctx).await;
    let selection = shared::selected_text(ctx).await.ok_or("Type a web address, or select one in another app first")?;
    shared::extract_urls(&selection, 1)
        .pop()
        .ok_or_else(|| "The selected text contains no web address".into())
}

fn view_url(view: &str, url: &Url) -> String {
    match view {
        "snapshot" => format!("{ARCHIVE}/web/{url}"),
        "web/urls" => format!("{ARCHIVE}/web/*/{url}*"),
        "web/collections/*" | "web/changes" | "details" | "web/sitemap" => format!("{ARCHIVE}/{view}/{url}"),
        _ => format!("{ARCHIVE}/web/*/{url}"),
    }
}

async fn open_page(ctx: &ExtensionContext, payload: &Value, url: &Url) -> CoreResult {
    let preferences = &payload["preferences"];
    let view = preferences["defaultView"].as_str().unwrap_or("snapshot");
    let mut link = view_url(view, url);
    if preferences["checkForSnapshots"] == true {
        let snapshot = latest_snapshot(url).await?.ok_or("The Wayback Machine has no copy of this page yet")?;
        if view == "snapshot" {
            link = snapshot;
        }
    }
    ui::open_url(ctx, &link).await?;
    Ok(sdk::no_view("Opened in the Wayback Machine"))
}

async fn latest_snapshot(url: &Url) -> Result<Option<String>, String> {
    let query = format!("https://archive.org/wayback/available?url={}", sdk::encode_component(url.as_str()));
    let reply = web::Request::get(query).timeout(20).json().await?;
    Ok(snapshot_link(&reply))
}

fn snapshot_link(reply: &Value) -> Option<String> {
    let closest = &reply["archived_snapshots"]["closest"];
    if closest["available"] == false {
        return None;
    }
    let mut link = Url::parse(closest["url"].as_str()?).ok()?;
    link.set_scheme("https").ok()?;
    (link.host_str() == Some("web.archive.org")).then(|| link.into())
}

/// Asks the archive to capture a page. The capture runs while the request is open.
async fn save_page(url: &Url) -> Result<&'static str, String> {
    let request = web::Request::get(format!("{ARCHIVE}/save/{url}")).timeout(150).limit(64 * 1024 * 1024);
    let reply = request.send().await?;
    match reply.status {
        300..=399 => Ok("Saved to the Wayback Machine"),
        // An ordinary page means that the capture was accepted and is still running.
        200..=299 => Ok("The Wayback Machine is saving the page"),
        429 => Err("The Wayback Machine accepts only a few saves per minute. Try again later.".into()),
        520..=530 => Err("The Wayback Machine could not reach that page".into()),
        _ => match reply.success() {
            Err(reason) => Err(reason),
            Ok(_) => Err("The Wayback Machine did not save the page".into()),
        },
    }
}

// --- Save several pages ---------------------------------------------------------------------

struct Save {
    url: Url,
    /// `None` until the archive has answered.
    result: Option<Result<&'static str, String>>,
}

/// Progress by session. Saving goes on between calls, so it cannot live in the session state.
fn jobs() -> MutexGuard<'static, HashMap<String, Vec<Save>>> {
    static JOBS: OnceLock<Mutex<HashMap<String, Vec<Save>>>> = OnceLock::new();
    JOBS.get_or_init(Default::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

async fn save_many(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let session = ui::text(payload, "sessionId").to_owned();
    match op {
        RUN => Ok(save_form(state, "", None)),
        REFRESH if jobs().contains_key(&session) => Ok(save_progress(state, &session)),
        "extension:dispose-session" => {
            jobs().remove(&session);
            Ok(sdk::unchanged())
        }
        ACTION => match ui::route(state, payload) {
            Some((verb, _)) if verb == "save" => {
                let text = ui::text(&payload["formValues"], "urls").to_owned();
                let urls = shared::extract_urls(&text, MAX_SAVES + 1);
                if urls.is_empty() {
                    return Ok(save_form(state, &text, Some("There is no web address in this text")));
                }
                if urls.len() > MAX_SAVES {
                    let error = format!("Save at most {MAX_SAVES} pages at a time");
                    return Ok(save_form(state, &text, Some(&error)));
                }
                let title = format!("Save {} to the Internet Archive?", pages(urls.len()));
                if !shared::confirm(ctx, &title, "Anyone will be able to see the saved copies.", "Save Pages").await? {
                    return Ok(sdk::unchanged());
                }
                start_saving(ctx, &session, urls)?;
                Ok(save_progress(state, &session))
            }
            Some((verb, _)) if verb == "retry" => {
                let failed: Vec<Url> = jobs()
                    .get(&session)
                    .map(|all| all.iter().filter(|s| matches!(s.result, Some(Err(_)))).map(|s| s.url.clone()).collect())
                    .unwrap_or_default();
                if !failed.is_empty() {
                    start_saving(ctx, &session, failed)?;
                }
                Ok(save_progress(state, &session))
            }
            Some((verb, url)) if verb == "open" => ui::open_url(ctx, url.as_str().unwrap_or_default()).await,
            Some((verb, url)) if verb == "copy" => {
                ui::copy_text(ctx, url.as_str().unwrap_or_default(), "Copied the archive link").await
            }
            Some((verb, _)) if verb == "form" => {
                // Leaving the list before it is done would lose track of pages still being saved.
                if jobs().get(&session).is_some_and(|all| all.iter().any(|s| s.result.is_none())) {
                    return Ok(ui::toast("Still saving", "Wait until every page is done", false));
                }
                jobs().remove(&session);
                Ok(save_form(state, "", None))
            }
            _ if jobs().contains_key(&session) => Ok(save_progress(state, &session)),
            _ => Ok(save_form(state, "", None)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

fn pages(count: usize) -> String {
    if count == 1 { "1 page".into() } else { format!("{count} pages") }
}

fn start_saving(ctx: &ExtensionContext, session: &str, urls: Vec<Url>) -> Result<(), String> {
    let queue = Arc::new(Mutex::new((0..urls.len()).collect::<std::collections::VecDeque<_>>()));
    jobs().insert(session.into(), urls.into_iter().map(|url| Save { url, result: None }).collect());
    // The archive turns away clients that start many captures at once.
    for _ in 0..2 {
        let (queue, session, background) = (queue.clone(), session.to_owned(), ctx.clone());
        ctx.spawn(async move {
            loop {
                let next = queue.lock().ok().and_then(|mut q| q.pop_front());
                let url = next.and_then(|i| Some((i, jobs().get(&session)?.get(i)?.url.clone())));
                let Some((index, url)) = url else { return };
                let result = save_page(&url).await;
                if let Some(entry) = jobs().get_mut(&session).and_then(|all| all.get_mut(index)) {
                    entry.result = Some(result);
                }
                let _ = background.invalidate();
            }
        })?;
    }
    Ok(())
}

fn save_form(state: &mut Value, text: &str, error: Option<&str>) -> Value {
    let mut view = ui::View::default();
    let submit = view.submit("Save Pages", "save", Value::Null);
    let mut field = json!({
        "id": "urls", "title": "Web addresses", "placeholder": "One address per line", "required": true, "value": text,
    });
    if let Some(error) = error {
        field["error"] = json!(error);
    }
    let root = ui::node(
        "Form",
        json!({"actionIds": [submit]}),
        vec![
            ui::node("Form.TextArea", field, vec![]),
            ui::node(
                "Form.Description",
                json!({"text": "Saved copies are public. Large lists take several minutes."}),
                vec![],
            ),
        ],
    );
    shared::finish(view, state, "Save Pages", root)
}

fn save_progress(state: &mut Value, session: &str) -> Value {
    let mut view = ui::View::default();
    let jobs = jobs();
    let all = jobs.get(session).map(Vec::as_slice).unwrap_or_default();
    let waiting = all.iter().filter(|s| s.result.is_none()).count();
    let failed = all.iter().filter(|s| matches!(s.result, Some(Err(_)))).count();
    let mut common = vec![];
    if waiting == 0 {
        if failed > 0 {
            common.push(view.action("Retry Failed Pages", "retry", Value::Null));
        }
        common.push(view.action("Save More Pages", "form", Value::Null));
    }
    let rows = all
        .iter()
        .enumerate()
        .map(|(index, save)| {
            let (note, mark) = match &save.result {
                None => (String::new(), "Waiting"),
                Some(Ok(text)) => ((*text).to_owned(), "Done"),
                Some(Err(reason)) => (reason.clone(), "Failed"),
            };
            let link = view_url("snapshot", &save.url);
            let ids = view.link_actions("Open in Wayback Machine", "Copy Archive Link", &link);
            ui::list_item(&format!("s{index}"), save.url.as_str(), &note, Some(mark), ids)
        })
        .collect();
    let title = if waiting > 0 {
        format!("Saving: {} left. Keep this list open.", pages(waiting))
    } else if failed > 0 {
        format!("Finished: {failed} of {} failed", pages(all.len()))
    } else {
        format!("Finished: {}", pages(all.len()))
    };
    let root = ui::node(
        "List",
        json!({"isLoading": waiting > 0, "actionIds": common, "searchBarPlaceholder": "Filter pages"}),
        vec![ui::section(&title, rows)],
    );
    shared::finish(view, state, "Save Pages", root)
}

// --- Search ---------------------------------------------------------------------------------

async fn search_pages(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN | SEARCH => {
            let text = ui::text(payload, "searchText").trim().to_owned();
            *state = json!({"text": text, "rows": []});
            if op == SEARCH && !text.is_empty() {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            fetch_first(state).await;
            Ok(results(state))
        }
        MORE => {
            let resume = ui::text(state, "resume").to_owned();
            if resume.is_empty() {
                return Ok(sdk::unchanged());
            }
            match captures(ui::text(state, "text"), &resume).await {
                Ok((rows, next)) => {
                    let mut all = list(&state["rows"]).to_vec();
                    all.extend(rows);
                    state["resume"] = if all.len() < MAX_ROWS { json!(next) } else { Value::Null };
                    all.truncate(MAX_ROWS);
                    state["rows"] = json!(all);
                    Ok(results(state))
                }
                Err(reason) => Ok(ui::toast("Could not load more pages", &reason, false)),
            }
        }
        ACTION => match ui::route(state, payload) {
            Some((verb, link)) if verb == "open" => ui::open_url(ctx, link.as_str().unwrap_or_default()).await,
            Some((verb, link)) if verb == "copy" => {
                ui::copy_text(ctx, link.as_str().unwrap_or_default(), "Copied to the clipboard").await
            }
            Some((verb, _)) if verb == "refresh" => {
                fetch_first(state).await;
                Ok(results(state))
            }
            _ => Ok(results(state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

async fn fetch_first(state: &mut Value) {
    let text = ui::text(state, "text").to_owned();
    state["error"] = Value::Null;
    state["rows"] = json!([]);
    state["resume"] = Value::Null;
    if shared::web_url(&text).is_none() {
        return;
    }
    match captures(&text, "").await {
        Ok((rows, next)) => {
            state["rows"] = json!(rows);
            state["resume"] = json!(next);
        }
        Err(reason) => state["error"] = json!(reason),
    }
}

/// One page of the index: the captured addresses below `prefix`, and where to go on.
async fn captures(prefix: &str, resume: &str) -> Result<(Vec<Value>, Option<String>), String> {
    let mut url = Url::parse(&format!("{ARCHIVE}/cdx/search/cdx")).map_err(|_| "Invalid address")?;
    url.query_pairs_mut()
        .append_pair("url", prefix)
        .append_pair("matchType", "prefix")
        .append_pair("collapse", "urlkey")
        .append_pair("output", "json")
        .append_pair("fl", "original,mimetype,timestamp,endtimestamp,groupcount,uniqcount")
        .append_pair("filter", "mimetype:text/html")
        .append_pair("limit", &PAGE.to_string())
        .append_pair("showResumeKey", "true");
    if !resume.is_empty() {
        url.query_pairs_mut().append_pair("resumeKey", resume);
    }
    let reply = web::Request::get(url).timeout(40).send().await?.success()?;
    if reply.text().trim().is_empty() {
        return Ok((vec![], None));
    }
    parse_captures(&reply.json()?)
}

/// The first row names the columns. With more to come, an empty row and the resume key end the list.
fn parse_captures(data: &Value) -> Result<(Vec<Value>, Option<String>), String> {
    let mut rows = data.as_array().ok_or("The Wayback Machine sent an unexpected answer")?.as_slice();
    let mut resume = None;
    if let [head @ .., gap, key] = rows {
        if list(gap).is_empty() && gap.is_array() {
            resume = key[0].as_str().map(str::to_owned);
            rows = head;
        }
    }
    let pages = rows
        .iter()
        .skip(1)
        .filter(|row| {
            let stamp = row[2].as_str().unwrap_or_default();
            row[0].is_string() && stamp.len() == 14 && stamp.bytes().all(|b| b.is_ascii_digit())
        })
        .cloned()
        .collect();
    Ok((pages, resume))
}

fn day(stamp: &str) -> String {
    match (stamp.get(..4), stamp.get(4..6), stamp.get(6..8)) {
        (Some(year), Some(month), Some(day)) => format!("{year}-{month}-{day}"),
        _ => "date unknown".into(),
    }
}

fn results(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let text = ui::text(state, "text").to_owned();
    let mut children = vec![];
    let refresh = view.action("Refresh", "refresh", Value::Null);
    for (index, row) in list(&state["rows"]).iter().enumerate() {
        let part = |i: usize| row[i].as_str().unwrap_or_default();
        let (original, first, last) = (part(0), part(2), part(3));
        let snapshot = format!("{ARCHIVE}/web/{first}/{original}");
        let mut ids = vec![view.action("Open Snapshot", "open", snapshot.as_str())];
        if part(5) != "1" {
            ids.push(view.action("Open Calendar", "open", format!("{ARCHIVE}/web/{first}*/{original}")));
        }
        ids.push(view.action("Copy Snapshot Link", "copy", snapshot));
        ids.push(view.action("Copy Original Address", "copy", original));
        let captures = format!("{} captures since {}", part(4), day(first));
        children.push(ui::list_item(
            &format!("p{index}"),
            &ui::clean_line(original, 1000),
            &captures,
            Some(&day(last)),
            ids,
        ));
    }
    if children.is_empty() {
        let (title, note) = match state["error"].as_str() {
            Some(reason) => ("Could not search the archive", reason),
            None if shared::web_url(&text).is_none() => {
                ("Type a web address", "For example example.com/blog, to list archived pages below it")
            }
            None => ("No archived pages", "The Wayback Machine has no web pages below this address"),
        };
        children.push(ui::empty("List.EmptyView", title, note, std::slice::from_ref(&refresh)));
    }
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "Type a web address", "searchText": text, "actionIds": [refresh],
            "__hasServerSearch": true, "filtering": false,
            "pagination": {"hasMore": state["resume"].is_string(), "pageSize": PAGE},
        }),
        children,
    );
    shared::finish(view, state, "Search Archived Pages", root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_view_has_its_own_address() {
        let url = Url::parse("https://example.com/a?b=1").unwrap();
        for (view, expected) in [
            ("snapshot", "/web/https://example.com/a?b=1"),
            ("web/*", "/web/*/https://example.com/a?b=1"),
            ("web/collections/*", "/web/collections/*/https://example.com/a?b=1"),
            ("web/changes", "/web/changes/https://example.com/a?b=1"),
            ("details", "/details/https://example.com/a?b=1"),
            ("web/sitemap", "/web/sitemap/https://example.com/a?b=1"),
            ("web/urls", "/web/*/https://example.com/a?b=1*"),
            ("", "/web/*/https://example.com/a?b=1"),
        ] {
            assert_eq!(view_url(view, &url), format!("{ARCHIVE}{expected}"));
        }
    }

    #[test]
    fn only_archive_links_count_as_snapshots() {
        let reply = |url: &str| json!({"archived_snapshots": {"closest": {"available": true, "url": url}}});
        assert_eq!(
            snapshot_link(&reply("http://web.archive.org/web/2020/https://a.com/?q=1")).as_deref(),
            Some("https://web.archive.org/web/2020/https://a.com/?q=1")
        );
        assert!(snapshot_link(&reply("https://evil.example/web/1/a")).is_none());
        assert!(snapshot_link(&json!({"archived_snapshots": {}})).is_none());
    }

    #[test]
    fn the_resume_key_is_not_a_page() {
        let head = json!(["original", "mimetype", "timestamp", "endtimestamp", "groupcount", "uniqcount"]);
        let page = json!(["http://a.com/", "text/html", "20200102030405", "20210102030405", "3", "2"]);
        let (rows, next) = parse_captures(&json!([head, page, [], ["KEY"]])).unwrap();
        assert_eq!((rows.len(), next.as_deref()), (1, Some("KEY")));
        let (rows, next) = parse_captures(&json!([head, page, ["broken"], 5])).unwrap();
        assert_eq!((rows.len(), next), (1, None));
        assert_eq!(parse_captures(&json!([])).unwrap().0.len(), 0);
        assert!(parse_captures(&json!({"a": 1})).is_err());
        assert_eq!(day("20200102030405"), "2020-01-02");
        assert_eq!(day("😀"), "date unknown");
    }
}
