//! NIF: checks the number of a Portuguese company and shows its public record.
use crate::kit::{self, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const API: &str = "https://nif.engino.pt/v1/get";
const TITLE: &str = "Search NIF";

/// The digits of what was typed, without spaces, dots and the country prefix of VAT numbers.
fn clean(query: &str) -> String {
    let text: String = query.chars().filter(|c| !c.is_whitespace() && !matches!(c, '.' | '-')).take(40).collect();
    match (text.get(..2), text.get(2..)) {
        (Some(prefix), Some(rest)) if prefix.eq_ignore_ascii_case("PT") => rest.to_owned(),
        _ => text,
    }
}

/// The last digit follows from the first eight: weights 9 to 2, modulo 11.
fn valid(nif: &str) -> bool {
    let digits: Vec<u32> = nif.chars().filter_map(|c| c.to_digit(10)).collect();
    if digits.len() != 9 || nif.len() != 9 || digits[0] == 0 {
        return false;
    }
    let sum: u32 = digits.iter().zip((2..=9).rev()).map(|(digit, weight)| digit * weight).sum();
    let expected = match sum % 11 {
        0 | 1 => 0,
        rest => 11 - rest,
    };
    digits[8] == expected
}

/// The service counts the share capital in cents.
fn euros(cents: &Value) -> Option<String> {
    let cents = cents.as_u64().filter(|n| *n > 0)?;
    Some(format!("€{}.{:02}", kit::group(&(cents / 100).to_string(), ','), cents % 100))
}

fn website(record: &Value) -> Option<String> {
    let raw = ui::text(record, "website").trim();
    if raw.is_empty() {
        return None;
    }
    let complete = raw.starts_with("http://") || raw.starts_with("https://");
    web::safe_link(&if complete { raw.to_owned() } else { format!("https://{raw}") })
}

async fn fetch(nif: &str) -> Result<Vec<Value>, String> {
    let reply = web::Request::get(format!("{API}?nif={nif}")).json().await?;
    let records = match reply {
        Value::Array(records) => records,
        Value::Object(_) => vec![reply],
        _ => return Err("The company register has changed its format".into()),
    };
    Ok(records.into_iter().filter(|r| r["nif"].is_string() && r["valid"] != false).take(20).collect())
}

/// What the empty screen says for this query, or nothing when it can be looked up.
fn hint(query: &str) -> Option<(&'static str, &'static str)> {
    let nif = clean(query);
    if nif.is_empty() {
        Some(("Look up a company", "Type the nine digits of its NIF"))
    } else if !nif.bytes().all(|b| b.is_ascii_digit()) {
        Some(("Not a NIF", "A NIF has nine digits and no letters"))
    } else if nif.len() < 9 {
        Some(("Look up a company", "Keep typing: a NIF has nine digits"))
    } else if !valid(&nif) {
        Some(("This NIF is not valid", "The last digit does not match the others. Check for a typing mistake."))
    } else {
        None
    }
}

fn show(state: &mut Value, problem: Option<&str>) -> Value {
    let query = ui::text(state, "query").to_owned();
    let records = kit::list(&state["records"]).to_vec();
    let mut view = View::default();
    let mut rows = vec![];
    if let Some((title, text)) = hint(&query) {
        rows.push(ui::empty("List.EmptyView", title, text, &[]));
    } else if problem.is_some() || records.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let title = if problem.is_some() { "Could not look up this NIF" } else { "No results" };
        rows.push(ui::empty(
            "List.EmptyView",
            title,
            problem.unwrap_or("The register does not know this NIF"),
            &[refresh],
        ));
    }
    for (index, record) in records.iter().enumerate() {
        let (name, nif) = (ui::clean_line(ui::text(record, "name"), 300), ui::text(record, "nif"));
        let copy = view.action("Copy NIF", "copy", nif);
        rows.push(if name.is_empty() {
            ui::list_item(nif, "Valid NIF", "No company details in the register", Some(nif), vec![copy])
        } else {
            let details = view.action("Show Details", "details", index);
            ui::list_item(nif, &name, ui::text(record, "city"), Some(nif), vec![details, copy])
        });
    }
    let props = json!({
        "searchText": query,
        "searchBarPlaceholder": "Search by NIF",
        "filtering": false,
        "__hasServerSearch": true,
    });
    kit::finish(view, state, TITLE, ui::node("List", props, rows))
}

fn article(record: &Value) -> String {
    let known = |key: &str| Some(ui::bounded(ui::text(record, key).trim(), 4000)).filter(|text| !text.is_empty());
    let safe = |key: &str| known(key).map_or_else(|| "Not listed".into(), |text| ui::escape_markdown(&text));
    let mut out = format!("# {}\n", safe("name"));
    if known("description").is_some() {
        out.push_str(&format!("\n{}\n", safe("description")));
    }
    out.push_str("\n## Contact\n\n");
    for (title, key) in [("Email", "email"), ("Phone", "phone"), ("Website", "website")] {
        out.push_str(&format!("- **{title}:** {}\n", safe(key)));
    }
    let place = [known("zip_code"), known("city")].into_iter().flatten().collect::<Vec<_>>().join(" ");
    out.push_str(&format!("\n## Address\n\n{}\n\n{}\n", safe("address_full"), ui::escape_markdown(&place)));
    let capital = euros(&record["share_capital"]).unwrap_or_else(|| "Not listed".into());
    out.push_str(&format!(
        "\n## Structure\n\n- **Legal form:** {}\n- **Share capital:** {}\n",
        safe("legal_regime"),
        ui::escape_markdown(&capital)
    ));
    out
}

