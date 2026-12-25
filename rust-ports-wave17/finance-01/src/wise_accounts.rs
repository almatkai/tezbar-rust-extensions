//! Profiles, balances and activity of a Wise account. Read only.
use crate::{
    kit::{self, text, After, App, Fact, Fault, Page, Row, View},
    money, secrets,
    tray::{self, Menu, Source},
};
use chrono::{DateTime, Local, NaiveTime, SecondsFormat, TimeZone, Utc};
use serde_json::{json, Value};
use std::{collections::BTreeSet, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://api.transferwise.com";
const SITE: &str = "https://wise.com";
const SERVICE: &str = "Wise";

#[derive(Clone, Default)]
struct Wise {
    token: String,
    main: String,
    empty: bool,
    command: String,
}

/// The settings page where a token is made.
const TOKENS: (&str, &str) = ("Open Wise Settings", "https://wise.com/settings/");

fn segment(id: &str) -> String {
    sdk::encode_component(id)
}

impl Wise {
    fn new(payload: &Value, command: &str) -> Self {
        let preferences = &payload["preferences"];
        Self {
            token: text(preferences, "wiseReadApiToken").trim().to_owned(),
            main: text(preferences, "mainProfileId").trim().to_owned(),
            empty: preferences["displayEmptyBalances"] == true,
            command: command.into(),
        }
    }

    async fn get(&self, path: &str) -> Result<Value, Fault> {
        if self.token.is_empty() {
            return Err(Fault::setup("Set Up Wise", "Create an API token with read-only access in your Wise settings and paste it into the extension settings.", Some(TOKENS)));
        }
        let reply = kit::read(|| Request::get(format!("{API}/{path}")).bearer(&self.token)).await?;
        match reply.status {
            401 => Err(Fault::setup("API Key Not Accepted", "Wise did not accept the API key. Create a new token in your Wise settings and paste it into the extension settings.", Some(TOKENS))),
            403 => Err(Fault::setup("No Access", "This API key may not read this profile. Check the profile ID and the rights of the key.", Some(TOKENS))),
            404 => Err(Fault::setup("Profile Not Found", "Wise does not know this profile ID. “Get Profiles” lists the IDs of your profiles.", None)),
            _ => kit::judge(reply, SERVICE),
        }
    }

    async fn rows(&self, path: &str, list: Option<&str>) -> Result<Vec<Value>, Fault> {
        let mut answer = self.get(path).await?;
        let found = match list {
            Some(name) => answer.get_mut(name).map(Value::take),
            None => Some(answer),
        };
        match found {
            Some(Value::Array(rows)) => Ok(rows),
            _ => Err(Fault::titled("Unreadable Answer", "Wise sent something unexpected. Try again later.")),
        }
    }

    async fn balances(&self, profile: &str) -> Result<Vec<Value>, Fault> {
        self.rows(&format!("v4/profiles/{}/balances?types=STANDARD,SAVINGS", segment(profile)), None).await
    }

    fn shown<'a>(&self, balances: &'a [Value]) -> Vec<&'a Value> {
        balances.iter().filter(|balance| self.empty || money::from_json(&balance["amount"]["value"], 6).is_some_and(|value| value > 0)).collect()
    }
}

/// "EUR 1,234.50", with the decimals of the currency.
fn amount(value: &Value) -> String {
    let code = ui::clean_line(text(value, "currency"), 10);
    let style = money::Style::plain(money::currency_digits(&code), "");
    money::from_json(&value["value"], style.scale).map_or_else(String::new, |minor| format!("{code} {}", money::write(minor, &style)))
}

/// Wise marks up its texts, as in `<positive>+ 5 EUR</positive>`.
fn plain(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find('<') {
        let (before, tag) = rest.split_at(start);
        out.push_str(before);
        match tag.find('>') {
            Some(end) => rest = tag.get(end + 1..).unwrap_or_default(),
            None => {
                rest = tag;
                break;
            }
        }
    }
    out.push_str(rest);
    ui::clean_line(&out, 300)
}

/// Whether money came in.
fn positive(raw: &str) -> bool {
    raw.split_once("<positive>").is_some_and(|(_, rest)| rest.contains('+') && rest.contains("</positive>"))
}

fn moment(raw: &str) -> String {
    raw.parse::<DateTime<Utc>>().map_or_else(|_| ui::clean_line(raw, 40), |time| time.with_timezone(&Local).format("%a, %b %-d, %Y %H:%M").to_string())
}

