//! A giveaway among the accounts that replied to one of the user's posts: the entry conditions,
//! the draw with the random numbers of the system, and the two screens for them.
use crate::{kit::{self, array, text, After, Fault, View, ASIDE}, threads_api::{self as api, Client}};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use tezbar_port_kit::ui;

const MOST_PRIZES: u64 = 30;
/// Accounts offered for exclusion, and winners shown as rows.
const MOST_NAMES: usize = 2000;
const MOST_ROWS: usize = 90;

// ---- Conditions and draw ----

/// How many different accounts a reply mentions, not counting the host. The part of a mail
/// address after the "@" is not a mention, but text may stand right before one: "谢谢@amy".
fn mentions(reply: &str, host: &str) -> u64 {
    let part = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_');
    let bytes = reply.as_bytes();
    let mut names = BTreeSet::new();
    for at in (0..bytes.len()).filter(|at| bytes[*at] == b'@' && (*at == 0 || !part(&bytes[*at - 1]))) {
        let name: String = bytes[at + 1..].iter().take_while(|b| part(b)).map(|b| b.to_ascii_lowercase() as char).collect();
        // A full stop at the end belongs to the sentence.
        let name = name.trim_end_matches('.');
        if !name.is_empty() && name != host.to_lowercase() {
            names.insert(name.to_owned());
        }
    }
    names.len().try_into().unwrap_or(u64::MAX)
}

fn keywords(raw: &str) -> Vec<String> {
    raw.split([',', '，']).map(|word| word.trim().to_lowercase()).filter(|word| !word.is_empty()).take(100).collect()
}

/// The replies that take part, the earliest first. `rules` is
/// `{once, text, words, mentions, before, out, host}`.
fn entries<'a>(replies: &'a [Value], rules: &Value) -> Vec<&'a Value> {
    let out: BTreeSet<String> = array(&rules["out"]).iter().filter_map(Value::as_str).map(str::to_lowercase).collect();
    let words: Vec<&str> = array(&rules["words"]).iter().filter_map(Value::as_str).collect();
    let (least, before) = (rules["mentions"].as_u64().unwrap_or(0), rules["before"].as_i64());
    let mut seen = BTreeSet::new();
    let mut all: Vec<(DateTime<Utc>, &Value)> = replies.iter().filter_map(|reply| Some((api::moment(text(reply, "at"))?, reply))).collect();
    all.sort_by_key(|(at, _)| *at);
    all.into_iter()
        .filter(|(at, reply)| {
            let (said, user) = (text(reply, "text"), text(reply, "user").to_lowercase());
            let lower = said.to_lowercase();
            !out.contains(&user)
                && (rules["text"] != true || !said.trim().is_empty())
                && (words.is_empty() || words.iter().any(|word| lower.contains(word)))
                && (least == 0 || mentions(said, text(rules, "host")) >= least)
                && before.is_none_or(|before| at.timestamp() <= before)
                && (rules["once"] != true || seen.insert(user))
        })
        .map(|(_, reply)| reply)
        .collect()
}

/// A random number below `end`, each with the same chance.
fn below(end: usize) -> Result<usize, String> {
    let end = u64::try_from(end).ok().filter(|end| *end > 0).ok_or("There is nothing to draw from")?;
    // Numbers in the incomplete last round would favour the first entries.
    let fair = u64::MAX - u64::MAX % end;
    loop {
        let mut raw = [0u8; 8];
        getrandom::fill(&mut raw).map_err(|_| "The system gave no random number, so nothing was drawn")?;
        let number = u64::from_le_bytes(raw);
        if number < fair {
            return usize::try_from(number % end).map_err(|error| error.to_string());
        }
    }
}

/// Fills the prizes in their order. An account wins once at most: several entries raise the
/// chance, not the number of prizes.
fn draw<'a>(mut entries: Vec<&'a Value>, prizes: &[(String, usize)]) -> Result<Vec<Vec<&'a Value>>, String> {
    for last in (1..entries.len()).rev() {
        entries.swap(last, below(last + 1)?);
    }
    let mut won = BTreeSet::new();
    let mut lucky = entries.into_iter().filter(|entry| won.insert(text(entry, "user").to_lowercase()));
    Ok(prizes.iter().map(|(_, count)| lucky.by_ref().take(*count).collect()).collect())
}

