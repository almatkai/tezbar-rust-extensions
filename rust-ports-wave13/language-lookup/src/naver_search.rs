//! Naver Search: suggestions for the search engine and three dictionaries, with a shared history.
use crate::shared::{self, list, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "naver";

struct Service {
    name: &'static str,
    /// The query is appended to both addresses.
    page: &'static str,
    suggest: Option<&'static str>,
    /// Columns of the reading and the meaning in a suggestion row, for dictionaries.
    columns: Option<(Option<usize>, usize)>,
}

const GENERAL: Service = Service {
    name: "Naver",
    page: "https://search.naver.com/search.naver?query=",
    suggest: Some("https://ac.search.naver.com/nx/ac?con=1&frm=nv&ans=2&r_format=json&r_enc=UTF-8&r_unicode=0&t_koreng=1&run=2&rev=4&q_enc=UTF-8&st=100&q="),
    columns: None,
};
const SHOPPING: Service = Service {
    name: "Naver Shopping",
    page: "https://search.shopping.naver.com/search/all?query=",
    // The former host, ac.shopping.naver.com, no longer exists.
    suggest: None,
    columns: None,
};
const KOREAN: Service = Service {
    name: "Naver Korean Dictionary",
    page: "https://ko.dict.naver.com/#/search?range=all&query=",
    suggest: Some("https://ac-dict.naver.com/koko/ac?q_enc=utf-8&st=11&r_lt=11&q="),
    columns: Some((None, 1)),
};
const KOREAN_ENGLISH: Service = Service {
    name: "Naver Korean-English Dictionary",
    page: "https://en.dict.naver.com/#/search?range=all&query=",
    suggest: Some("https://ac-dict.naver.com/enko/ac?q_enc=utf-8&st=11&r_lt=11&q="),
    columns: Some((None, 2)),
};
const HANJA: Service = Service {
    name: "Naver Sino-Korean (Hanja) Dictionary",
    page: "https://hanja.dict.naver.com/#/search?range=all&query=",
    suggest: Some("https://ac-dict.naver.com/ccko/ac?q_enc=utf-8&st=11&r_lt=11&q="),
    columns: Some((Some(1), 3)),
};

fn service(command: &str) -> &'static Service {
    match command {
        "naver-shopping-search" => &SHOPPING,
        "naver-koreng-dict" => &KOREAN_ENGLISH,
        "naver-korean-dict" => &KOREAN,
        "naver-sinokor-dict" => &HANJA,
        _ => &GENERAL,
    }
}

/// One result, in the shape the history keeps: query, description, reading, meaning, url.
fn result(service: &Service, query: &str, reading: &str, meaning: &str) -> Value {
    let description = match (service.columns.is_some(), reading, meaning) {
        (false, ..) => format!("Search {} for '{query}'", service.name),
        (true, "", meaning) => meaning.to_owned(),
        (true, reading, "") => reading.to_owned(),
        (true, reading, meaning) => format!("{reading}: {meaning}"),
    };
    json!({
        "query": query,
        "description": description,
        "reading": reading,
        "meaning": meaning,
        "url": format!("{}{}", service.page, sdk::encode_component(query)),
    })
}

/// Rows are arrays of columns; a column is a string or an array that starts with one.
fn column(row: &Value, index: usize) -> String {
    let cell = &row[index];
    ui::clean_line(cell.as_str().or_else(|| cell[0].as_str()).unwrap_or_default(), 2000)
}

/// Suggestions, and for dictionaries also related expressions.
fn parse(service: &Service, data: &Value) -> Result<[Vec<Value>; 2], String> {
    if !data["items"].is_array() {
        return Err("Naver answered in an unknown format".into());
    }
    let group = |index: usize| {
        list(&data["items"][index])
            .iter()
            .take(50)
            .map(|row| (column(row, 0), row))
            .filter(|(query, _)| !query.is_empty())
            .map(|(query, row)| {
                let (reading, meaning) = service.columns.unwrap_or((None, usize::MAX));
                result(service, &query, &reading.map(|i| column(row, i)).unwrap_or_default(), &column(row, meaning))
            })
            .collect::<Vec<_>>()
    };
    Ok([group(0), if service.columns.is_some() { group(1) } else { vec![] }])
}

async fn suggest(service: &Service, query: &str) -> Result<[Vec<Value>; 2], String> {
    let Some(address) = service.suggest else { return Ok([vec![], vec![]]) };
    let request = web::Request::get(format!("{address}{}", sdk::encode_component(query)));
    parse(service, &request.header("Accept", "application/json").json().await?)
}

async fn history(ctx: &ExtensionContext, preferences: &Value) -> Result<Vec<Value>, String> {
    if preferences["rememberSearchHistory"] == false {
        return Ok(vec![]);
    }
    Ok(list(&sdk::read_store(ctx, STORE).await?["history"]).to_vec())
}

fn matches(item: &Value, needle: &str) -> bool {
    ["query", "reading", "meaning"].iter().any(|key| ui::text(item, key).to_lowercase().contains(needle))
}

