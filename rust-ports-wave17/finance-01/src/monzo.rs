//! Accounts, pots and payments of Monzo, and moving money between an account and a pot.
mod payments;
mod session;

use crate::{
    kit::{self, text, After, App, Fact, Fault, Page, Row, View},
    money,
};
use chrono::{Duration, SecondsFormat, Utc};
use payments::amount;
use serde_json::{json, Value};
use session::{Client, Session};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const PORTAL: &str = "https://developers.monzo.com/apps/home";
/// 3,000 payments. Monzo gives the oldest first, so all pages are needed to reach today.
const PAGES: usize = 30;

struct Monzo {
    client: Client,
    transfer: bool,
}

fn account_title(account: &Value) -> String {
    match text(account, "type") {
        "uk_retail" => "Current Account".into(),
        "uk_retail_joint" => "Joint Account".into(),
        "uk_monzo_flex" | "uk_monzo_flex_backing_loan" => "Monzo Flex".into(),
        other => Some(kit::title_case(other)).filter(|s| !s.is_empty()).unwrap_or("Account".into()),
    }
}

fn segment(id: &Value) -> String {
    tezbar_extension_sdk::encode_component(&kit::id(id))
}

/// Accounts that are open, each with its pots and its balance.
async fn overview(session: &mut Session<'_>, balances: bool) -> Result<Vec<Value>, Fault> {
    let mut answer = session.read("/accounts").await?;
    let open: Vec<Value> = match kit::take(&mut answer, "accounts") {
        Value::Array(accounts) => accounts.into_iter().filter(|account| account["closed"] != true && !kit::id(&account["id"]).is_empty()).collect(),
        _ => return Err(Fault::titled("Unreadable Answer", "Monzo sent no list of accounts. Try again later.")),
    };
    let pots = session.read_all(open.iter().map(|account| format!("/pots?current_account_id={}", segment(&account["id"]))).collect()).await;
    let paths = if balances { open.iter().map(|account| format!("/balance?account_id={}", segment(&account["id"]))).collect() } else { vec![] };
    let mut money = session.read_all(paths).await.into_iter();
    let mut rows = vec![];
    for (account, pots) in open.into_iter().zip(pots) {
        // Some kinds of accounts have no pots; Monzo then refuses the question.
        let pots: Vec<Value> = match pots {
            Ok(answer) => kit::array(&answer["pots"]).iter().filter(|pot| pot["deleted"] != true).cloned().collect(),
            Err(fault) if fault.title == "Monzo Refused This" || fault.title == "Not Found" => vec![],
            Err(fault) => return Err(fault),
        };
        rows.push(json!({"account": account, "pots": pots, "balance": money.next().and_then(Result::ok)}));
    }
    Ok(rows)
}

fn guide(view: &mut View) -> Page {
    let actions = vec![
        view.action("Open Settings", "settings", Value::Null),
        view.action("Open Monzo Developer Portal", "open", PORTAL),
        kit::copy(view, "Copy Redirect Address", session::REDIRECT, "Copied Redirect Address"),
        kit::refresh(view),
    ];
    let markdown = format!(
        "# Set Up Monzo\n\nMonzo lets you reach your own account through a client that you register yourself.\n\n\
        1. Sign in to the Monzo developer portal and approve it in the Monzo app on your phone.\n\
        2. Create a new client. Set its confidentiality to **Confidential** and its redirect URL to `{}`.\n\
        3. Copy the client ID and the client secret into the settings of this extension.\n\nThen come back and refresh.",
        session::REDIRECT
    );
    Page::new("Set Up Monzo", kit::detail(&markdown, vec![], actions))
}

fn sign_in(view: &mut View) -> Page {
    let actions = vec![view.action("Sign In with Monzo", "sign-in", Value::Null), view.action("Open Settings", "settings", Value::Null)];
    let markdown = "# Sign In to Monzo\n\nThe browser opens the page of Monzo. It asks for your email address and sends you a link. Afterwards, approve the access in the Monzo app on your phone.";
    Page::new("Sign In to Monzo", kit::detail(markdown, vec![], actions))
}