fn when_written(raw: &str) -> Option<DateTime<Utc>> {
    let raw = raw.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(raw) {
        return Some(at.with_timezone(&Utc));
    }
    let given = ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S"].iter().find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok());
    let given = given.or_else(|| Some(NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?.and_time(NaiveTime::MIN)))?;
    Some(Local.from_local_datetime(&given).earliest()?.with_timezone(&Utc))
}

fn whole(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    raw.bytes().all(|b| b.is_ascii_digit()).then(|| raw.parse().ok())?
}

// ---- The conditions ----

pub async fn load_form(client: &Client, screen: &mut Value) -> Result<(), Fault> {
    let id = text(&screen["post"], "id").to_owned();
    let (me, replies) = tokio::try_join!(client.profile(), client.replies(&id))?;
    let host = text(&me, "user").to_lowercase();
    let found = replies.list.len() + replies.private + replies.hidden;
    // The host also replies, but must not win the own giveaway.
    let entrants: Vec<Value> = replies.list.into_iter().filter(|reply| text(reply, "user").to_lowercase() != host).collect();
    let names: BTreeMap<String, &str> = entrants.iter().map(|reply| (text(reply, "user").to_lowercase(), text(reply, "user"))).collect();
    screen["info"] = json!({
        "host": host, "found": found, "entrants": entrants.len(), "accounts": names.len(), "private": replies.private, "hidden": replies.hidden, "cut": replies.cut,
        "names": names.values().take(MOST_NAMES).collect::<Vec<_>>(),
    });
    kit::shelve(screen, entrants);
    Ok(())
}

fn usize_of(value: &Value) -> usize {
    value.as_u64().and_then(|n| n.try_into().ok()).unwrap_or(0)
}

fn replies_line(info: &Value) -> String {
    let count = |name: &str, one: &str, many: &str| {
        let number = usize_of(&info[name]);
        if number == 1 { format!("1 {one}") } else { format!("{} {many}", api::plain(&json!(number))) }
    };
    let mut parts = vec![format!("{} from {}", count("entrants", "reply", "replies"), count("accounts", "account", "accounts"))];
    if usize_of(&info["private"]) > 0 {
        parts.push(format!("{} from private accounts left out", count("private", "reply", "replies")));
    }
    if usize_of(&info["hidden"]) > 0 {
        parts.push(format!("{} left out", count("hidden", "hidden or blocked reply", "hidden or blocked replies")));
    }
    if info["cut"] == true {
        parts.push(format!("only the first {} could be loaded, so no draw is possible", api::plain(&info["found"])));
    }
    parts.join("; ")
}

pub fn draw_form(screen: &Value, view: &mut View) -> (String, Value) {
    let (post, info) = (&screen["post"], &screen["info"]);
    let prizes = screen["prizes"].as_u64().unwrap_or(1);
    let field = |kind: &str, id: &str, title: &str, default: Value, extra: Value| kit::field(kind, id, title, screen, default, extra);
    let names: Vec<Value> = array(&info["names"]).iter().map(|name| json!([name, format!("@{}", name.as_str().unwrap_or_default())])).collect();
    let mut fields = vec![
        kit::describe("Post", &api::headline(text(post, "text"), 80)),
        kit::describe("Replies", &replies_line(info)),
        field("Checkbox", "once", "Entries", json!(true), json!({"label": "One entry per account"})),
        field("Checkbox", "text", "Text", json!(false), json!({"label": "The reply must contain text"})),
        field("TextField", "keywords", "Keywords", json!(""), json!({"placeholder": "keyword, another keyword"})),
        field("TextField", "mentions", "Minimum Mentions", json!(""), json!({"placeholder": "0"})),
        field("DatePicker", "before", "Replied Before", json!(""), json!({"placeholder": "YYYY-MM-DD HH:MM"})),
        field("TagPicker", "out", "Exclude Accounts", json!([]), json!({"placeholder": "Accounts that cannot win", "options": names})),
        kit::describe("", "With one entry per account the earliest reply counts. One of the keywords is enough. Mentions count different accounts, without you. Threads tells only about replies: check likes, follows and reposts of the winners yourself."),
    ];
    for index in 0..prizes {
        fields.push(field("TextField", &format!("prize-{index}-name"), &format!("Prize {}", index + 1), json!(""), json!({"placeholder": "Name of the prize"})));
        fields.push(field("TextField", &format!("prize-{index}-count"), "Quantity", json!("1"), json!({"placeholder": "1"})));
    }
    let mut actions = vec![view.submit("Draw Winners", "draw", Value::Null), view.action("Add Prize", "add-prize", Value::Null)];
    kit::key(view, &["cmd"], "n");
    if prizes > 1 {
        actions.push(view.action("Remove Last Prize", "remove-prize", Value::Null));
    }
    actions.push(view.action("Reload Replies", "reload", Value::Null));
    kit::key(view, &["cmd"], "r");
    if !text(post, "link").is_empty() {
        actions.push(view.action("Open Post on Threads", "open", text(post, "link")));
    }
    ("Giveaway".into(), kit::form(fields, actions))
}

