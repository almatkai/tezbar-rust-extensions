//! Berlin's waste guide and collection dates, from the public pages of BSR.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use chrono::{Datelike, Local, Months, NaiveDate};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc, time::{Duration, Instant}};
use tezbar_extension_sdk::{encode_component, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};
use tokio::sync::Mutex;

const GUIDE: &str = "https://www.bsr.de/abc-synonyms.json";
const FORMS: &str = "https://umnewforms.bsr.de/p/de.bsr.adressen.app";
const CALENDAR: &str = "https://www.bsr.de/abfuhrkalender";
const SERVICE: &str = "BSR";
/// The guide has two megabytes and changes rarely.
const FRESH: Duration = Duration::from_secs(6 * 3600);

struct Waste {
    calendar: bool,
    street: String,
    number: String,
}

// ---------------------------------------------------------------- the guide

#[derive(Clone, Debug, PartialEq)]
struct Item {
    id: String,
    name: String,
    kind: String,
    bins: String,
    color: &'static str,
    tip: String,
}

/// HTML as plain text. Blocks become lines.
fn plain(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('>') else {
            rest = &rest[open..];
            break;
        };
        let tag = rest[open + 1..open + close].trim_start_matches('/').to_lowercase();
        let name = tag.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default();
        out.push(if ["p", "br", "li", "ul", "ol", "div", "h1", "h2", "h3", "h4", "tr"].contains(&name) { '\n' } else { ' ' });
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    for (code, sign) in [("&nbsp;", " "), ("&shy;", ""), ("&quot;", "\""), ("&#39;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")] {
        out = out.replace(code, sign);
    }
    out.lines().map(|line| ui::clean_line(line, 4000)).filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n")
}

fn item(raw: &Value) -> Option<Item> {
    let (id, name) = (text(raw, "id"), ui::clean_line(text(raw, "synonymTitle"), 200));
    if name.is_empty() || id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let bins: Vec<String> = kit::array(&raw["synonymDisposalPositive"]).iter().map(kit::show).filter(|bin| !bin.is_empty()).collect();
    Some(Item {
        id: id.into(),
        name,
        kind: ui::clean_line(text(raw, "fractionTitle"), 200),
        bins: bins.join(", "),
        color: match text(raw, "iconColorVariant") {
            "grey" => "gray",
            "brown" => "#8a5a2b",
            "blue" => "blue",
            "yellow" => "yellow",
            "green" => "green",
            "brick" => "orange",
            _ => "",
        },
        tip: ui::bounded(&plain(raw["widgetsText"][0][1].as_str().unwrap_or_default()), 3000),
    })
}

async fn guide(reuse: bool) -> Result<Arc<Vec<Item>>, Fault> {
    static KEPT: Mutex<Option<(Instant, Arc<Vec<Item>>)>> = Mutex::const_new(None);
    let mut kept = KEPT.lock().await;
    if let Some((_, items)) = kept.as_ref().filter(|(at, _)| reuse && at.elapsed() < FRESH) {
        return Ok(items.clone());
    }
    let raw = kit::judge(kit::read(|| Request::get(GUIDE).limit(16 * 1024 * 1024)).await?, SERVICE)?;
    let items: Vec<Item> = kit::array(&raw).iter().filter_map(item).collect();
    if items.is_empty() {
        return Err(Fault::titled("No Waste Guide", "BSR sent an empty list. Try again later."));
    }
    let items = Arc::new(items);
    *kept = Some((Instant::now(), items.clone()));
    Ok(items)
}

/// Names that start with the words come first, then other names, then kinds of waste.
fn search(items: &[Item], query: &str) -> (Vec<Item>, usize) {
    let query = query.trim().to_lowercase();
    let rank = |item: &Item| {
        let name = item.name.to_lowercase();
        if name.starts_with(&query) {
            Some(0)
        } else if name.contains(&query) {
            Some(1)
        } else {
            item.kind.to_lowercase().contains(&query).then_some(2)
        }
    };
    let mut found: Vec<(u8, &Item)> = items.iter().filter_map(|item| Some((rank(item)?, item))).collect();
    found.sort_by_key(|(rank, item)| (*rank, item.name.to_lowercase()));
    let total = found.len();
    (found.into_iter().take(kit::ROWS).map(|(_, item)| item.clone()).collect(), total)
}

