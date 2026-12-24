//! A search form for UN documents. It asks the UN Digital Library, the public catalogue of the
//! same documents: the search service of documents.un.org only answers its own web site.
use super::fetch;
use crate::html::Tree;
use crate::shared::{common, failure, list, with_panel, ACT, MORE, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const LIBRARY: &str = "https://digitallibrary.un.org";
const ROWS: usize = 20;
/// Pages kept in one list.
const PAGES: usize = 10;

const TRUNCATIONS: [(&str, &str); 4] = [
    ("right", "Begins with the symbol"),
    ("left", "Ends with the symbol"),
    ("both", "Contains the symbol"),
    ("none", "Is exactly the symbol"),
];
const MATCHES: [(&str, &str); 4] = [
    ("Find this phrase", "This phrase"),
    ("Find all words", "All words"),
    ("Find any words", "Any word"),
    ("Use boolean operators", "AND, OR and NOT"),
];
const SORTS: [(&str, &str); 4] = [
    ("Sort by relevance", "Relevance"),
    ("Sort by date - descending", "Newest First"),
    ("Sort by date - ascending", "Oldest First"),
    ("Sort by symbol", "Symbol"),
];
/// Code, English name, and the name the library gives to a file.
const LANGUAGES: [(&str, &str, &str); 7] = [
    ("en", "English", "English"),
    ("ar", "Arabic", "العربية"),
    ("zh", "Chinese", "中文"),
    ("fr", "French", "Français"),
    ("ru", "Russian", "Русский"),
    ("es", "Spanish", "Español"),
    ("de", "German", "Deutsch"),
];

fn words(text: &str) -> Vec<String> {
    let parts = text.split(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '\'' | '’'));
    parts.map(|word| word.trim_matches(['-', '\'', '’']).to_owned()).filter(|word| !word.is_empty()).take(40).collect()
}

/// Text inside quotes: only letters, digits and a few harmless signs.
fn quoted(text: &str) -> String {
    let safe: String = text.chars().map(|c| if c == '"' || c.is_control() { ' ' } else { c }).collect();
    format!("\"{}\"", ui::clean_line(&safe, 400))
}

/// A search term for one field: as it is when it is a single word.
fn value(text: &str) -> String {
    match text.chars().all(|c| c.is_alphanumeric()) {
        true => text.to_owned(),
        false => quoted(text),
    }
}