/// Only the submit button sends the fields for sure.
fn keep_typed(screen: &mut Value, payload: &Value) {
    if payload["formValues"].as_object().is_some_and(|values| !values.is_empty()) {
        kit::typed(screen, payload);
    }
}

fn prizes_of(screen: &Value) -> Vec<(String, usize)> {
    array(&screen["prizes"]).iter().map(|prize| (text(prize, "name").to_owned(), usize_of(&prize["count"]))).collect()
}

/// Draws and writes the winners into a results screen.
fn draw_into(screen: &mut Value, replies: &[Value]) -> Result<(usize, usize), Fault> {
    let entries = entries(replies, &screen["rules"]);
    let pool = entries.len();
    if pool == 0 {
        return Err(Fault::titled("No Entries", "No reply meets the conditions."));
    }
    let winners = draw(entries, &prizes_of(screen))?;
    let won = winners.iter().map(Vec::len).sum();
    screen["winners"] = json!(winners);
    screen["pool"] = json!(pool);
    screen["at"] = json!(api::when(Utc::now()));
    Ok((won, pool))
}

fn start_draw(payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let values = payload["formValues"].clone();
    if screen["info"]["cut"] == true {
        return Err(Fault::titled("Not All Replies Are Loaded", "The replies that are missing would have no chance to win, so there is no draw."));
    }
    let replies = kit::shelved(screen);
    if replies.len() != usize_of(&screen["info"]["entrants"]) {
        return Err(Fault::titled("Replies Are Gone", "Reload the replies, then draw again."));
    }
    let mut prizes = vec![];
    for index in 0..screen["prizes"].as_u64().unwrap_or(1) {
        let (name, count) = (format!("prize-{index}-name"), format!("prize-{index}-count"));
        let title = ui::clean_line(text(&values, &name), 200);
        if title.is_empty() {
            return Err(kit::invalid(screen, payload, &[(&name, format!("Give prize {} a name", index + 1))]));
        }
        let Some(number) = whole(text(&values, &count)).filter(|number| (1..=10_000).contains(number)) else {
            return Err(kit::invalid(screen, payload, &[(&count, format!("Prize {} needs a quantity from 1 to 10000", index + 1))]));
        };
        prizes.push(json!({"name": title, "count": number}));
    }
    let least = text(&values, "mentions");
    let Some(least) = whole(if least.trim().is_empty() { "0" } else { least }) else {
        return Err(kit::invalid(screen, payload, &[("mentions", "Enter a whole number".into())]));
    };
    let before = text(&values, "before").trim();
    let end = when_written(before);
    if !before.is_empty() && end.is_none() {
        return Err(kit::invalid(screen, payload, &[("before", "Write a date such as 2026-03-05 18:30".into())]));
    }
    let rules = json!({
        "once": values["once"] != false, "text": values["text"] == true, "words": keywords(text(&values, "keywords")), "mentions": least,
        "before": end.map(|at| at.timestamp()), "out": kit::chosen(payload, "out"), "host": screen["info"]["host"],
    });
    let mut results = json!({"kind": "results", "session": screen["session"], "post": screen["post"], "prizes": prizes, "rules": rules, "replies": replies.len()});
    draw_into(&mut results, &replies)?;
    Ok(After::Push(results))
}

// ---- The results ----

/// Text for a post or a message to the winners.
fn results_text(screen: &Value) -> String {
    let parts = prizes_of(screen).into_iter().zip(array(&screen["winners"])).map(|((name, _), winners)| {
        let names: Vec<String> = array(winners).iter().enumerate().map(|(index, winner)| format!("{}. @{}", index + 1, text(winner, "user"))).collect();
        format!("🎁 {name} × {}\n{}", names.len(), names.join("\n"))
    });
    parts.collect::<Vec<_>>().join("\n\n")
}