fn profile_name(profile: &Value) -> String {
    let details = &profile["details"];
    let pick = |name: &str| [text(profile, name), text(details, name)].into_iter().find(|s| !s.is_empty()).unwrap_or_default().to_owned();
    if text(profile, "type").eq_ignore_ascii_case("personal") {
        return ui::clean_line(&format!("{} {}", pick("firstName"), pick("lastName")), 200);
    }
    ["name", "businessName"].into_iter().map(pick).find(|s| !s.is_empty()).unwrap_or_default()
}

fn activity_link(activity: &Value) -> String {
    let resource = &activity["resource"];
    format!("{SITE}/transactions/activities/by-resource/{}/{}", segment(&kit::id(&resource["type"])), segment(&kit::id(&resource["id"])))
}

fn balance_link(balance: &Value) -> String {
    format!("{SITE}/balances/{}", segment(&kit::id(&balance["id"])))
}

fn browse(view: &mut View, url: &str) -> Vec<String> {
    vec![view.action("Open in Browser", "open", url), kit::copy(view, "Copy Link", url, "Copied Link"), kit::refresh(view)]
}

fn none(view: &mut View, title: &str, message: &str) -> Vec<Value> {
    let actions = vec![kit::refresh(view)];
    vec![ui::empty("List.EmptyView", title, message, &actions)]
}