fn code_form(screen: &Value, view: &mut View) -> Page {
    let connect = view.submit("Connect", "connect", Value::Null);
    let again = view.action("Open Sign-In Page Again", "open", text(screen, "url"));
    let fields = vec![
        kit::describe("Finish the Sign-In", "The link in Monzo's email ends on a page that does not load. That is expected: copy the whole address of that page from the address bar and paste it here."),
        kit::field("TextField", "codeSecret", "Address of the Page", screen, json!(""), json!({"required": true})),
    ];
    Page::new("Finish the Sign-In", kit::form(fields, vec![connect, again]))
}

fn account_row(entry: &Value, view: &mut View) -> Value {
    let (account, balance) = (&entry["account"], &entry["balance"]);
    let id = kit::id(&account["id"]);
    let title = account_title(account);
    let owners: Vec<String> = kit::array(&account["owners"]).iter().map(|owner| ui::clean_line(text(owner, "preferred_name"), 200)).filter(|s| !s.is_empty()).collect();
    let mut actions = vec![view.action("View Transactions", "push", json!({"kind": "transactions", "account": id, "title": title, "server": true}))];
    let retail = matches!(text(account, "type"), "uk_retail" | "uk_retail_joint");
    let (number, code) = (ui::clean_line(text(account, "account_number"), 40), payments::sort_code(text(account, "sort_code")));
    if retail && !number.is_empty() {
        actions.push(kit::copy(view, "Copy Account Number", &number, "Copied Account Number"));
        actions.push(kit::copy(view, "Copy Sort Code", &code, "Copied Sort Code"));
    }
    actions.push(kit::refresh(view));
    actions.push(view.action("Sign Out", "sign-out", Value::Null));
    let currency = text(balance, "currency");
    let mut facts = if balance.is_object() {
        let spent = json!(balance["spend_today"].as_i64().and_then(i64::checked_abs));
        vec![
            Fact::Label("Balance", amount(&balance["balance"], currency)),
            Fact::Line,
            Fact::Label("Total Including Pots", amount(&balance["total_balance"], currency)),
            Fact::Label("Spent Today", amount(&spent, currency)),
        ]
    } else {
        vec![Fact::Label("Balance", "Not available for this account".into())]
    };
    if !text(balance, "local_currency").is_empty() {
        facts.push(Fact::Label("Local Currency", text(balance, "local_currency").into()));
        facts.push(Fact::Label("Exchange Rate", kit::id(&balance["local_exchange_rate"])));
    }
    if retail {
        facts.extend([Fact::Label("Account Number", number), Fact::Label("Sort Code", code)]);
    }
    facts.push(Fact::Label(if owners.len() == 1 { "Owner" } else { "Owners" }, owners.join(", ")));
    let mut row = Row {
        id: &id,
        title: "Account",
        subtitle: &title,
        icon: kit::glyph(if owners.len() > 1 { "👥" } else { "♙" }, "green"),
        actions,
        ..Row::default()
    }
    .build();
    kit::aside(&mut row, "", facts);
    row
}

fn pot_row(pot: &Value, view: &mut View) -> Value {
    let (currency, goal) = (text(pot, "currency"), pot["goal_amount"].as_i64().filter(|n| *n != 0));
    let mut row = Row {
        id: &kit::id(&pot["id"]),
        title: text(pot, "name"),
        icon: kit::glyph("¤", "yellow"),
        actions: vec![kit::refresh(view)],
        ..Row::default()
    }
    .build();
    kit::aside(&mut row, "", vec![
        Fact::Label("Balance", amount(&pot["balance"], currency)),
        Fact::Line,
        Fact::Label("Goal", goal.map(|goal| amount(&json!(goal), currency)).unwrap_or_default()),
        Fact::Label("Round-Ups", if pot["round_up"] == true { "Go into this pot".into() } else { String::new() }),
    ]);
    row
}