fn page_of(name: &str, id: &str) -> String {
    let words = name.to_lowercase().split_whitespace().collect::<Vec<_>>().join("-");
    let slug: String = words.chars().filter(|c| c.is_ascii_alphanumeric() || "-äöüß".contains(*c)).collect();
    format!("https://www.bsr.de/{slug}-{id}")
}

fn search_page(query: &str) -> String {
    format!("https://www.bsr.de/suche?q={}", encode_component(if query.is_empty() { "Abfall" } else { query }))
}

// ---------------------------------------------------------------- the calendar

/// Dates and what is collected on them.
fn events(ics: &str) -> Vec<(NaiveDate, String)> {
    // Long lines are folded: the next one starts with a space.
    let ics = ics.replace("\r\n", "\n").replace("\n ", "").replace("\n\t", "");
    ics.split("BEGIN:VEVENT")
        .skip(1)
        .filter_map(|event| {
            let value = |name: &str| {
                event.lines().find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    (key.split(';').next() == Some(name)).then(|| value.trim())
                })
            };
            let day = value("DTSTART")?;
            let day = NaiveDate::parse_from_str(day.get(..8)?, "%Y%m%d").ok()?;
            let what = ui::clean_line(&value("SUMMARY")?.replace("\\,", ",").replace("\\;", ";"), 200);
            (!what.is_empty()).then_some((day, what))
        })
        .collect()
}

fn bin(what: &str) -> &'static str {
    let lower = what.to_lowercase();
    let signs = [("haus", "⚫"), ("rest", "⚫"), ("bio", "🟤"), ("papier", "🔵"), ("wertstoff", "🟡"), ("glas", "🟢"), ("sperr", "🔴"), ("baum", "🎄"), ("bäume", "🎄")];
    signs.iter().find(|(part, _)| lower.contains(part)).map_or("🗑", |(_, sign)| sign)
}

impl Waste {
    async fn collections(&self) -> Result<Vec<Value>, Fault> {
        if self.street.is_empty() || self.number.is_empty() {
            return Err(Fault::setup("Enter Your Address", "Enter your street and house number in Berlin in the extension settings.", Some(("Open BSR Calendar", CALENDAR))));
        }
        let url = kit::address(&format!("{FORMS}/plzSet/plzSet"), &[("searchQuery", &format!("{}:::{}", self.street, self.number))]);
        let found = kit::judge(kit::read(|| Request::get(url.as_str())).await?, SERVICE)?;
        let address = kit::id(&found[0]["value"]);
        if address.is_empty() {
            return Err(Fault::setup("Address Not Found", "BSR does not know this street and house number. Check both in the extension settings.", Some(("Open BSR Calendar", CALENDAR))));
        }
        let today = Local::now().date_naive();
        let next = today.with_day(1).and_then(|first| first.checked_add_months(Months::new(1))).unwrap_or(today);
        let month = |day: NaiveDate| {
            let url = format!("{FORMS}/abfuhr/kalender/ics/{}?year={}&month={}", encode_component(&address), day.year(), day.month());
            async move {
                let reply = kit::read(|| Request::get(url.as_str())).await?;
                if reply.ok() { Ok(events(&reply.text())) } else { Err(kit::judge(reply, SERVICE).err().unwrap_or_else(|| "BSR sent no calendar".into())) }
            }
        };
        let (first, second) = tokio::join!(month(today), month(next));
        let mut days = BTreeMap::<NaiveDate, Vec<String>>::new();
        for (day, what) in first?.into_iter().chain(second?).filter(|(day, _)| *day >= today) {
            let list = days.entry(day).or_default();
            if !list.contains(&what) {
                list.push(what);
            }
        }
        Ok(days.into_iter().take(kit::ROWS).map(|(day, list)| json!({"day": day.to_string(), "what": list})).collect())
    }