struct Screen<'a> {
    service: &'static Service,
    copy_first: bool,
    details: bool,
    clear: Option<String>,
    view: &'a mut ui::View,
    count: usize,
}

impl Screen<'_> {
    fn row(&mut self, item: &Value, section: &str) -> Value {
        let (query, reading, meaning) = (ui::text(item, "query"), ui::text(item, "reading"), ui::text(item, "meaning"));
        let headword = if reading.is_empty() { query.to_owned() } else { format!("{query} ({reading})") };
        let dictionary = self.service.columns.is_some();
        let view = &mut *self.view;
        let mut actions = vec![
            view.action("Open in Browser", "visit", item.clone()),
            view.action(if dictionary { "Copy Word" } else { "Copy Suggestion" }, "copy", query),
        ];
        if dictionary && self.copy_first {
            actions.swap(0, 1);
        }
        if dictionary && !meaning.is_empty() {
            actions.push(view.action("Copy Meaning", "copy", meaning));
            actions.push(view.action("Copy Word and Meaning", "copy", format!("{headword} - {meaning}")));
        }
        actions.push(view.action("Copy URL", "copy", ui::text(item, "url")));
        if dictionary {
            actions.push(view.action(if self.details { "Hide Details" } else { "Show Details" }, "details", Value::Null));
        }
        if section == "History" {
            actions.push(view.action("Remove from History", "forget", item.clone()));
        }
        actions.extend(self.clear.clone());
        self.count += 1;
        let subtitle = if self.details { "" } else { ui::text(item, "description") };
        let mut row = ui::list_item(&format!("row-{}", self.count), query, subtitle, None, actions);
        if self.details {
            let meaning = match meaning {
                "" => "Naver's suggestions carry no meaning for this entry. Open it in the browser to read it.".to_owned(),
                meaning => ui::escape_markdown(meaning),
            };
            let mut markdown = format!("# {}\n\n", ui::escape_markdown(query));
            if !reading.is_empty() {
                markdown.push_str(&format!("**Reading:** {}\n\n", ui::escape_markdown(reading)));
            }
            markdown.push_str(&meaning);
            let label = |title: &str, text: &str| ui::node("List.Item.Detail.Metadata.Label", json!({"title": title, "text": text}), vec![]);
            let link = json!({"title": "Naver", "text": query, "target": ui::text(item, "url")});
            let metadata = ui::node(
                "List.Item.Detail.Metadata",
                json!({}),
                vec![label("Dictionary", self.service.name), label("Section", section), ui::node("List.Item.Detail.Metadata.Link", link, vec![])],
            );
            let mut detail = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
            detail["metadata"] = metadata;
            row["children"] = json!([detail]);
        }
        row
    }

    fn section(&mut self, title: &str, items: &[Value], out: &mut Vec<Value>) {
        if !items.is_empty() {
            let rows: Vec<Value> = items.iter().map(|item| self.row(item, title)).collect();
            out.push(ui::section(&format!("{title} ({})", items.len()), rows));
        }
    }
}

async fn show(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let service = service(command);
    let query = ui::text(state, "query").to_owned();
    let preferences = &payload["preferences"];
    let history = history(ctx, preferences).await?;
    let mut view = ui::View::default();
    let details = state["details"] == true;
    let clear = (!history.is_empty()).then(|| view.action("Clear All History", "clear", Value::Null));
    let found = if query.is_empty() { Ok([vec![], vec![]]) } else { suggest(service, &query).await };
    let direct = result(service, &query, "", "");
    let mut out = vec![];
    if let Err(error) = &found {
        let actions = [
            view.action("Refresh", "refresh", Value::Null),
            view.action("Search in Browser", "visit", direct.clone()),
        ];
        out.push(ui::empty("List.EmptyView", "Could not load suggestions", error, &actions));
    } else {
        let [words, related] = found.unwrap_or_default();
        let needle = query.to_lowercase();
        let suggested = |q: &str| words.iter().chain(&related).any(|item| ui::text(item, "query").to_lowercase() == q);
        let old: Vec<Value> = history
            .iter()
            .filter(|item| needle.is_empty() || matches(item, &needle) && !suggested(&ui::text(item, "query").to_lowercase()))
            .take(100)
            .cloned()
            .collect();
        let copy_first = preferences["dictionaryPrimaryAction"] == "copyWord";
        let mut screen = Screen { service, copy_first, details, clear, view: &mut view, count: 0 };
        // A dictionary shows what it knows first; a search starts with exactly what was typed.
        if service.columns.is_some() {
            screen.section("Words", &words, &mut out);
            screen.section("Related Expressions", &related, &mut out);
            if !query.is_empty() && !suggested(&needle) {
                screen.section("Direct Search", std::slice::from_ref(&direct), &mut out);
            }
        } else if !query.is_empty() {
            let mut all = vec![direct];
            all.extend(words.iter().filter(|w| ui::text(w, "query").to_lowercase() != needle).cloned());
            screen.section("Results", &all, &mut out);
        }
        screen.section("History", &old, &mut out);
        if out.is_empty() {
            let hint = match service.suggest {
                None => "Type a product name. Results open in your browser.",
                _ => "Type something to search for.",
            };
            out.push(ui::empty("List.EmptyView", service.name, hint, &[]));
        }
    }
    let mut root = shared::search_list(&query, &format!("Search {}", service.name), out);
    root["props"]["isShowingDetail"] = json!(details);
    Ok(shared::finish(view, state, service.name, root))
}