fn accounts(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for entry in kit::array(&screen["rows"]) {
        let mut section = vec![account_row(entry, view)];
        section.extend(kit::array(&entry["pots"]).iter().map(|pot| pot_row(pot, view)));
        rows.push(ui::section(&account_title(&entry["account"]), section));
    }
    let any = !rows.is_empty();
    if !any {
        let actions = vec![kit::refresh(view), view.action("Sign Out", "sign-out", Value::Null)];
        rows.push(ui::empty("List.EmptyView", "No Accounts", "Open the Monzo app and allow access to your accounts, then refresh.", &actions));
    }
    Page::new("Monzo Accounts", kit::list(rows, json!({"isShowingDetail": any, "searchBarPlaceholder": "Search accounts and pots"})))
}

fn transactions(screen: &Value, view: &mut View) -> Page {
    let query = text(screen, "query");
    let actions = vec![kit::refresh(view)];
    let mut rows: Vec<Value> = kit::array(&screen["rows"]).iter().filter(|payment| !payments::hidden(payment)).filter_map(|payment| payments::row(payment, query)).collect();
    let props = kit::searched(screen, "Search transactions", rows.len());
    rows.truncate(kit::limit(screen));
    for row in &mut rows {
        row["props"]["actionIds"] = json!(actions);
    }
    let any = !rows.is_empty();
    if !any {
        rows.push(ui::empty("List.EmptyView", "No Transactions", if query.is_empty() { "Nothing in the last 90 days." } else { "Nothing in the last 90 days matches." }, &actions));
    }
    let mut root = kit::list(rows, props);
    root["props"]["isShowingDetail"] = json!(any);
    Page::new(text(screen, "title"), root)
}

/// One end of a transfer.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    id: String,
    name: String,
    pot: bool,
}

fn places(rows: &[Value]) -> Vec<Place> {
    let mut all: Vec<Place> = vec![];
    for entry in rows {
        all.push(Place { id: kit::id(&entry["account"]["id"]), name: account_title(&entry["account"]), pot: false });
        for pot in kit::array(&entry["pots"]) {
            let id = kit::id(&pot["id"]);
            // A pot of a joint account can be listed under both accounts.
            if !id.is_empty() && !all.iter().any(|place| place.id == id) {
                all.push(Place { id, name: ui::clean_line(text(pot, "name"), 200), pot: true });
            }
        }
    }
    all
}

fn find<'a>(places: &'a [Place], id: &Value) -> Option<&'a Place> {
    id.as_str().and_then(|id| places.iter().find(|place| place.id == id))
}

fn transfer_form(screen: &Value, view: &mut View) -> Page {
    let mut options = vec![json!(["", "Choose…"])];
    options.extend(places(kit::array(&screen["rows"])).iter().map(|place| json!([place.id, if place.pot { format!("Pot: {}", place.name) } else { place.name.clone() }])));
    let actions = vec![view.submit("Transfer…", "transfer", Value::Null), view.action("Sign Out", "sign-out", Value::Null)];
    let mut choice = |id: &str, title: &str| {
        let chosen = screen["values"][id].as_str().unwrap_or_default();
        kit::field("Dropdown", id, title, screen, json!(chosen), json!({"options": options, "value": chosen, "actionId": kit::live(view, id)}))
    };
    let (source, destination) = (choice("source", "Transfer From"), choice("destination", "Transfer To"));
    let fields = vec![
        kit::field("TextField", "amount", "Amount in Pounds", screen, json!(""), json!({"placeholder": "12.50", "required": true})),
        source,
        destination,
        kit::describe("", "Money moves between an account and a pot. To reach another account, move it through a pot."),
        kit::describe("", "Some transfers take a few working days. The Monzo app shows the details."),
    ];
    Page::new("Transfer Money", kit::form(fields, actions))
}