    fn calendar(&self, screen: &Value, view: &mut View) -> Page {
        let title = format!("{} {}", self.street, self.number);
        let refresh = kit::refresh(view);
        let site = view.action("Open BSR Calendar", "open", CALENDAR);
        let settings = view.action("Open Settings", "settings", Value::Null);
        let today = Local::now().date_naive();
        let rows: Vec<Value> = kit::array(&screen["rows"])
            .iter()
            .filter_map(|row| {
                let day: NaiveDate = text(row, "day").parse().ok()?;
                let list: Vec<&str> = kit::array(&row["what"]).iter().filter_map(Value::as_str).collect();
                let shown = day.format("%A, %-d %B %Y").to_string();
                let what = list.iter().map(|what| format!("{} {what}", bin(what))).collect::<Vec<_>>().join("  ");
                let near = match (day - today).num_days() { 0 => kit::tag("Today", "red"), 1 => kit::tag("Tomorrow", "orange"), n => kit::note(format!("in {n} days")) };
                let copy = kit::copy(view, "Copy Date", &format!("{shown}: {}", list.join(", ")), "Date Copied");
                Some(Row { id: text(row, "day"), title: &shown, subtitle: &what, icon: kit::icon("calendar", "blue"), accessories: vec![near], actions: vec![copy, site.clone(), settings.clone(), refresh.clone()], ..Row::default() }.build())
            })
            .collect();
        if rows.is_empty() {
            let nothing = ui::empty("List.EmptyView", "No Collection Dates", "BSR lists no date for this month and the next.", &[refresh, site, settings]);
            return Page::new(title, kit::list(vec![nothing], json!({})));
        }
        Page::new(title, kit::list(rows, json!({"searchBarPlaceholder": "Filter dates"})))
    }
}

impl App for Waste {
    fn home(&self, _payload: &Value) -> Value {
        if self.calendar { json!({"kind": "calendar"}) } else { json!({"kind": "guide", "server": true, "query": ""}) }
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "calendar" => screen["rows"] = Value::Array(self.collections().await?),
            "guide" => {
                let query = text(screen, "query").to_owned();
                let reuse = screen["searching"] == true || screen["asked"].is_null();
                screen["asked"] = json!(true);
                let items = guide(reuse).await.map_err(|fault| Fault { link: Some(("Search on BSR.de".into(), search_page(&query))), ..fault })?;
                let (found, total) = search(&items, &query);
                screen["rows"] = found.iter().map(|i| json!({"id": i.id, "name": i.name, "kind": i.kind, "bins": i.bins, "color": i.color, "tip": i.tip})).collect();
                screen["total"] = json!(total);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "calendar" => return self.calendar(screen, view),
            "item" => {
                let row = &screen["row"];
                let name = text(row, "name");
                let markdown = format!("# {}\n\n{}", ui::escape_markdown(name), ui::escape_markdown(text(row, "tip")).replace('\n', "\n\n"));
                let actions = vec![view.action("Open on BSR.de", "open", page_of(name, text(row, "id"))), kit::copy(view, "Copy Tip", text(row, "tip"), "Tip Copied")];
                return Page::new(name, kit::detail(&markdown, &[("Kind of Waste", text(row, "kind").into()), ("Goes Into", text(row, "bins").into())], actions));
            }
            _ => {}
        }
        let query = text(screen, "query");
        let refresh = kit::refresh(view);
        let site = view.action("Search on BSR.de", "open", search_page(query));
        let props = json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": "Type a kind of waste, in German"});
        let rows = kit::array(&screen["rows"]);
        if rows.is_empty() {
            let nothing = ui::empty("List.EmptyView", "Nothing Found", "The guide is in German. Try another word, or search the BSR website.", &[site, refresh]);
            return Page::new("Search Waste", kit::list(vec![nothing], props));
        }
        let items = rows
            .iter()
            .map(|row| {
                let (name, tip, bins) = (text(row, "name"), text(row, "tip"), text(row, "bins"));
                let mut actions = vec![];
                if !tip.is_empty() {
                    actions.push(view.action("Show Disposal Tip", "push", json!({"kind": "item", "row": row})));
                }
                actions.push(view.action("Open on BSR.de", "open", page_of(name, text(row, "id"))));
                if !tip.is_empty() {
                    actions.push(kit::copy(view, "Copy Disposal Tip", tip, "Tip Copied"));
                }
                actions.push(refresh.clone());
                let color = Some(text(row, "color")).filter(|c| !c.is_empty()).unwrap_or("gray");
                Row { id: text(row, "id"), title: name, subtitle: text(row, "kind"), icon: kit::icon("trash", color), accessories: vec![kit::tag(bins, color)], actions, ..Row::default() }.build()
            })
            .collect();
        let total = screen["total"].as_u64().unwrap_or(0) as usize;
        let title = if total > rows.len() { format!("First {} of {total}, type to search", rows.len()) } else { "Results".to_owned() };
        Page::new("Search Waste", kit::list(vec![ui::section(&title, items)], props))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preference = |name: &str| ui::clean_line(text(&payload["preferences"], name), 200);
    let app = Waste { calendar: command == "collection-calendar", street: preference("street"), number: preference("houseNumber") };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: &str) -> Item {
        item(&json!({"id": "a1", "synonymTitle": name, "fractionTitle": kind, "synonymDisposalPositive": ["Tonne", null], "iconColorVariant": "brown",
                     "widgetsText": [["x", "<ul><li>Bitte &amp; danke</li><li>nur <b>so</b></li></ul>"]]})).unwrap()
    }