pub fn draw_results(screen: &Value, view: &mut View) -> (String, Value) {
    let (post, prizes, everything) = (&screen["post"], prizes_of(screen), results_text(screen));
    let mut shared = vec![kit::copy(view, "Copy Results", &everything, "Copied the results"), view.action("Redraw", "redraw", Value::Null)];
    kit::key(view, &["cmd"], "r");
    if !text(post, "link").is_empty() {
        shared.push(view.action("Open Post on Threads", "open", text(post, "link")));
    }
    let won: usize = array(&screen["winners"]).iter().map(|winners| array(winners).len()).sum();
    let wanted: usize = prizes.iter().map(|(_, count)| count).sum();
    let pool = usize_of(&screen["pool"]);
    let drew = |number: usize, one: &str, many: &str| if number == 1 { format!("1 {one}") } else { format!("{number} {many}") };
    let title = format!("Drew {} from {}", drew(won, "winner", "winners"), drew(pool, "entry", "entries"));
    let mut summary = kit::row("summary", &title, "", "raycast-star", &[text(screen, "at")], shared.clone());
    let short = if won < wanted { format!("**There are fewer accounts than prizes: only {won} of {wanted} prizes have a winner.**\n\n") } else { String::new() };
    let shown = ui::escape_markdown(&ui::bounded(&everything, 20_000)).replace('\n', "  \n");
    kit::aside(&mut summary, &format!("{short}{shown}"), vec![
        kit::label(ASIDE, "Post", &api::headline(text(post, "text"), 80)),
        kit::label(ASIDE, "Entries", &pool.to_string()),
        kit::label(ASIDE, "Replies Loaded", &usize_of(&screen["replies"]).to_string()),
        kit::label(ASIDE, "Winners", &won.to_string()),
        kit::label(ASIDE, "Drawn", text(screen, "at")),
    ]);
    let mut sections = vec![ui::section("Summary", vec![summary])];
    let mut left = MOST_ROWS;
    for (number, ((name, count), winners)) in prizes.iter().zip(array(&screen["winners"])).enumerate() {
        let winners = array(winners);
        let mut rows: Vec<Value> = winners.iter().take(left).enumerate().map(|(index, winner)| winner_row(view, winner, index, name, &shared)).collect();
        left -= rows.len();
        if winners.is_empty() {
            rows.push(kit::row(&format!("none-{number}"), "No winner drawn", "Not enough entries", "raycast-xmark", &[], shared.clone()));
        } else if rows.len() < winners.len() {
            rows.push(kit::row(&format!("more-{number}"), &format!("{} more winners", winners.len() - rows.len()), "Copy Results has all of them", "raycast-person", &[], shared.clone()));
        }
        sections.push(ui::section(&format!("{name}: {} of {count}", winners.len()), rows));
    }
    ("Giveaway Results".into(), ui::node("List", json!({"isShowingDetail": true, "searchBarPlaceholder": "Search winners"}), sections))
}

fn winner_row(view: &mut View, winner: &Value, index: usize, prize: &str, shared: &[String]) -> Value {
    let user = format!("@{}", text(winner, "user"));
    let at = api::moment(text(winner, "at")).map(api::when).unwrap_or_default();
    let mut actions = vec![kit::copy(view, "Copy Username", &user, "Copied the username")];
    if !text(winner, "link").is_empty() {
        actions.push(view.action("Open Reply on Threads", "open", text(winner, "link")));
    }
    actions.extend_from_slice(shared);
    let mut row = kit::row(text(winner, "id"), &user, &format!("#{}", index + 1), "raycast-person", &[&at], actions);
    let said = text(winner, "text");
    let said = if said.trim().is_empty() { "*No text*".into() } else { ui::escape_markdown(said).replace('\n', "  \n") };
    kit::aside(&mut row, &said, vec![
        kit::label(ASIDE, "Prize", prize),
        kit::label(ASIDE, "Account", &user),
        kit::label(ASIDE, "Replied", &at),
        kit::link(ASIDE, "Reply", "Open on Threads", text(winner, "link")),
    ]);
    row
}