impl Monzo {
    async fn session<'a>(&'a self, ctx: &'a ExtensionContext) -> Result<Session<'a>, Fault> {
        Session::open(ctx, &self.client).await?.ok_or_else(|| Fault::titled("Signed Out", "Refresh to sign in to Monzo again."))
    }

    async fn payments(&self, session: &mut Session<'_>, account: &str) -> Result<Vec<Value>, Fault> {
        let start = Utc::now() - Duration::days(90);
        let mut since = start.to_rfc3339_opts(SecondsFormat::Secs, true);
        let mut all: Vec<Value> = vec![];
        for _ in 0..PAGES {
            let query = [("account_id", account), ("expand[]", "merchant"), ("since", since.as_str()), ("limit", "100")];
            let mut answer = session.read(&kit::address("/transactions", &query)).await?;
            let Value::Array(page) = kit::take(&mut answer, "transactions") else {
                return Err(Fault::titled("Unreadable Answer", "Monzo sent no list of transactions. Try again later."));
            };
            let (count, last) = (page.len(), page.last().map(|payment| kit::id(&payment["id"])).unwrap_or_default());
            all.extend(page);
            if count < 100 || last.is_empty() || last == since {
                break;
            }
            since = last;
        }
        all.reverse();
        Ok(all)
    }

    async fn transfer(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let values = &payload["formValues"];
        let known = places(kit::array(&screen["rows"]));
        let (source, destination) = (find(&known, &values["source"]).cloned(), find(&known, &values["destination"]).cloned());
        let pounds = money::currency("GBP");
        let pence = money::typed(text(values, "amount"), &pounds).and_then(|n| if n > 0 { Ok(n) } else { Err("Enter an amount above zero".into()) });
        let mut errors = vec![];
        if let Err(error) = &pence {
            errors.push(("amount".to_owned(), error.clone()));
        }
        match (&source, &destination) {
            (None, _) => errors.push(("source".into(), "Choose where the money comes from".into())),
            (_, None) => errors.push(("destination".into(), "Choose where the money goes".into())),
            (Some(from), Some(to)) if from.pot == to.pot => errors.push(("destination".into(), "One side must be an account and the other a pot".into())),
            _ => {}
        }
        let (Ok(pence), Some(from), Some(to), true) = (pence, source, destination, errors.is_empty()) else {
            return Err(kit::invalid(screen, payload, &errors));
        };
        kit::typed(screen, payload);
        let shown = money::write(pence, &pounds);
        let name = |place: &Place| if place.pot { format!("the pot “{}”", place.name) } else { format!("your {}", place.name) };
        let question = format!("{shown} will move from {} to {}.", name(&from), name(&to));
        if !kit::confirm(ctx, &format!("Transfer {shown}?"), &question, "Transfer").await? {
            return Ok(After::Redraw);
        }
        // Monzo makes one transfer per mark. The same transfer keeps its mark until it succeeded, so
        // trying again after a lost connection cannot move the money twice.
        let same = json!([from.id, to.id, pence]);
        if screen["attempt"]["same"] != same {
            kit::set(screen, "attempt", json!({"same": same, "mark": kit::random_hex(16)?}));
        }
        let mark = text(&screen["attempt"], "mark").to_owned();
        let (pot, account, verb, side) = if to.pot { (&to, &from, "deposit", "source_account_id") } else { (&from, &to, "withdraw", "destination_account_id") };
        let fields = [(side, account.id.clone()), ("amount", pence.to_string()), ("dedupe_id", mark)].map(|(name, value)| (name.to_owned(), value));
        let path = format!("/pots/{}/{verb}", segment(&json!(pot.id)));
        let session = self.session(ctx).await?;
        if let Err(fault) = session.put(&path, fields.into()).await {
            if fault.title == kit::UNSURE {
                return Err(Fault::titled(kit::UNSURE, "Monzo did not answer. Look in the Monzo app. Pressing Transfer again here with the same details is safe: Monzo makes this transfer only once."));
            }
            return Err(fault);
        }
        kit::set(screen, "attempt", Value::Null);
        Ok(After::Done(format!("Transferred {shown}"), format!("To {}", name(&to))))
    }
}

