//! Debit and credit cards. They are only shown: nothing here freezes or changes a card.
use super::api::{self, Login, Mercury, Refusal};
use crate::kit::{self, text, Page, Row, View};
use serde_json::{json, Value};
use tezbar_port_kit::ui;

const STATUSES: [(&str, &str); 7] = [("active", "Active"), ("frozen", "Frozen"), ("inactive", "Inactive"), ("suspended", "Suspended"), ("expired", "Expired"), ("cancelled", "Canceled"), ("all", "All Cards")];

async fn of_login(mercury: Mercury, login: &Login) -> Result<(Vec<Value>, Vec<Value>), Refusal> {
    // Credit cards belong to credit accounts, which are not among the bank accounts.
    let (cards, accounts, credit) = tokio::try_join!(mercury.cards(&login.token), mercury.accounts(&login.token), mercury.credit(&login.token))?;
    let mut names: Vec<Value> = accounts.iter().map(|account| json!({"id": account["id"], "title": api::label(account)})).collect();
    names.extend(credit.iter().map(|account| json!({"id": account["id"], "title": "Mercury Credit"})));
    let cards = cards.iter().map(|card| {
        json!({
            "id": kit::id(&card["id"]), "login": login.id, "owner": login.name, "account": card["accountId"], "status": card["status"], "type": card["type"], "kind": card["kind"],
            "name": ui::clean_line(text(card, "nameOnCard"), 200), "nickname": ui::clean_line(text(card, "nickname"), 200), "last": ui::clean_line(text(card, "lastFour"), 8),
            "month": card["expiration"]["month"], "year": card["expiration"]["year"], "limit": card["spendLimit"]["amountCents"], "interval": card["spendLimit"]["interval"],
        })
    });
    Ok((cards.collect(), names))
}

pub async fn load(mercury: Mercury, logins: Vec<Login>, screen: &mut Value) {
    kit::set(screen, "several", json!(logins.len() > 1));
    let answers = kit::fan_out(logins, 4, |login| async move {
        let answer = of_login(mercury, &login).await;
        (login, answer)
    })
    .await;
    let (mut cards, mut names, mut failures) = (vec![], vec![], vec![]);
    for (login, answer) in answers {
        match answer {
            Ok((own, accounts)) => {
                cards.extend(own);
                names.extend(accounts);
            }
            Err(refusal) => failures.push(refusal.json(&login, "the cards")),
        }
    }
    kit::set(screen, "cards", Value::Array(cards));
    kit::set(screen, "names", Value::Array(names));
    kit::set(screen, "failures", Value::Array(failures));
}

/// "09/27".
fn expires(card: &Value) -> String {
    match (card["month"].as_u64(), card["year"].as_u64()) {
        (Some(month), Some(year)) => format!("{month:02}/{:02}", year % 100),
        _ => String::new(),
    }
}

/// "$500/month".
fn spend_limit(card: &Value) -> String {
    let interval = match text(card, "interval") {
        "daily" => "day",
        "weekly" => "week",
        "monthly" => "month",
        "yearly" => "year",
        other => other,
    };
    match card["limit"].as_i64() {
        Some(limit) if interval.is_empty() => api::whole(limit),
        Some(limit) => format!("{}/{interval}", api::whole(limit)),
        None => String::new(),
    }
}

fn item(card: &Value, view: &mut View) -> Value {
    let (id, name, last, status) = (text(card, "id"), text(card, "name"), text(card, "last"), text(card, "status"));
    let title = if text(card, "nickname").is_empty() { name } else { text(card, "nickname") };
    let credit = text(card, "kind") == "credit";
    let mut actions = vec![view.action("View Transactions", "push", json!({"kind": "transactions", "server": true, "scope": "card", "login": card["login"], "target": id, "name": format!("{title} ••{last}")}))];
    actions.push(kit::copy(view, "Copy Last Four Digits", last, "Copied Last Four Digits"));
    actions.push(kit::copy(view, "Copy Name on Card", name, "Copied Name on Card"));
    actions.push(kit::refresh(view));
    let state = match status {
        "active" => "green",
        "frozen" => "blue",
        "suspended" => "orange",
        "cancelled" => "red",
        _ => "secondaryText",
    };
    let shown = STATUSES.iter().find(|(value, _)| *value == status).map_or_else(|| api::words(status), |(_, title)| (*title).to_owned());
    let (tint, expires) = (if credit { "purple" } else { "blue" }, expires(card));
    let accessories = vec![
        kit::note(spend_limit(card)),
        kit::note(if expires.is_empty() { expires } else { format!("Exp {expires}") }),
        kit::note(api::words(text(card, "type"))),
        kit::tag(if credit { "Credit" } else { "Debit" }, tint),
        kit::tag(shown, state),
    ];
    let keywords = vec![last.into(), name.into(), text(card, "kind").into(), text(card, "type").into()];
    Row { id, title, subtitle: &format!("•• {last}"), icon: kit::glyph("▭", tint), accessories, keywords, actions }.build()
}

pub fn page(screen: &Value, view: &mut View) -> Page {
    let chosen = text(&screen["choices"], "cardStatus");
    let status = STATUSES.iter().map(|(value, _)| *value).find(|value| *value == chosen).unwrap_or("active");
    let menu = view.dropdown("Filter by Card Status", status, "card-status", STATUSES.into_iter());
    let only = text(screen, "account");
    let cards: Vec<&Value> = kit::array(&screen["cards"]).iter().filter(|card| (status == "all" || text(card, "status") == status) && (only.is_empty() || text(card, "account") == only)).take(500).collect();
    let mut children = super::failures(kit::array(&screen["failures"]), view);
    if cards.is_empty() && children.is_empty() {
        let actions = vec![kit::refresh(view)];
        let title = STATUSES.iter().find(|(value, _)| *value == status && status != "all").map_or_else(|| "No Cards".to_owned(), |(_, title)| format!("No {title} Cards"));
        children.push(ui::empty("List.EmptyView", &title, if status == "all" { "There are no cards here." } else { "Switch the filter to All Cards to see the rest." }, &actions));
    }
    let mut groups: Vec<(&Value, Vec<&Value>)> = vec![];
    for card in cards {
        match groups.iter_mut().find(|(account, _)| **account == card["account"]) {
            Some((_, members)) => members.push(card),
            None => groups.push((&card["account"], vec![card])),
        }
    }
    for (account, members) in groups {
        let name = kit::array(&screen["names"]).iter().find(|known| known["id"] == *account).map_or("Other Account", |known| text(known, "title"));
        let mut heading = vec![name.to_owned()];
        if screen["several"] == true {
            heading.extend(members.first().map(|card| text(card, "owner").to_owned()));
        }
        heading.push(kit::count(members.len(), "card"));
        let items = members.into_iter().map(|card| item(card, view)).collect();
        children.push(ui::section(&heading.join(" · "), items));
    }
    let title = if only.is_empty() { "Mercury Cards".to_owned() } else { format!("Cards · {}", text(screen, "name")) };
    Page::new(title, kit::list(children, json!({"searchBarPlaceholder": "Search cards", "searchBarAccessory": menu})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_and_dates_are_short() {
        assert_eq!(spend_limit(&json!({"limit": 50_000, "interval": "monthly"})), "$500/month");
        assert_eq!((spend_limit(&json!({"limit": 99})), spend_limit(&json!({"limit": null}))), ("$1".into(), String::new()));
        assert_eq!((expires(&json!({"month": 9, "year": 2027})), expires(&json!({"month": "x"}))), ("09/27".into(), String::new()));
    }
}