fn details(state: &mut Value, record: &Value) -> Value {
    let mut view = View::default();
    let nif = ui::text(record, "nif");
    let mut rows = vec![kit::label("Detail", "NIF", nif)];
    // The register answers "not active" for companies that plainly operate, so only a yes is shown.
    if record["is_active"] == true {
        rows.push(kit::label("Detail", "Status", "Active"));
    }
    for (key, title) in [("city", "City"), ("start_date", "Start Date")] {
        let text = ui::clean_line(ui::text(record, key), 200);
        if !text.is_empty() {
            rows.push(kit::label("Detail", title, &text));
        }
    }
    let mut actions = vec![];
    if let Some(link) = website(record) {
        let props = json!({"title": "Website", "text": "Visit website", "target": link});
        rows.push(ui::node("Detail.Metadata.Link", props, vec![]));
        actions.push(view.action("Open Website", "open", link));
    }
    let codes: Vec<Value> = kit::list(&record["cae_list"])
        .iter()
        .filter_map(Value::as_str)
        .take(50)
        .map(|code| ui::node("Detail.Metadata.TagList.Item", json!({"text": ui::clean_line(code, 40)}), vec![]))
        .collect();
    if !codes.is_empty() {
        rows.push(ui::node("Detail.Metadata.TagList", json!({"title": "CAE"}), codes));
    }
    actions.push(view.action("Copy NIF", "copy", nif));
    let back = view.callback("back", Value::Null);
    let props = json!({"markdown": article(record), "actionIds": actions, "backActionId": back});
    let mut root = ui::node("Detail", props, vec![]);
    root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    kit::finish(view, state, "Company", root)
}

async fn look_up(state: &mut Value) -> Value {
    state["records"] = json!([]);
    let query = ui::text(state, "query").to_owned();
    if hint(&query).is_some() {
        return show(state, None);
    }
    match fetch(&clean(&query)).await {
        Ok(records) => {
            state["records"] = json!(records);
            show(state, None)
        }
        Err(reason) => show(state, Some(&reason)),
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        RUN => {
            *state = json!({"query": ""});
            Ok(show(state, None))
        }
        SEARCH => {
            state["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 200));
            if hint(ui::text(state, "query")).is_none() {
                tokio::time::sleep(kit::TYPING_PAUSE).await;
            }
            Ok(look_up(state).await)
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "open" => ui::open_url(ctx, text).await,
                "copy" => ui::copy_text(ctx, text, "NIF copied").await,
                "refresh" => Ok(look_up(state).await),
                "details" => {
                    let index = data.as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(usize::MAX);
                    match kit::list(&state["records"]).get(index).cloned() {
                        Some(record) => Ok(details(state, &record)),
                        None => Ok(show(state, None)),
                    }
                }
                _ => Ok(show(state, None)),
            }
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_digits_match_public_numbers() {
        // Jerónimo Martins, EDP, EDP Comercial, University of Porto, and the usual example number.
        for good in ["500100144", "500697256", "503504564", "501413197", "123456789"] {
            assert!(valid(good), "{good}");
        }
        for bad in ["500100145", "500697265", "000000000", "12345678", "1234567890", "", "١٢٣٤٥٦٧٨٩", "12345678a"] {
            assert!(!valid(bad), "{bad}");
        }
    }

    #[test]
    fn each_wrong_last_digit_is_noticed() {
        let right = (0..10).filter(|digit| valid(&format!("50010014{digit}"))).collect::<Vec<_>>();
        assert_eq!(right, [4]);
    }

    #[test]
    fn typed_forms_are_cleaned() {
        assert_eq!(clean(" PT 500.100.144 "), "500100144");
        assert_eq!(clean("pt500100144"), "500100144");
        assert_eq!(clean("при"), "при");
        assert!(hint("500 100 144").is_none());
        assert_eq!(hint("🙂").unwrap().0, "Not a NIF");
        assert_eq!(hint(&"5".repeat(9000)).unwrap().0, "This NIF is not valid");
    }

    #[test]
    fn capital_is_in_cents() {
        assert_eq!(euros(&json!(418402162400_u64)).as_deref(), Some("€4,184,021,624.00"));
        assert_eq!(euros(&json!(5)).as_deref(), Some("€0.05"));
        for none in [json!(null), json!(0), json!(-4), json!("5")] {
            assert_eq!(euros(&none), None);
        }
    }

    #[test]
    fn only_web_links_are_offered() {
        let site = |raw: &str| website(&json!({"website": raw}));
        assert!(site("www.edp.pt").unwrap().starts_with("https://www.edp.pt"));
        assert!(site("http://a.pt/x").unwrap().starts_with("http://a.pt/x"));
        assert_eq!(site(""), None);
        assert_eq!(site("a b"), None);
    }
}