impl App for Monzo {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": if self.transfer { "transfer" } else { "accounts" }})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let kind = text(screen, "kind").to_owned();
        if kind == "code" || !self.client.ready() || kit::still_there(screen) {
            return Ok(());
        }
        let session = Session::open(ctx, &self.client).await?;
        kit::set(screen, "signed-in", json!(session.is_some()));
        let Some(mut session) = session else { return Ok(()) };
        let rows = match kind.as_str() {
            "transactions" => self.payments(&mut session, text(screen, "account")).await?,
            _ => overview(&mut session, kind == "accounts").await?,
        };
        kit::set(screen, "rows", Value::Array(rows));
        kit::set(screen, "values", Value::Null);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "code" => code_form(screen, view),
            _ if !self.client.ready() => guide(view),
            _ if screen["signed-in"] != true => sign_in(view),
            "transactions" => transactions(screen, view),
            "transfer" => transfer_form(screen, view),
            _ => accounts(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "sign-in" => {
                let (url, mark) = self.client.page()?;
                ui::open_url(ctx, &url).await?;
                Ok(After::Push(json!({"kind": "code", "url": url, "mark": mark})))
            }
            "connect" => {
                let code = session::pasted_code(text(&payload["formValues"], "codeSecret"), text(screen, "mark"))
                    .map_err(|error| kit::invalid(screen, payload, &[("codeSecret".into(), error)]))?;
                self.client.finish(ctx, &code).await?;
                Ok(After::Done("Monzo Connected".into(), "Now approve the access in the Monzo app".into()))
            }
            "sign-out" => {
                if kit::confirm(ctx, "Sign Out of Monzo?", "The saved sign-in is deleted from this computer.", "Sign Out").await? {
                    session::sign_out(ctx).await?;
                    return Ok(After::Reload);
                }
                Ok(After::Redraw)
            }
            "source" | "destination" => {
                let known = places(kit::array(&screen["rows"]));
                let chosen = payload["formValues"]["value"].clone();
                let other = if verb == "source" { "destination" } else { "source" };
                let mut values = screen["values"].clone();
                // Two accounts or two pots cannot be combined, so the other side is cleared.
                if let (Some(a), Some(b)) = (find(&known, &chosen), find(&known, &values[other])) {
                    if a.pot == b.pot {
                        kit::set(&mut values, other, json!(""));
                    }
                }
                kit::set(&mut values, verb, chosen);
                kit::set(screen, "values", values);
                kit::set(screen, "errors", Value::Null);
                Ok(After::Redraw)
            }
            "transfer" => self.transfer(ctx, payload, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Monzo { client: Client::new(&payload["preferences"]), transfer: command == "transfer_money" };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_are_listed_once() {
        let pot = json!({"id": "pot_1", "name": "Отпуск"});
        let rows = [json!({"account": {"id": "acc_1", "type": "uk_retail"}, "pots": [pot]}), json!({"account": {"id": "acc_2", "type": "uk_retail_joint"}, "pots": [pot, {"id": ""}]})];
        let all = places(&rows);
        assert_eq!(all.iter().map(|p| (p.name.as_str(), p.pot)).collect::<Vec<_>>(), [("Current Account", false), ("Отпуск", true), ("Joint Account", false)]);
        assert_eq!(find(&all, &json!("pot_1")), all.get(1));
        assert_eq!((find(&all, &json!("")), find(&all, &json!(null))), (None, None));
    }

    #[test]
    fn unknown_accounts_have_a_name() {
        assert_eq!(account_title(&json!({"type": "uk_business"})), "Uk Business");
        assert_eq!(account_title(&json!({})), "Account");
    }
}
