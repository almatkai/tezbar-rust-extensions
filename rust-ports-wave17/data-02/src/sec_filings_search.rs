//! The annual (10-K) and current (8-K) reports of a company, from the public data of the SEC.
//!
//! The SEC asks programs to name themselves and to stay below ten requests a second. The requests
//! carry the name of this program, and opening a company takes three, one after the other.
use crate::kit::{self, array, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const TICKERS: &str = "https://ticker-2e1ica8b9.now.sh/keyword/";
const COMPANIES: &str = "https://efts.sec.gov/LATEST/search-index";
const FILINGS: &str = "https://data.sec.gov/submissions/CIK";
const ARCHIVE: &str = "https://www.sec.gov/Archives/edgar/data";
const SIZE: usize = 24 * 1024 * 1024;

struct Sec;

fn meaning(form: &str) -> &'static str {
    match form {
        "10-K" => "The annual report. It covers a whole financial year: the business, its risks, how it is run, and financial statements checked by an auditor.",
        _ => "A current report. A company files it soon after something shareholders should know about, such as results, a takeover, a change of managers or a bankruptcy.",
    }
}

/// The SEC writes share classes with a dash: BRK-B, not BRK.B.
fn sec_ticker(symbol: &str) -> String {
    symbol.trim().to_uppercase().replace(['.', '/', ' '], "-")
}

/// The company number of the hit that has exactly this ticker.
fn company_number(answer: &Value, ticker: &str) -> Option<String> {
    let owns = |hit: &&Value| text(&hit["_source"], "tickers").split(',').any(|known| known.trim().eq_ignore_ascii_case(ticker));
    let number = kit::id(&array(&answer["hits"]["hits"]).iter().find(owns)?["_id"]);
    let number = number.trim_start_matches('0');
    (!number.is_empty() && number.len() <= 10 && number.bytes().all(|b| b.is_ascii_digit())).then(|| number.to_owned())
}

/// The SEC lists filings as one array per column.
fn filings(answer: &Value, company: &str) -> Vec<Value> {
    let recent = &answer["filings"]["recent"];
    let forms = array(&recent["form"]).iter().enumerate();
    let row = |(index, form): (usize, &Value)| {
        let form = form.as_str().filter(|form| matches!(*form, "10-K" | "8-K"))?;
        let number = recent["accessionNumber"][index].as_str()?;
        let folder: String = number.chars().filter(char::is_ascii_digit).collect();
        let document: Vec<String> = recent["primaryDocument"][index].as_str().unwrap_or_default().split('/').map(sdk::encode_component).collect();
        Some(json!({"id": number, "form": form, "date": recent["filingDate"][index], "url": format!("{ARCHIVE}/{company}/{folder}/{}", document.join("/"))}))
    };
    forms.filter_map(row).collect()
}

fn long_date(raw: &str) -> String {
    chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d").map(|day| day.format("%b %d, %Y").to_string()).unwrap_or_else(|_| ui::clean_line(raw, 40))
}

async fn ask(url: &str, service: &str) -> Result<Value, Fault> {
    let reply = kit::read(|| web::Request::get(url).header("Accept", "application/json").limit(SIZE)).await?;
    if reply.status == 403 {
        return Err(Fault::titled("Not Answered", format!("{service} refuses requests from this network for the moment, usually after too many. Wait ten minutes, then try again.")));
    }
    kit::judge(reply, service)
}

async fn search(screen: &mut Value) -> Result<(), Fault> {
    let query = text(screen, "query").trim().to_owned();
    if query.chars().count() < 2 {
        screen["rows"] = json!([]);
        return Ok(());
    }
    let found = ask(&format!("{TICKERS}{}", sdk::encode_component(&query)), "The ticker search").await?;
    let Some(found) = found.as_array() else {
        return Err(Fault::titled("Unreadable Answer", "The ticker search sent something other than a list of companies."));
    };
    let brief = |hit: &Value| json!({"symbol": ui::clean_line(text(hit, "symbol"), 40), "name": ui::clean_line(text(hit, "name"), 300)});
    screen["rows"] = found.iter().map(brief).filter(|hit| !text(hit, "symbol").is_empty()).collect();
    Ok(())
}

async fn company(screen: &mut Value) -> Result<(), Fault> {
    let (symbol, name) = (text(screen, "symbol").to_owned(), text(screen, "name").to_owned());
    if text(screen, "cik").is_empty() {
        let ticker = sec_ticker(&symbol);
        let mut number = None;
        for words in [&ticker, &name] {
            if number.is_none() && !words.is_empty() {
                number = company_number(&ask(&kit::address(COMPANIES, &[("keysTyped", words)]), "The SEC").await?, &ticker);
            }
        }
        let Some(number) = number else {
            return Err(Fault::titled("Not in EDGAR", format!("The SEC has no company with the ticker {symbol}. Funds and companies listed only outside the United States file no such reports.")));
        };
        screen["cik"] = json!(number);
    }
    let number = text(screen, "cik").to_owned();
    let answer = ask(&format!("{FILINGS}{number:0>10}.json"), "The SEC").await?;
    if !answer["filings"]["recent"]["form"].is_array() {
        return Err(Fault::titled("Unreadable Answer", "The SEC sent something other than a list of filings."));
    }
    screen["rows"] = json!(filings(&answer, &number));
    Ok(())
}