/// A symbol as a regular expression between slashes.
fn pattern(symbol: &str, begins: bool, ends: bool) -> String {
    let mut out = String::from(if begins { "/^" } else { "/" });
    for c in symbol.to_uppercase().chars().filter(|c| *c != '"') {
        if !c.is_alphanumeric() && !matches!(c, ' ' | '-') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push_str(if ends { "$/" } else { "/" });
    out
}

/// `plastic AND (sea OR "deep ocean") NOT oil` with the field added to every term.
fn boolean(text: &str) -> Option<String> {
    let mut out: Vec<String> = vec![];
    let (mut open, mut term) = (0, false);
    let mut rest = text.trim_start();
    while let Some(first) = rest.chars().next() {
        let length = match first {
            '"' => rest[1..].find('"').map_or(rest.len(), |end| end + 2),
            '(' | ')' => 1,
            _ => rest.find(|c: char| c.is_whitespace() || matches!(c, '"' | '(' | ')')).unwrap_or(rest.len()),
        };
        let token = &rest[..length];
        rest = rest[length..].trim_start();
        match token {
            "(" => {
                open += 1;
                term = false;
                out.push("(".into());
            }
            ")" => {
                open -= 1;
                out.push(")".into());
            }
            "AND" | "OR" | "NOT" => {
                term = false;
                out.push(token.into());
            }
            _ if first == '"' => {
                term = true;
                out.push(format!("fulltext:{}", quoted(token)));
            }
            _ => {
                let found = words(token);
                term |= !found.is_empty();
                out.extend(found.iter().map(|word| format!("fulltext:{word}")));
            }
        }
        if open < 0 {
            return None;
        }
    }
    // It has to end with a term and close every bracket.
    (term && open == 0).then(|| out.join(" "))
}

fn full_text(text: &str, how: &str) -> Option<String> {
    let each = |glue: &str| {
        let terms: Vec<String> = words(text).iter().map(|word| format!("fulltext:{word}")).collect();
        (!terms.is_empty()).then(|| terms.join(glue))
    };
    match how {
        "Find all words" => each(" "),
        "Find any words" => each(" OR ").map(|terms| format!("({terms})")),
        "Use boolean operators" => boolean(text),
        _ => (!words(text).is_empty()).then(|| format!("fulltext:{}", quoted(text))),
    }
}

/// The library's query for the form, or a message for each wrong field.
fn query(form: &Value) -> Result<String, Value> {
    let field = |key: &str| ui::clean_line(ui::text(form, key), 400);
    let mut errors = json!({});
    let mut parts = vec![];
    let symbol = field("symbol");
    if !symbol.is_empty() {
        let how = ui::text(form, "truncation");
        parts.push(format!("191__a:{}", pattern(&symbol, matches!(how, "right" | "none" | ""), matches!(how, "left" | "none"))));
    }
    parts.extend(words(&field("title")).iter().map(|word| format!("title:{word}")));
    let job = field("jobNumber");
    if !job.is_empty() {
        parts.push(format!("029__b:{}", pattern(&job, true, false)));
    }
    let text = field("fullTextSearchText");
    if !text.is_empty() {
        match full_text(&text, ui::text(form, "fullTextSearchType")) {
            Some(terms) => parts.push(terms),
            None => errors["fullTextSearchText"] = json!("Write terms joined by AND, OR or NOT, and close every bracket"),
        }
    }
    if parts.is_empty() && errors == json!({}) {
        errors["symbol"] = json!("Fill in a symbol, title, job number or full text");
    }
    for (key, tag) in [("session", "191__c"), ("agenda", "9911_b")] {
        if !field(key).is_empty() {
            parts.push(format!("{tag}:{}", value(&field(key))));
        }
    }
    let subjects = field("subjects").to_uppercase();
    parts.extend(subjects.split(',').map(str::trim).filter(|s| !words(s).is_empty()).map(|s| format!("subject:{}", quoted(s))));
    let mut day = |key: &str| {
        let raw = field(key);
        let day = raw.get(..10).unwrap_or(&raw).to_owned();
        if !day.is_empty() && day.parse::<chrono::NaiveDate>().is_err() {
            errors[key] = json!("Enter a date as year-month-day");
        }
        day
    };
    let (from, to) = (day("publicationDateFrom"), day("publicationDateTo"));
    if !from.is_empty() && !to.is_empty() && from > to && errors == json!({}) {
        errors["publicationDateTo"] = json!("The last day is before the first day");
    }
    if errors != json!({}) {
        return Err(errors);
    }
    if !from.is_empty() || !to.is_empty() {
        let or = |day: String, other: &str| if day.is_empty() { other.to_owned() } else { day };
        parts.push(format!("269__a:{}->{}", or(from, "0001"), or(to, "9999")));
    }
    Ok(parts.join(" "))
}

fn address(query: &str, sort: &str, skip: usize) -> Result<String, String> {
    let mut url = Url::parse(&format!("{LIBRARY}/search")).map_err(|_| "Invalid address")?;
    let (rows, first) = (ROWS.to_string(), (skip + 1).to_string());
    let mut pairs = url.query_pairs_mut();
    pairs.extend_pairs([("ln", "en"), ("of", "xm"), ("rg", rows.as_str()), ("p", query)]);
    if skip > 0 {
        pairs.append_pair("jrec", &first);
    }
    match sort {
        "Sort by date - descending" => pairs.extend_pairs([("sf", "year"), ("so", "d")]),
        "Sort by date - ascending" => pairs.extend_pairs([("sf", "year"), ("so", "a")]),
        "Sort by symbol" => pairs.extend_pairs([("sf", "symbol"), ("so", "a")]),
        _ => &mut pairs,
    };
    drop(pairs);
    Ok(url.into())
}

/// Reads the library's records (MARCXML). `None` if the answer is something else.
fn read(xml: &str) -> Option<Vec<Value>> {
    let tree = Tree::xml(xml);
    let collection = tree.first(Tree::ROOT, |n| n.is("collection", ""))?;
    let records = tree.all(collection, |n| n.is("record", ""));
    Some(records.into_iter().filter_map(|record| read_record(&tree, record)).collect())
}

fn read_record(tree: &Tree, record: usize) -> Option<Value> {
    let part = |field: usize, code: &str| {
        let found = tree.first(field, |n| n.is("subfield", "") && n.attribute("code") == code);
        found.map(|id| tree.line(id)).unwrap_or_default()
    };
    let fields = |tag: &str| tree.all(record, |n| n.is("datafield", "") && n.attribute("tag") == tag);
    let every = |tag: &str, code: &str| {
        let mut found: Vec<String> = vec![];
        for text in fields(tag).into_iter().map(|field| part(field, code)) {
            if !text.is_empty() && text != "***" && !found.contains(&text) {
                found.push(text);
            }
        }
        found
    };
    let id = tree.first(record, |n| n.is("controlfield", "") && n.attribute("tag") == "001").map(|id| tree.line(id))?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let title: Vec<String> = fields("245").first().map(|f| ["a", "b", "c"].map(|code| part(*f, code)).into()).unwrap_or_default();
    let title = title.join(" ");
    let agenda = fields("991").into_iter().map(|field| ["a", "b", "c"].map(|code| part(field, code)).join(" "));
    let files = fields("856").into_iter().filter_map(|field| {
        let link = web::safe_link(&part(field, "u")).filter(|link| link.starts_with("https://"))?;
        let name = part(field, "y");
        let known = LANGUAGES.iter().find(|(_, _, own)| *own == name);
        let kind = if link.to_ascii_lowercase().ends_with(".pdf") { "PDF" } else { "File" };
        let label = known.map_or(name.as_str(), |(_, english, _)| english);
        let label = format!("{} {kind}", ui::clean_line(label, 60));
        Some(json!({"code": known.map(|k| k.0).unwrap_or_default(), "label": label.trim(), "link": link}))
    });
    Some(json!({
        "id": id,
        "title": title.trim_matches([' ', '/', ':']),
        "symbols": every("191", "a"),
        "session": every("191", "c").join(", "),
        "date": every("269", "a").first(),
        "jobs": every("029", "b").join(", "),
        "subjects": every("650", "a").join(", "),
        "agenda": agenda.map(|text| ui::clean_line(&text, 400)).collect::<Vec<_>>().join("; "),
        "files": files.take(20).collect::<Vec<_>>(),
    }))
}

/// The page of a symbol on docs.un.org.
fn official(symbol: &str, language: &str) -> Option<String> {
    let mut url = Url::parse("https://docs.un.org/").ok()?;
    let language = if matches!(language, "ar" | "zh" | "fr" | "ru" | "es") { language } else { "en" };
    url.path_segments_mut().ok()?.clear().push(language).extend(symbol.split('/'));
    Some(url.into())
}

fn row(view: &mut ui::View, record: &Value, language: &str) -> Value {
    let symbols: Vec<&str> = list(&record["symbols"]).iter().filter_map(Value::as_str).collect();
    let symbol = symbols.first().copied().unwrap_or_default();
    let library = format!("{LIBRARY}/record/{}", ui::text(record, "id"));
    let mut files: Vec<&Value> = list(&record["files"]).iter().collect();
    files.sort_by_key(|file| match ui::text(file, "code") {
        code if !code.is_empty() && code == language => 0,
        "en" => 1,
        _ => 2,
    });
    let mut actions = vec![];
    let open = |view: &mut ui::View, file: &Value| view.action(&format!("Open {}", ui::text(file, "label")), "open", ui::text(file, "link"));
    actions.extend(files.first().map(|file| open(view, file)));
    actions.push(view.action("Open Library Record", "open", library));
    if let Some(link) = official(symbol, language).filter(|_| !symbol.is_empty()) {
        actions.push(view.action("Open on docs.un.org", "open", link));
    }
    actions.extend(files.iter().skip(1).take(8).map(|file| open(view, file)));
    if !symbol.is_empty() {
        actions.push(view.action("Copy Symbol", "copy", symbol));
    }
    if let Some(file) = files.first() {
        actions.push(view.action("Copy PDF Link", "copy", ui::text(file, "link")));
    }
    actions.push(view.action("Edit Search", "back", Value::Null));
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let title = ui::text(record, "title");
    let name = if symbol.is_empty() { title } else { symbol };
    let fact = |key: &str| ui::text(record, key).to_owned();
    let facts = [
        ("Symbol", symbols.join(" | ")),
        ("Date", fact("date")),
        ("Session", fact("session")),
        ("Agenda", fact("agenda")),
        ("Job Number", fact("jobs")),
        ("Subjects", fact("subjects")),
        ("Files", files.iter().map(|file| ui::text(file, "label")).collect::<Vec<_>>().join(", ")),
    ];
    let item = ui::list_item(ui::text(record, "id"), &ui::clean_line(name, 300), "", Some(ui::text(record, "date")), actions);
    with_panel(item, &format!("### {}", ui::escape_markdown(title)), &facts)
}

fn show_form(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let submit = view.submit("Search", "search", Value::Null);
    let (values, errors) = (&state["form"], &state["errors"]);
    let field = |kind: &str, id: &str, title: &str, placeholder: &str| {
        let mut props = json!({"id": id, "title": title, "value": ui::text(values, id)});
        if !placeholder.is_empty() {
            props["placeholder"] = json!(placeholder);
        }
        if let Some(error) = errors[id].as_str() {
            props["error"] = json!(error);
        }
        ui::node(kind, props, vec![])
    };
    let choice = |id: &str, title: &str, options: &[(&str, &str)]| {
        let mut field = field("Form.Dropdown", id, title, "");
        let options = options.iter().map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]));
        field["children"] = options.collect();
        if ui::text(values, id).is_empty() {
            field["props"]["value"] = field["children"][0]["props"]["value"].clone();
        }
        field
    };
    let languages = LANGUAGES.map(|(code, name, _)| (code, name));
    let line = || ui::node("Form.Separator", json!({}), vec![]);
    let note = "Searches the UN Digital Library, the public catalogue of UN documents. Fill in a symbol, title, job number or full text; the other fields narrow the search.";
    let fields = vec![
        field("Form.TextField", "symbol", "Symbol", "A/RES/70/1"),
        choice("truncation", "The Document's Symbol", &TRUNCATIONS),
        field("Form.TextField", "title", "Words in the Title", "sustainable development"),
        field("Form.TextField", "jobNumber", "Job Number", "N1529189"),
        line(),
        field("Form.TextField", "fullTextSearchText", "Full Text", "plastic pollution"),
        choice("fullTextSearchType", "Full Text Has", &MATCHES),
        line(),
        field("Form.TextField", "session", "Session", "70"),
        field("Form.TextField", "agenda", "Agenda Item", "116"),
        field("Form.TextField", "subjects", "Subjects", "WATER RESOURCES, CLIMATE CHANGE"),
        field("Form.DatePicker", "publicationDateFrom", "Published From", ""),
        field("Form.DatePicker", "publicationDateTo", "Published Until", ""),
        choice("fullTextSearchLanguage", "Preferred PDF Language", &languages),
        choice("sortField", "Sort By", &SORTS),
        ui::node("Form.Description", json!({"text": note}), vec![]),
    ];
    view.finish(state, "UN Documents", ui::node("Form", json!({"actionIds": [submit]}), fields))
}