    #[test]
    fn an_entry_becomes_plain_text() {
        let kuchen = entry("Kuchen", "Bioabfall");
        assert_eq!((kuchen.bins.as_str(), kuchen.tip.as_str(), kuchen.color), ("Tonne", "Bitte & danke\nnur so", "#8a5a2b"));
        assert_eq!(plain("1 < 2"), "1 < 2");
        assert_eq!(plain("<p>ä<br/>ö 🙂"), "ä\nö 🙂");
        for bad in [json!(null), json!({"id": "a/b", "synonymTitle": "x"}), json!({"id": "a"})] {
            assert_eq!(item(&bad), None);
        }
    }

    #[test]
    fn better_matches_come_first() {
        let items = [entry("Altglas", "Glas"), entry("Glasbruch", "Glas"), entry("Flasche", "Glas"), entry("Öl", "Gift")];
        let names = |query: &str| search(&items, query).0.iter().map(|i| i.name.clone()).collect::<Vec<_>>();
        assert_eq!(names("GLAS"), ["Glasbruch", "Altglas", "Flasche"]);
        assert_eq!(names("öl"), ["Öl"]);
        assert_eq!((names("").len(), names("мусор").len()), (4, 0));
        let many = vec![entry("x", "y"); 300];
        assert_eq!((search(&many, "").0.len(), search(&many, "").1), (kit::ROWS, 300));
    }

    #[test]
    fn addresses_of_pages() {
        assert_eq!(page_of("Töpfe (groß) & Pfannen", "ff1"), "https://www.bsr.de/töpfe-groß--pfannen-ff1");
        assert!(search_page("a&b").ends_with("?q=a%26b") && search_page("").ends_with("?q=Abfall"));
    }

    #[test]
    fn calendar_files_are_read() {
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20270102\r\nSUMMARY:Abholung Haus\r\n müll\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nDTSTART:20271399\r\nSUMMARY:x\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nDTSTART:2027010ü\r\nSUMMARY:x\r\nEND:VEVENT";
        assert_eq!(events(ics), [(NaiveDate::from_ymd_opt(2027, 1, 2).unwrap(), "Abholung Hausmüll".to_owned())]);
        assert!(events("<html>").is_empty());
        assert_eq!((bin("Abholung Hausmüll"), bin("Biogut"), bin("Weihnachtsbäume"), bin("?")), ("⚫", "🟤", "🎄", "🗑"));
    }
}
