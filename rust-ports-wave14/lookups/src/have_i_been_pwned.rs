//! Have I Been Pwned: breaches of an email address, and whether a password has leaked. Of a
//! password only the first five characters of its SHA-1 hash leave this process.
use crate::html;
use crate::shared::{self, list, ACT, MORE, PAGE, RUN, SEARCH};
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://haveibeenpwned.com";
const KEY_PAGE: &str = "https://haveibeenpwned.com/API/Key";
const HISTORY: &str = "history";
const KEPT: usize = 50;

fn is_email(text: &str) -> bool {
    let Some((name, host)) = text.split_once('@') else { return false };
    let plain = !text.chars().any(|c| c.is_whitespace() || c.is_control());
    let dotted = host.split_once('.').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty());
    plain && !name.is_empty() && dotted && !host.contains('@') && text.len() <= 320
}

fn fingerprint(password: &str) -> String {
    Sha1::digest(password.as_bytes()).iter().map(|byte| format!("{byte:02X}")).collect()
}

/// How often a hash was seen. Padding lines have the count 0.
fn seen(range: &str, suffix: &str) -> u64 {
    let found = range.lines().filter_map(|line| line.trim().split_once(':')).find(|(hash, _)| *hash == suffix);
    found.and_then(|(_, count)| count.parse().ok()).unwrap_or(0)
}

/// An unsuccessful answer in words. `key`: the user has to look at the API key.
fn problem(reply: &web::Reply) -> Value {
    match reply.status {
        400 => json!({"error": "The service did not accept the request. Check what you typed."}),
        401 => json!({"error": "The service rejected your API key. Check it in the extension settings.", "key": true}),
        403 => json!({"error": "The service refused the request. Check that your API key is active.", "key": true}),
        429 => match reply.header("retry-after").and_then(|s| s.trim().parse::<u32>().ok()) {
            Some(seconds) => json!({"error": format!("Too many requests. Try again in {seconds} seconds.")}),
            None => json!({"error": "Too many requests. Try again in a moment."}),
        },
        500..=599 => json!({"error": format!("The service is having problems (HTTP {}). Try again later.", reply.status)}),
        status => json!({"error": format!("The service returned HTTP {status}")}),
    }
}

async fn find_breaches(email: &str, key: &str) -> Value {
    if !is_email(email) {
        return json!({"error": "This is not an email address."});
    }
    if key.trim().is_empty() {
        return json!({"error": "Searching by email needs an API key. Get one from Have I Been Pwned and add it in the extension settings.", "key": true});
    }
    let account = sdk::encode_component(email);
    let url = format!("{SITE}/api/v3/breachedaccount/{account}?truncateResponse=false&includeUnverified=true");
    let request = web::Request::get(url).header("hibp-api-key", key.trim());
    match request.send().await {
        Err(error) => json!({"error": error}),
        // The service answers 404 for an address without breaches.
        Ok(reply) if reply.status == 404 => json!({"breaches": []}),
        Ok(reply) if !reply.ok() => problem(&reply),
        Ok(reply) => match reply.json() {
            Ok(breaches) if breaches.is_array() => json!({"breaches": breaches}),
            _ => json!({"error": "The service sent an answer this extension cannot read"}),
        },
    }
}

async fn check_password(password: &str, padding: bool) -> Value {
    if password.is_empty() {
        return json!({"error": "Type a password to check."});
    }
    let hash = fingerprint(password);
    let (prefix, suffix) = hash.split_at(5);
    let mut request = web::Request::get(format!("https://api.pwnedpasswords.com/range/{prefix}"));
    if padding {
        request = request.header("Add-Padding", "true");
    }
    match request.send().await {
        Err(error) => json!({"error": error}),
        Ok(reply) if !reply.ok() => {
            let mut result = problem(&reply);
            result["key"] = Value::Null;
            result
        }
        Ok(reply) => {
            let text = reply.text();
            // Every prefix has hundreds of hashes, so an answer without any is not an answer.
            match text.lines().next().is_some_and(|line| line.contains(':')) {
                true => json!({"count": seen(&text, suffix), "prefix": prefix}),
                false => json!({"error": "The service sent an answer this extension cannot read"}),
            }
        }
    }
}