fn profiles(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for profile in kit::array(&screen["rows"]).iter().take(kit::ROWS) {
        let id = kit::id(&profile["id"]);
        let kind = kit::title_case(text(profile, "type"));
        let mut actions = vec![kit::copy(view, "Copy Profile ID", &id, "Copied Profile ID"), view.action("Copy Profile ID and Open Settings", "main", id.as_str())];
        actions.push(view.action("Show Balances", "push", json!({"kind": "balances", "profile": id})));
        kit::key(view, "b");
        actions.push(view.action("Show Transactions", "push", json!({"kind": "transactions", "profile": id})));
        kit::key(view, "t");
        actions.push(kit::refresh(view));
        let icon = if kind == "Personal" { "👤" } else { "💼" };
        rows.push(Row { id: &id, title: &profile_name(profile), subtitle: &id, icon: json!(icon), accessories: vec![kit::note(kind)], actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        rows = none(view, "No Profiles Found", "This API key gives access to no profile.");
    }
    Page::new("Wise Profiles", kit::list(rows, json!({"searchBarPlaceholder": "Search profiles"})))
}

impl Wise {
    fn balance_page(&self, screen: &Value, view: &mut View) -> Page {
        let all = kit::array(&screen["rows"]);
        let mut rows = vec![];
        for balance in self.shown(all).into_iter().take(kit::ROWS) {
            let (id, name) = (kit::id(&balance["id"]), ui::clean_line(text(balance, "name"), 200));
            let standard = text(balance, "type") == "STANDARD";
            let kind = kit::title_case(text(balance, "type"));
            let emoji = if balance["icon"]["type"] == "EMOJI" { text(&balance["icon"], "value") } else { "" };
            let link = balance_link(balance);
            let mut row = Row {
                id: &id,
                title: &amount(&balance["amount"]),
                subtitle: &kind,
                icon: if emoji.is_empty() { kit::glyph("¤", if standard { "blue" } else { "yellow" }) } else { json!(ui::clean_line(emoji, 40)) },
                accessories: vec![kit::tag(name.clone(), "blue")],
                keywords: vec![name.clone(), text(balance, "currency").to_owned()],
                actions: browse(view, &link),
            }
            .build();
            kit::aside(&mut row, "", vec![
                Fact::Link("Open in Browser", "wise.com".into(), link),
                Fact::Label("ID", id.clone()),
                Fact::Tags("Type", vec![(kind, if standard { "blue" } else { "yellow" })]),
                Fact::Label("Name", if name.is_empty() { "None".into() } else { name }),
                Fact::Label("Amount", amount(&balance["amount"])),
                Fact::Label("Cash Amount", amount(&balance["cashAmount"])),
                Fact::Label("Reserved Amount", amount(&balance["reservedAmount"])),
            ]);
            rows.push(row);
        }
        if rows.is_empty() {
            rows = none(view, "No Balance Found", if all.is_empty() { "This profile has no balances." } else { "All balances are empty. “Display Empty Balances” in the settings shows them." });
        }
        Page::new("Wise Balances", kit::list(rows, json!({"isShowingDetail": true, "searchBarPlaceholder": "Search balances"})))
    }
}

fn transactions(screen: &Value, view: &mut View) -> Page {
    let all = kit::array(&screen["rows"]);
    let filter = text(screen, "filter");
    let kinds: BTreeSet<&str> = all.iter().map(|activity| text(activity, "type")).filter(|kind| !kind.is_empty()).collect();
    let options: Vec<(String, String)> = std::iter::once((String::new(), "All Types".to_owned())).chain(kinds.into_iter().map(|kind| (kind.to_owned(), kit::title_case(kind)))).collect();
    let menu = view.dropdown("Filter by activity type", filter, "filter", options.iter().map(|(value, title)| (value.as_str(), title.as_str())));
    let mut rows = vec![];
    for (index, activity) in all.iter().filter(|activity| filter.is_empty() || text(activity, "type") == filter).take(kit::ROWS).enumerate() {
        let (description, raw) = (ui::clean_line(text(activity, "description"), 300), text(activity, "primaryAmount"));
        let (title, primary) = (plain(text(activity, "title")), ui::clean_line(&plain(raw).replacen('+', "", 1), 100));
        let received = positive(raw);
        let mark = match description.as_str() {
            "Sent" => vec![kit::tag("->", "red")],
            "" if received => vec![kit::tag("<-", "green")],
            other => vec![kit::tag(other, "blue")],
        };
        let link = activity_link(activity);
        let mut row = Row {
            id: &index.to_string(),
            title: &title,
            subtitle: &primary,
            accessories: mark,
            keywords: vec![description.clone(), primary.clone()],
            actions: browse(view, &link),
            ..Row::default()
        }
        .build();
        kit::aside(&mut row, "", vec![
            Fact::Link("Open in Browser", "wise.com".into(), link),
            Fact::Label("ID", kit::id(&activity["resource"]["id"])),
            Fact::Tags("Type", vec![(kit::title_case(text(activity, "type")), "blue")]),
            Fact::Label("Name", title.clone()),
            Fact::Label("Description", if description.is_empty() && received { "Received".into() } else { description }),
            Fact::Label("Primary Amount", primary.clone()),
            Fact::Label("Secondary Amount", plain(text(activity, "secondaryAmount"))),
            Fact::Label("Status", kit::title_case(text(activity, "status"))),
            Fact::Label("Date", moment(text(activity, "createdOn"))),
        ]);
        rows.push(row);
    }
    if rows.is_empty() {
        rows = none(view, "No Transaction Found", "This profile has no activity to show.");
    }
    Page::new("Wise Transactions (Last 100)", kit::list(rows, json!({"isShowingDetail": true, "searchBarPlaceholder": "Search, for example Netflix", "searchBarAccessory": menu})))
}

impl App for Wise {
    fn home(&self, payload: &Value) -> Value {
        let asked = text(&payload["argumentValues"], "profileId").trim();
        let kind = match self.command.as_str() {
            "get-balances" => "balances",
            "get-transactions" => "transactions",
            _ => "profiles",
        };
        json!({"kind": kind, "profile": if asked.is_empty() { &self.main } else { asked }})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        tray::follow(ctx, json!({"token": self.token}), Balances::settings(self)).await?;
        let (kind, profile) = (text(screen, "kind"), text(screen, "profile"));
        let rows = match kind {
            "profiles" => self.rows("v2/profiles", None).await?,
            _ if profile.is_empty() && !self.token.is_empty() => {
                return Err(Fault::setup("Which Profile?", "Set your Main Profile ID in the settings, or enter an ID with the command. “Get Profiles” lists the IDs.", None));
            }
            "balances" => self.balances(profile).await?,
            _ => self.rows(&format!("v1/profiles/{}/activities?size=100", segment(profile)), Some("activities")).await?,
        };
        kit::set(screen, "rows", Value::Array(rows));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "balances" => self.balance_page(screen, view),
            "transactions" => transactions(screen, view),
            _ => profiles(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "filter" => kit::set(screen, "filter", payload["formValues"]["value"].clone()),
            "main" => {
                ui::copy_text(ctx, data.as_str().unwrap_or_default(), "").await?;
                kit::open_settings(ctx).await?;
                return Ok(After::Said("Copied Profile ID".into(), "Paste it as the Main Profile ID".into()));
            }
            _ => {}
        }
        Ok(After::Redraw)
    }
}

/// The menu bar item. Its token is kept encrypted, because background work gets no preferences.
pub struct Balances;

impl Balances {
    fn settings(wise: &Wise) -> Value {
        json!({"mainProfileId": wise.main, "displayEmptyBalances": wise.empty})
    }
}

/// Local midnight, written as UTC.
fn midnight() -> String {
    let today = Local::now().date_naive().and_time(NaiveTime::MIN);
    let start = Local.from_local_datetime(&today).earliest().map_or_else(Utc::now, |time| time.with_timezone(&Utc));
    start.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn menu(wise: &Wise, balances: &[Value], today: &[Value]) -> Menu {
    let mut menu = Menu::named("Wise balances and today's payments");
    menu.label("Balances");
    let shown = wise.shown(balances);
    for balance in &shown {
        let name = ui::clean_line(text(balance, "name"), 100);
        let line = amount(&balance["amount"]);
        menu.link(&if name.is_empty() { line } else { format!("{line} · {name}") }, &balance_link(balance));
    }
    if shown.is_empty() {
        menu.label("No balance found");
    }
    menu.separator();
    menu.label("Today's Payments");
    let mut any = false;
    for activity in today.iter().filter(|activity| text(activity, "status") != "CANCELLED") {
        any = true;
        menu.link(&format!("{} · {}", plain(text(activity, "title")), plain(text(activity, "primaryAmount"))), &activity_link(activity));
    }
    if !any {
        menu.label("No transaction found today");
    }
    menu.separator();
    menu.link("Open Wise", SITE);
    menu
}

impl Source for Balances {
    const KEY: &'static str = "display-balances";
    const NAME: &'static str = "Wise";

    fn every(_preferences: &Value) -> Duration {
        Duration::from_secs(300)
    }

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Menu, String> {
        let access = secrets::load(ctx, tray::VAULT).await?;
        let wise = Wise { token: text(&access, "token").into(), main: text(preferences, "mainProfileId").into(), empty: preferences["displayEmptyBalances"] == true, command: String::new() };
        if wise.token.is_empty() || wise.main.is_empty() {
            return Err(format!("Set the Wise {} in the settings, then run the command again", if wise.token.is_empty() { "API Key" } else { "Main Profile ID" }));
        }
        let balances = wise.balances(&wise.main).await?;
        let path = format!("v1/profiles/{}/activities?size=10&since={}", segment(&wise.main), segment(&midnight()));
        Ok(menu(&wise, &balances, &wise.rows(&path, Some("activities")).await?))
    }

    async fn clicked(_ctx: &ExtensionContext, _data: &Value) -> Result<(), String> {
        Ok(())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut wise = Wise::new(payload, command);
    if command != Balances::KEY {
        return kit::serve(&wise, ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let asked = text(&payload["argumentValues"], "profileId").trim();
    if !asked.is_empty() {
        wise.main = asked.into();
    }
    tray::keep(ctx, json!({"token": wise.token})).await?;
    tray::enable::<Balances>(ctx, Balances::settings(&wise)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marked_up_texts_are_read() {
        assert_eq!(plain("<strong>Кафе «Мост»</strong> 😀"), "Кафе «Мост» 😀");
        assert_eq!((plain("a < b"), plain("<a"), plain("")), ("a < b".into(), "<a".into(), String::new()));
        assert!(positive("<positive>+ 5 EUR</positive>") && !positive("5 EUR") && !positive("<positive>5</positive>"));
    }

    #[test]
    fn amounts_keep_every_cent() {
        assert_eq!(amount(&json!({"value": 1234567.1, "currency": "EUR"})), "EUR 1,234,567.10");
        assert_eq!(amount(&json!({"value": 1500, "currency": "JPY"})), "JPY 1,500");
        assert_eq!(amount(&json!({"value": 0.29, "currency": "USD"})), "USD 0.29");
        assert_eq!(amount(&json!(null)), "");
    }

    #[test]
    fn names_links_and_filters() {
        assert_eq!(profile_name(&json!({"type": "PERSONAL", "firstName": "Анна", "lastName": "К"})), "Анна К");
        assert_eq!(profile_name(&json!({"type": "personal", "details": {"firstName": "A", "lastName": "B"}})), "A B");
        assert_eq!(profile_name(&json!({"type": "BUSINESS", "businessName": "Shop"})), "Shop");
        assert_eq!(activity_link(&json!({"resource": {"type": "CARD", "id": "a/b"}})), "https://wise.com/transactions/activities/by-resource/CARD/a%2Fb");
        let balances = [json!({"amount": {"value": 0}}), json!({"amount": {"value": 0.01}}), json!({"amount": {"value": -5}})];
        assert_eq!(Wise::default().shown(&balances).len(), 1);
        assert_eq!(Wise { empty: true, ..Wise::default() }.shown(&balances).len(), 3);
        assert!(midnight().ends_with('Z') && midnight().contains('T'));
        assert_eq!(moment("soon"), "soon");
    }
}