impl App for Sec {
    fn home(&self, payload: &Value) -> Value {
        json!({"kind": "search", "server": true, "query": ui::clean_line(text(payload, "searchText"), 300)})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if text(screen, "kind") == "search" { search(screen).await } else { company(screen).await }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "kind") == "search" { draw_search(screen, view) } else { draw_company(screen, view) }
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

fn draw_search(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for hit in array(&screen["rows"]).iter().take(kit::ROWS) {
        let (symbol, name) = (text(hit, "symbol"), text(hit, "name"));
        let actions = vec![view.action("Show Filings", "push", kit::listing("company", json!({"symbol": symbol, "name": name})))];
        rows.push(Row { id: symbol, title: name, subtitle: symbol, icon: kit::icon("bar-chart", "blue"), actions, ..Row::default() }.build());
    }
    if rows.is_empty() {
        rows.push(if text(screen, "query").trim().chars().count() < 2 {
            ui::empty("List.EmptyView", "Enter a ticker symbol or company name", "For example AAPL. Two letters are enough.", &[])
        } else {
            let ids = [kit::refresh(view)];
            kit::nothing(screen, "", "", &ids)
        });
    }
    Page::new("Search SEC Filings", kit::searchable(screen, "Search ticker or company name", false, rows))
}

fn draw_company(screen: &Value, view: &mut View) -> Page {
    let symbol = text(screen, "symbol");
    let words = |row: &&Value| format!("{} {} {}", text(row, "form"), text(row, "date"), long_date(text(row, "date")));
    let (found, hidden) = kit::window(screen, array(&screen["rows"]).iter(), words);
    let mut rows = vec![];
    for row in found {
        let (form, url, date) = (text(row, "form"), text(row, "url"), long_date(text(row, "date")));
        let mut actions = vec![];
        kit::link(view, &mut actions, "Open in Browser", url);
        actions.push(kit::copy(view, "Copy Link", url, "Link Copied"));
        actions.push(kit::refresh(view));
        let mut item = Row { id: text(row, "id"), title: &format!("{symbol} - Form {form}"), subtitle: &date, icon: kit::icon("globe", "blue"), actions, ..Row::default() }.build();
        let markdown = format!("## {}\n\n### Form {form}\n\n{}", ui::escape_markdown(&date), ui::escape_markdown(meaning(form)));
        kit::aside(&mut item, &markdown, vec![]);
        rows.push(item);
    }
    let empty = rows.is_empty();
    if empty {
        let ids = [kit::refresh(view)];
        rows.push(kit::nothing(screen, "No Filings", &format!("{symbol} has no recent 10-K or 8-K reports."), &ids));
    }
    let mut root = kit::searchable(screen, "Search by form or date", hidden, rows);
    root["props"]["isShowingDetail"] = json!(!empty);
    Page::new(format!("{symbol} Filings"), root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Sec, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_company_is_found_by_its_exact_ticker() {
        let answer = json!({"hits": {"hits": [
            {"_id": "0000000009", "_source": {"tickers": "ABCD"}},
            {"_id": "0001067983", "_source": {"tickers": "BRK-A, BRK-B"}},
            {"_id": "../x", "_source": {"tickers": "ODD"}},
        ]}});
        assert_eq!(company_number(&answer, &sec_ticker("brk.b")).as_deref(), Some("1067983"));
        assert_eq!(company_number(&answer, "ABC"), None);
        assert_eq!((company_number(&answer, "ODD"), company_number(&json!([]), "X")), (None, None));
    }

    #[test]
    fn filings_are_read_from_columns() {
        let answer = json!({"filings": {"recent": {
            "form": ["4", "10-K", "8-K", "10-K/A", "8-K"], "accessionNumber": ["0-1", "0001-23-04", "0001-23-05", "x"],
            "filingDate": ["2026-01-01", "2026-02-03", "2026-02-04"], "primaryDocument": ["a", "отчёт 1.htm"],
        }}});
        let rows = filings(&answer, "77");
        assert_eq!(rows.len(), 2);
        assert_eq!(text(&rows[0], "url"), "https://www.sec.gov/Archives/edgar/data/77/00012304/%D0%BE%D1%82%D1%87%D1%91%D1%82%201.htm");
        assert_eq!(text(&rows[1], "url"), "https://www.sec.gov/Archives/edgar/data/77/00012305/");
        assert!(filings(&json!({}), "77").is_empty());
    }

    #[test]
    fn dates_in_words() {
        assert_eq!((long_date("2026-02-03"), long_date("скоро")), ("Feb 03, 2026".into(), "скоро".into()));
    }
}