/// Puts a lookup on top of the history. A breach is stored once, however many addresses share it.
fn record(store: &mut Value, mut entry: Value, breaches: &[Value]) {
    entry["timestamp"] = json!(shared::now());
    let mut entries = vec![entry];
    entries.extend(list(&store["entries"]).iter().cloned());
    entries.truncate(KEPT);
    let mut known = store["breaches"].as_object().cloned().unwrap_or_default();
    for breach in breaches {
        known.insert(ui::text(breach, "Name").to_owned(), breach.clone());
    }
    let used: Vec<&str> = entries.iter().flat_map(|e| list(&e["names"])).filter_map(Value::as_str).collect();
    let kept: Map<String, Value> = known.into_iter().filter(|(name, _)| used.contains(&name.as_str())).collect();
    store["breaches"] = Value::Object(kept);
    store["entries"] = json!(entries);
}

async fn save(ctx: &ExtensionContext, entry: Value, breaches: Vec<Value>) {
    // A lookup that cannot be remembered is still a lookup.
    let _ = sdk::update_store(ctx, HISTORY, move |store| {
        record(store, entry, &breaches);
        Ok(())
    })
    .await;
}

fn breach_markdown(breach: &Value) -> String {
    let title = ui::escape_markdown(&ui::clean_line(ui::text(breach, "Title"), 300));
    let text = html::markdown(&ui::bounded(ui::text(breach, "Description"), 8000));
    format!("# {title}\n\n{text}\n")
}

fn breach_facts(breach: &Value) -> Vec<(&'static str, String)> {
    let flags = [
        ("IsFabricated", "Fabricated"),
        ("IsSensitive", "Sensitive"),
        ("IsRetired", "Retired"),
        ("IsSpamList", "Spam list"),
        ("IsMalware", "Malware"),
    ];
    let mut marks = vec![if breach["IsVerified"] == true { "Verified" } else { "Unverified" }];
    marks.extend(flags.iter().filter(|(key, _)| breach[*key] == true).map(|(_, name)| *name));
    let classes: Vec<&str> = list(&breach["DataClasses"]).iter().filter_map(Value::as_str).collect();
    vec![
        ("Domain", ui::text(breach, "Domain").to_owned()),
        ("Breach date", shared::day(ui::text(breach, "BreachDate"))),
        ("Added", shared::day(ui::text(breach, "AddedDate"))),
        ("Accounts", shared::count(&breach["PwnCount"])),
        ("Status", marks.join(", ")),
        ("Leaked data", classes.join(", ")),
    ]
}

/// The breaches in `state.breaches`, filtered by the search text.
fn breach_list(state: &mut Value, back: bool) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").to_owned();
    let wanted = query.to_lowercase();
    let limit = state["limit"].as_u64().map_or(PAGE, |n| n as usize);
    let hit = |b: &&Value| ["Title", "Domain"].iter().any(|key| ui::text(b, key).to_lowercase().contains(&wanted));
    let found: Vec<&Value> = list(&state["breaches"]).iter().filter(hit).collect();
    let mut rows = vec![];
    for (index, breach) in found.iter().take(limit).enumerate() {
        let json = serde_json::to_string_pretty(breach).unwrap_or_default();
        let actions = vec![view.action("Copy JSON", "copy", json), view.action("Open Have I Been Pwned", "open", SITE)];
        let mut row = ui::list_item(&index.to_string(), ui::text(breach, "Title"), "", None, actions);
        let date = shared::day(ui::text(breach, "BreachDate"));
        let accounts = format!("{} accounts", shared::count(&breach["PwnCount"]));
        row["props"]["accessories"] = json!([{"text": date}, {"text": accounts}]);
        row["children"] = json!([shared::side_panel(&breach_markdown(breach), &breach_facts(breach))]);
        rows.push(row);
    }
    let filled = !rows.is_empty();
    let children = if filled {
        let total = list(&state["breaches"]).len();
        let title = format!("{}: {total} {}", ui::text(state, "email"), if total == 1 { "breach" } else { "breaches" });
        vec![ui::section(&title, rows)]
    } else {
        vec![ui::empty("List.EmptyView", "No breach matches your search", "", &[])]
    };
    let mut root = shared::search_list(&query, "Search breaches", children);
    root["props"]["isShowingDetail"] = json!(filled);
    root["props"]["pagination"] = json!({"hasMore": found.len() > limit});
    if back {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    shared::finish(view, state, "Breached Account", root)
}