fn show_results(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let back = view.callback("back", Value::Null);
    let language = ui::text(&state["form"], "fullTextSearchLanguage").to_owned();
    let found = list(&state["results"]);
    let mut rows: Vec<Value> = found.iter().map(|record| row(&mut view, record, &language)).collect();
    let some = !rows.is_empty();
    if let Some(reason) = state["error"].as_str() {
        rows = vec![failure(&mut view, "The search failed", reason, LIBRARY, false)];
    } else if !some {
        let actions = [view.action("Edit Search", "back", Value::Null), view.action("Refresh", "refresh", Value::Null)];
        rows = vec![ui::empty("List.EmptyView", "No documents found", "Change the search and try again.", &actions)];
    }
    let more = state["more"] == true;
    let count = format!("Filter {}{} documents", found.len(), if more { "+" } else { "" });
    let props = json!({
        "searchBarPlaceholder": count, "isShowingDetail": some && !state["error"].is_string(), "backActionId": back,
        "pagination": {"hasMore": more},
    });
    view.finish(state, "UN Documents", ui::node("List", props, rows))
}

/// The next records of the search in `state["query"]`.
async fn load(state: &Value) -> Result<Vec<Value>, String> {
    let skip = list(&state["results"]).len();
    let url = address(ui::text(state, "query"), ui::text(&state["form"], "sortField"), skip)?;
    read(&fetch(&url).await?).ok_or_else(|| "The UN Digital Library sent an answer that could not be read. Try again later.".into())
}