async fn change_history(ctx: &ExtensionContext, change: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> CoreResult {
    sdk::update_store(ctx, STORE, move |store| {
        let mut rows = list(&store["history"]).to_vec();
        change(&mut rows);
        rows.truncate(500);
        store["history"] = json!(rows);
        Ok(())
    })
    .await
}

/// Two entries are the same search when they lead to the same page.
fn same(a: &Value, b: &Value) -> bool {
    a["query"] == b["query"] && a["url"] == b["url"]
}

async fn act(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else {
        return show(ctx, command, payload, state).await;
    };
    match verb.as_str() {
        "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await,
        "visit" => {
            let reply = ui::open_url(ctx, ui::text(&data, "url")).await?;
            if payload["preferences"]["rememberSearchHistory"] != false {
                change_history(ctx, move |rows| {
                    if !rows.iter().any(|row| same(row, &data)) {
                        rows.insert(0, data);
                    }
                })
                .await?;
            }
            shared::hide(ctx).await;
            return Ok(reply);
        }
        "details" => state["details"] = json!(state["details"] != true),
        "forget" => {
            let question = format!("Remove \"{}\" from your search history?", ui::text(&data, "query"));
            if !shared::confirm(ctx, &question, "Remove").await? {
                return Ok(sdk::unchanged());
            }
            change_history(ctx, move |rows| rows.retain(|row| !same(row, &data))).await?;
        }
        "clear" => {
            if !shared::confirm(ctx, "Remove the whole Naver search history?", "Clear All").await? {
                return Ok(sdk::unchanged());
            }
            change_history(ctx, Vec::clear).await?;
        }
        _ => {}
    }
    show(ctx, command, payload, state).await
}

/// Opens the search page for the selected text, or for the clipboard when that is allowed.
async fn search_selected(ctx: &ExtensionContext, preferences: &Value) -> CoreResult {
    let fallback = preferences["useClipboardFallback"] != false;
    let mut query = shared::term(&shared::selection(ctx).await);
    if query.is_empty() && fallback {
        query = shared::term(&shared::clipboard(ctx).await);
    }
    if query.is_empty() {
        return Err(match fallback {
            true => "No text is selected and the clipboard holds no text".into(),
            false => "No text is selected".to_owned(),
        });
    }
    ui::open_url(ctx, ui::text(&result(&GENERAL, &query, "", ""), "url")).await?;
    shared::hide(ctx).await;
    Ok(sdk::no_view("Searching Naver"))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        RUN if command == "naver-search-selected" => search_selected(ctx, &payload["preferences"]).await,
        RUN => {
            state["query"] = json!("");
            show(ctx, command, payload, state).await
        }
        SEARCH => {
            state["query"] = json!(shared::term(ui::text(payload, "searchText")));
            if state["query"] != "" {
                tokio::time::sleep(shared::TYPING_PAUSE).await;
            }
            show(ctx, command, payload, state).await
        }
        ACT => act(ctx, command, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(service: &Service, data: Value) -> Vec<String> {
        let groups = parse(service, &data).unwrap();
        groups.concat().iter().map(|i| format!("{}|{}", ui::text(i, "query"), ui::text(i, "description"))).collect()
    }

    #[test]
    fn each_dictionary_reads_its_own_columns() {
        let data = json!({"items": [
            [[["가나"], ["읽기"], ["alpha"], ["뜻"]], [[""], ["x"]], "broken", [3]],
            [[["다라"], [""], [""], [""]]],
        ]});
        assert_eq!(summary(&KOREAN, data.clone()), ["가나|읽기", "다라|"]);
        assert_eq!(summary(&KOREAN_ENGLISH, data.clone()), ["가나|alpha", "다라|"]);
        assert_eq!(summary(&HANJA, data.clone()), ["가나|읽기: 뜻", "다라|"]);
        assert_eq!(summary(&GENERAL, data), ["가나|Search Naver for '가나'"]);
    }

    #[test]
    fn unknown_answers_are_errors() {
        assert!(parse(&KOREAN, &json!({"error": 1})).is_err());
        assert_eq!(parse(&KOREAN, &json!({"items": []})).unwrap().concat(), Vec::<Value>::new());
    }

    #[test]
    fn queries_are_encoded_into_the_address() {
        let url = result(&HANJA, "a&b 가😀", "", "")["url"].clone();
        assert_eq!(url, "https://hanja.dict.naver.com/#/search?range=all&query=a%26b%20%EA%B0%80%F0%9F%98%80");
    }
}