fn show_account(state: &mut Value) -> Value {
    if !list(&state["breaches"]).is_empty() {
        return breach_list(state, false);
    }
    let mut view = ui::View::default();
    let child = if let Some(error) = state["error"].as_str() {
        let key = state["key"] == true;
        let title = if key { "API key needed" } else { "Could not check this address" };
        let mut child = shared::failure(&mut view, title, error, "", key);
        if key {
            let link = view.action("Get an API Key", "open", KEY_PAGE);
            if let Some(ids) = child["props"]["actionIds"].as_array_mut() {
                ids.push(json!(link));
            }
        }
        child
    } else {
        let actions = [view.action("Open Have I Been Pwned", "open", SITE)];
        let text = format!("{} is in no known data breach.", ui::text(state, "email"));
        ui::empty("List.EmptyView", "Good news", &text, &actions)
    };
    shared::finish(view, state, "Breached Account", ui::node("List", json!({}), vec![child]))
}

fn verdict(count: u64) -> String {
    let how = "Only the first five characters of the password's SHA-1 hash were sent, never the password.";
    if count == 0 {
        return format!("# Good news\n\nThis password is in no known data breach.\n\n> {how}\n");
    }
    let times = shared::grouped(&count.to_string(), ',');
    let word = if count == 1 { "time" } else { "times" };
    format!("# This password has leaked\n\nIt was seen **{times} {word}** in data breaches. Stop using it, and change it wherever you did.\n\n> {how}\n")
}

fn show_password(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.action("Open Have I Been Pwned", "open", SITE),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let markdown = match state["count"].as_u64() {
        Some(count) => verdict(count),
        None => format!("# Could not check the password\n\n{}", ui::text(state, "error")),
    };
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    shared::finish(view, state, "Pwned Password", root)
}

fn entry_row(view: &mut ui::View, index: usize, entry: &Value, known: &Value) -> Value {
    let mut actions = vec![];
    let (title, subtitle, markdown) = if entry["kind"] == "email" {
        let names = list(&entry["names"]);
        let email = ui::text(entry, "email");
        let mut text = format!("# {}\n\n", ui::escape_markdown(email));
        if names.is_empty() {
            text.push_str("No breaches were found.");
        } else {
            actions.push(view.action("Show Breaches", "breaches", json!({"email": email, "names": names})));
        }
        for breach in names.iter().take(100).map(|name| &known[name.as_str().unwrap_or_default()]) {
            let title = ui::escape_markdown(&ui::clean_line(ui::text(breach, "Title"), 200));
            text.push_str(&format!("- {title}, {}\n", shared::day(ui::text(breach, "BreachDate"))));
        }
        let count = names.len();
        (email.to_owned(), format!("{count} {}", if count == 1 { "breach" } else { "breaches" }), text)
    } else {
        let count = entry["count"].as_u64().unwrap_or(0);
        let text = if count == 0 { "Not leaked".into() } else { format!("Seen {} times", shared::count(&entry["count"])) };
        (format!("Password (SHA-1 {}…)", ui::text(entry, "sha1Prefix")), text, verdict(count))
    };
    actions.push(view.action("Open Have I Been Pwned", "open", SITE));
    actions.push(view.action("Clear History", "clear", Value::Null));
    let when = shared::moment(&entry["timestamp"]);
    let mut row = ui::list_item(&index.to_string(), &title, &subtitle, Some(&when), actions);
    row["children"] = json!([shared::side_panel(&markdown, &[])]);
    row
}

async fn show_history(ctx: &ExtensionContext, state: &mut Value) -> Value {
    if state["breaches"].is_array() {
        return breach_list(state, true);
    }
    let mut view = ui::View::default();
    let rows: Vec<Value> = match sdk::read_store(ctx, HISTORY).await {
        Err(_) => vec![shared::failure(&mut view, "Could not read the history", "The history file is damaged.", "", false)],
        Ok(store) if list(&store["entries"]).is_empty() => {
            vec![ui::empty("List.EmptyView", "No history yet", "Your lookups will appear here.", &[])]
        }
        Ok(store) => {
            let entries = list(&store["entries"]).iter().enumerate();
            entries.map(|(index, entry)| entry_row(&mut view, index, entry, &store["breaches"])).collect()
        }
    };
    let filled = rows.iter().any(|row| row["type"] == "List.Item");
    let props = json!({"searchBarPlaceholder": "Search history", "searchText": "", "isShowingDetail": filled});
    shared::finish(view, state, "HIBP History", ui::node("List", props, rows))
}