async fn search(state: &mut Value) {
    state["results"] = json!([]);
    state["error"] = Value::Null;
    match load(state).await {
        Ok(found) => {
            state["more"] = json!(found.len() == ROWS);
            state["results"] = json!(found);
        }
        Err(reason) => {
            state["more"] = json!(false);
            state["error"] = json!(reason);
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => *state = json!({"form": {}}),
        MORE if state["more"] == true => {
            let found = load(state).await?;
            let mut all = list(&state["results"]).to_vec();
            state["more"] = json!(found.len() == ROWS && all.len() + ROWS < PAGES * ROWS);
            // New documents can move old ones onto the next page.
            all.extend(found.into_iter().filter(|new| !list(&state["results"]).iter().any(|old| old["id"] == new["id"])));
            state["results"] = json!(all);
        }
        MORE => return Ok(sdk::unchanged()),
        ACT => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if let Some(done) = common(ctx, &verb, &data).await {
                    return done;
                }
                match verb.as_str() {
                    "search" => {
                        state["form"] = payload["formValues"].clone();
                        state["errors"] = Value::Null;
                        match query(&state["form"]) {
                            Ok(query) => {
                                state["query"] = json!(query);
                                search(state).await;
                            }
                            Err(errors) => state["errors"] = errors,
                        }
                    }
                    "refresh" => search(state).await,
                    "back" => state["query"] = Value::Null,
                    _ => {}
                }
            }
        }
        _ => {}
    }
    Ok(if state["query"].is_string() { show_results(state) } else { show_form(state) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_become_queries() {
        let of = |form: Value| query(&form);
        assert_eq!(of(json!({"symbol": " a/res/70/1 ", "truncation": "none"})).unwrap(), r"191__a:/^A\/RES\/70\/1$/");
        assert_eq!(of(json!({"symbol": "70/1\"", "truncation": "left"})).unwrap(), r"191__a:/70\/1$/");
        assert_eq!(of(json!({"symbol": "S/PV.7 (R 1)", "truncation": "both"})).unwrap(), r"191__a:/S\/PV\.7 \(R 1\)/");
        let all = of(json!({
            "title": "Water: \"deep\" sea-bed", "jobNumber": "n15", "session": "70", "agenda": "9 (b)", "subjects": "water resources, , Climate",
            "publicationDateFrom": "2016-07-01", "publicationDateTo": null,
        }));
        let expected = r#"title:Water title:deep title:sea-bed 029__b:/^N15/ 191__c:70 9911_b:"9 (b)" subject:"WATER RESOURCES" subject:"CLIMATE" 269__a:2016-07-01->9999"#;
        assert_eq!(all.unwrap(), expected);
        assert!(of(json!({"title": "x", "publicationDateTo": "2015-10-30T00:00:00Z"})).unwrap().ends_with("269__a:0001->2015-10-30"));
    }

    #[test]
    fn full_text_can_be_combined() {
        let of = |text: &str, how: &str| full_text(text, how);
        assert_eq!(of("plastic \"x\" вода", "Find this phrase").as_deref(), Some("fulltext:\"plastic x вода\""));
        assert_eq!(of("a, b", "Find all words").as_deref(), Some("fulltext:a fulltext:b"));
        assert_eq!(of("a b", "Find any words").as_deref(), Some("(fulltext:a OR fulltext:b)"));
        let how = "Use boolean operators";
        let expected = "fulltext:plastic AND ( fulltext:sea OR fulltext:\"deep ocean\" ) NOT fulltext:oil";
        assert_eq!(of("plastic AND (sea OR \"deep ocean\") NOT oil", how).as_deref(), Some(expected));
        for bad in ["(a", "a)", "a AND", ")(", "", "«»", "OR"] {
            assert!(of(bad, how).is_none(), "{bad}");
        }
        assert!(of("«\"😀", "Find this phrase").is_none());
        assert!(of("\"ж", how).is_some());
    }

    #[test]
    fn wrong_forms_name_the_field() {
        assert!(query(&json!({"session": "70"})).unwrap_err()["symbol"].is_string());
        let swapped = json!({"title": "a", "publicationDateFrom": "2020-01-02", "publicationDateTo": "2020-01-01"});
        assert!(query(&swapped).unwrap_err()["publicationDateTo"].is_string());
        assert!(query(&json!({"title": "a", "publicationDateFrom": "жжжжжж"})).unwrap_err()["publicationDateFrom"].is_string());
    }

    #[test]
    fn records_are_read() {
        let xml = r#"<collection><record><controlfield tag="001">816766</controlfield>
          <datafield tag="191"><subfield code="a">A/RES/70/177</subfield><subfield code="c">70</subfield></datafield>
          <datafield tag="191"><subfield code="a">***</subfield></datafield>
          <datafield tag="245"><subfield code="a">Technical assistance :</subfield><subfield code="b">resolution /</subfield></datafield>
          <datafield tag="269"><subfield code="a">2016-08-01</subfield></datafield>
          <datafield tag="856"><subfield code="y">Русский</subfield><subfield code="u">https://digitallibrary.un.org/a-RU.pdf</subfield></datafield>
          <datafield tag="856"><subfield code="u">javascript:x</subfield></datafield></record>
          <record><controlfield tag="001">../x</controlfield></record></collection>"#;
        let found = read(xml).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["title"], "Technical assistance : resolution");
        assert_eq!(found[0]["symbols"], json!(["A/RES/70/177"]));
        assert_eq!(found[0]["files"], json!([{"code": "ru", "label": "Russian PDF", "link": "https://digitallibrary.un.org/a-RU.pdf"}]));
        assert_eq!(read("<collection></collection>").map(|r| r.len()), Some(0));
        assert!(read("<html>busy</html>").is_none());
    }

    #[test]
    fn addresses_are_encoded() {
        assert_eq!(official("S/PV.7 (R 1)", "de").unwrap(), "https://docs.un.org/en/S/PV.7%20(R%201)");
        let url = address("title:a&b", "Sort by symbol", 20).unwrap();
        assert!(url.ends_with("&rg=20&p=title%3Aa%26b&jrec=21&sf=symbol&so=a"), "{url}");
    }
}