pub fn act(verb: &str, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    match verb {
        "draw" => start_draw(payload, screen),
        "add-prize" | "remove-prize" => {
            keep_typed(screen, payload);
            let prizes = screen["prizes"].as_u64().unwrap_or(1);
            let changed = if verb == "add-prize" { prizes + 1 } else { prizes.saturating_sub(1) };
            screen["prizes"] = json!(changed.clamp(1, MOST_PRIZES));
            if let Some(values) = screen["values"].as_object_mut().filter(|_| changed < prizes) {
                values.retain(|name, _| !name.starts_with(&format!("prize-{changed}-")));
            }
            Ok(After::Redraw)
        }
        "reload" => {
            keep_typed(screen, payload);
            Ok(After::Reload)
        }
        "redraw" => {
            let replies = kit::shelved(screen);
            if replies.is_empty() {
                return Err(Fault::titled("Replies Are Gone", "Go back, reload the replies and draw again."));
            }
            let (won, pool) = draw_into(screen, &replies)?;
            Ok(After::Said("Redrawn".into(), format!("{won} from {pool}")))
        }
        _ => Ok(After::Stay),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(user: &str, said: &str, minute: u32) -> Value {
        json!({"id": format!("{user}{minute}"), "user": user, "text": said, "at": format!("2026-03-05T14:{minute:02}:00+0000")})
    }

    #[test]
    fn mentions_are_different_accounts() {
        let of = |said: &str| mentions(said, "Host");
        assert_eq!([of("@bob @Bob @amy."), of("谢谢@amy"), of("me@mail.example"), of("@... @ @HOST"), of("")], [2, 1, 0, 0, 0]);
    }

    #[test]
    fn conditions_choose_the_entries() {
        let replies = [reply("Bob", "late Red", 9), reply("bob", "Красный @x", 1), reply("amy", " ", 2), reply("eve", "red @x @y", 3)];
        let users = |rules: Value| entries(&replies, &rules).iter().map(|e| text(e, "id").to_owned()).collect::<Vec<_>>();
        assert_eq!(users(json!({})), ["bob1", "amy2", "eve3", "Bob9"]);
        assert_eq!(users(json!({"once": true})), ["bob1", "amy2", "eve3"]);
        assert_eq!(users(json!({"text": true, "out": ["EVE"]})), ["bob1", "Bob9"]);
        assert_eq!(users(json!({"words": keywords("RED， красный,,")})), ["bob1", "eve3", "Bob9"]);
        assert_eq!(users(json!({"mentions": 2})), ["eve3"]);
        let end = api::moment("2026-03-05T14:02:00+0000").unwrap().timestamp();
        assert_eq!(users(json!({"before": end})), ["bob1", "amy2"]);
        // The first reply that meets the conditions counts, not the first of all.
        assert_eq!(users(json!({"once": true, "words": ["red"]})), ["eve3", "Bob9"]);
    }

    #[test]
    fn an_account_wins_once() {
        let replies: Vec<Value> = (0..40).map(|n| reply(if n % 2 == 0 { "ann" } else { "ANN" }, "", n)).chain([reply("bob", "", 50), reply("eve", "", 51)]).collect();
        let prizes = [("A".to_owned(), 1), ("B".to_owned(), 5)];
        for _ in 0..20 {
            let winners = draw(replies.iter().collect(), &prizes).unwrap();
            let names: BTreeSet<String> = winners.iter().flatten().map(|w| text(w, "user").to_lowercase()).collect();
            assert_eq!((winners[0].len(), winners[1].len(), names.len()), (1, 2, 3));
        }
        assert!(draw(vec![], &prizes).unwrap().iter().all(Vec::is_empty));
    }

    #[test]
    fn every_entry_can_win() {
        let replies: Vec<Value> = ["a", "b", "c"].iter().zip(0..).map(|(user, n)| reply(user, "", n)).collect();
        let first: BTreeSet<String> = (0..200).map(|_| text(draw(replies.iter().collect(), &[("P".into(), 1)]).unwrap()[0][0], "user").to_owned()).collect();
        assert_eq!(first.len(), 3);
        assert!(below(0).is_err() && below(1) == Ok(0));
    }

    #[test]
    fn typed_numbers_and_dates_are_strict() {
        assert_eq!((whole(" 12 "), whole("1O"), whole("-1"), whole("")), (Some(12), None, None, None));
        assert!(when_written("2026-03-05 18:30") > when_written("2026-03-05"));
        assert!(when_written("tomorrow").is_none() && when_written("").is_none());
    }

    #[test]
    fn results_can_be_pasted() {
        let screen = json!({"prizes": [{"name": "Книга", "count": 2}, {"name": "Cup", "count": 1}], "winners": [[{"user": "ann"}, {"user": "bob"}], []]});
        assert_eq!(results_text(&screen), "🎁 Книга × 2\n1. @ann\n2. @bob\n\n🎁 Cup × 0\n");
    }
}