/// Looks up what the command was opened with.
async fn load(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) {
    let (preferences, arguments) = (&payload["preferences"], &payload["argumentValues"]);
    if command == "breached-account" {
        let email = ui::text(arguments, "email").trim();
        *state = find_breaches(email, ui::text(preferences, "apiKey")).await;
        state["email"] = json!(ui::clean_line(email, 320));
        if state["breaches"].is_array() {
            let breaches = list(&state["breaches"]).to_vec();
            let names: Vec<&str> = breaches.iter().map(|b| ui::text(b, "Name")).collect();
            save(ctx, json!({"kind": "email", "email": state["email"], "names": names}), breaches).await;
        }
    } else {
        *state = check_password(ui::text(arguments, "password"), preferences["paddingEnabled"] != false).await;
        if state["count"].is_u64() {
            let entry = json!({"kind": "password", "sha1Prefix": state["prefix"], "count": state["count"]});
            save(ctx, entry, vec![]).await;
        }
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let history = command == "history";
    match op {
        RUN if history => *state = json!({}),
        RUN => load(ctx, command, payload, state).await,
        SEARCH => {
            state["query"] = json!(shared::term(ui::text(payload, "searchText")));
            state["limit"] = json!(PAGE);
        }
        MORE => state["limit"] = json!(state["limit"].as_u64().unwrap_or(PAGE as u64) + PAGE as u64),
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = shared::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "refresh" if !history => load(ctx, command, payload, state).await,
                "breaches" => {
                    let store = sdk::read_store(ctx, HISTORY).await?;
                    let known = list(&data["names"]).iter().filter_map(|name| store["breaches"].get(name.as_str()?));
                    *state = json!({"email": data["email"], "breaches": known.collect::<Vec<_>>()});
                }
                "back" => *state = json!({}),
                "clear" => {
                    if !shared::confirm(ctx, "Remove all lookups from the history?", "Clear History").await? {
                        return Ok(sdk::unchanged());
                    }
                    let cleared = sdk::update_store(ctx, HISTORY, |store| {
                        *store = json!({});
                        Ok(())
                    });
                    cleared.await.map_err(|_| "The history could not be cleared")?;
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(match command {
        "history" => show_history(ctx, state).await,
        "breached-account" => show_account(state),
        _ => show_password(state),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_match_the_published_test_vectors() {
        assert_eq!(fingerprint("abc"), "A9993E364706816ABA3E25717850C26C9CD0D89D");
        assert_eq!(fingerprint(""), "DA39A3EE5E6B4B0D3255BFEF95601890AFD80709");
        assert_eq!(fingerprint("пароль 😀").len(), 40);
    }

    #[test]
    fn only_the_exact_suffix_counts() {
        let range = "0002EEF:4\r\nABCDEF0:1234\r\nABCDEF1:0\r\nbroken";
        assert_eq!(seen(range, "ABCDEF0"), 1234);
        assert_eq!(seen(range, "ABCDEF1"), 0);
        assert_eq!(seen(range, "ABCDEF"), 0);
        assert_eq!(seen("", "A"), 0);
    }

    #[test]
    fn addresses_are_checked() {
        for good in ["a@b.co", "имя@пример.рф", "a+b@c.d.e"] {
            assert!(is_email(good), "{good}");
        }
        for bad in ["", "a", "@b.co", "a@b", "a@.co", "a@b.", "a@b@c.co", "a b@c.co"] {
            assert!(!is_email(bad), "{bad}");
        }
    }

    #[test]
    fn history_keeps_fifty_lookups_and_only_their_breaches() {
        let mut store = json!({});
        record(&mut store, json!({"names": ["Old"]}), &[json!({"Name": "Old"})]);
        for _ in 0..49 {
            record(&mut store, json!({"names": ["New"]}), &[json!({"Name": "New"})]);
        }
        assert_eq!(store["breaches"].as_object().map(Map::len), Some(2));
        record(&mut store, json!({"kind": "password"}), &[]);
        assert_eq!(list(&store["entries"]).len(), KEPT);
        assert_eq!(store["entries"][0]["kind"], "password");
        assert_eq!(store["breaches"], json!({"New": {"Name": "New"}}));
    }
}
