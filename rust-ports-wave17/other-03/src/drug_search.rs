//! Drug Search: applications in the openFDA "Drugs@FDA" data.
//!
//! This is medical information. Every value is shown in the words of the source. A value the
//! source does not give is "N/A", and nothing is summarised, translated or guessed.
use crate::kit::{self, After, App, Fault, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.fda.gov/drug/drugsfda.json";
const SERVICE: &str = "openFDA";
const PAGE: usize = 25;
/// openFDA does not skip further than this.
const LAST_SKIP: usize = 25_000;
/// Rows a list may grow to.
const MOST_ROWS: usize = 1000;
const NAME_FIELDS: [&str; 4] = ["products.brand_name", "products.active_ingredients.name", "openfda.brand_name", "openfda.generic_name"];

/// The whole name as one phrase, so that nothing in it is read as a search operator.
fn phrase(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    format!("\"{}\"", words.join(" ").replace('\\', "\\\\").replace('"', "\\\""))
}

fn search_url(name: &str, skip: usize) -> String {
    let mut url = format!("{API}?limit={PAGE}&skip={skip}");
    if !name.trim().is_empty() {
        let search: Vec<String> = NAME_FIELDS.iter().map(|field| format!("{field}:{}", phrase(name))).collect();
        url.push_str(&format!("&search={}", sdk::encode_component(&search.join(" OR "))));
    }
    url
}

fn application_url(number: &str) -> String {
    format!("{API}?search=application_number:{}", sdk::encode_component(&phrase(number)))
}

/// The answer with its `results`. Only the message for "no matches" counts as an empty answer.
async fn ask(url: String) -> Result<Value, Fault> {
    let reply = web::Request::get(url).limit(16 * 1024 * 1024).send().await?;
    if reply.status == 404 {
        let error = reply.json().unwrap_or_default();
        if error["error"]["code"] == "NOT_FOUND" && error["error"]["message"] == "No matches found!" {
            return Ok(json!({"results": []}));
        }
    }
    let answer = kit::judge(&reply, SERVICE)?;
    if answer["results"].is_array() { Ok(answer) } else { Err(kit::unreadable(SERVICE)) }
}

/// What a row of the list needs.
fn brief(drug: &Value) -> Value {
    let product = &drug["products"][0];
    json!({
        "number": kit::show(&drug["application_number"]), "sponsor": kit::show(&drug["sponsor_name"]),
        "brand": kit::show(&product["brand_name"]), "generic": kit::show(&drug["openfda"]["generic_name"][0]),
        "form": kit::show(&product["dosage_form"]), "route": kit::show(&product["route"]),
    })
}

fn line(out: &mut String, label: &str, value: &Value) {
    out.push_str(&format!("- **{label}:** {}\n", ui::escape_markdown(&kit::show_or(value, "N/A"))));
}

/// The values of a list field; the line is left out when the source has none.
fn listed(out: &mut String, label: &str, values: &Value) {
    let values: Vec<String> = kit::array(values).iter().map(kit::md).filter(|value| !value.is_empty()).collect();
    if !values.is_empty() {
        out.push_str(&format!("- **{label}:** {}\n", values.join(", ")));
    }
}

fn product(out: &mut String, product: &Value) {
    out.push_str(&format!("### {}\n", ui::escape_markdown(&kit::show_or(&product["brand_name"], "N/A"))));
    for (label, key) in [
        ("Product Number", "product_number"),
        ("Dosage Form", "dosage_form"),
        ("Route of Administration", "route"),
        ("Marketing Status", "marketing_status"),
        ("Reference Drug", "reference_drug"),
        ("Reference Standard", "reference_standard"),
    ] {
        line(out, label, &product[key]);
    }
    let ingredients = kit::array(&product["active_ingredients"]);
    if !ingredients.is_empty() {
        out.push_str("- **Active Ingredients:**\n");
    }
    for ingredient in ingredients {
        let strength = kit::show_or(&ingredient["strength"], "N/A");
        out.push_str(&format!("  - {} - {}\n", ui::escape_markdown(&kit::show_or(&ingredient["name"], "N/A")), ui::escape_markdown(&strength)));
    }
    out.push('\n');
}

fn submission(out: &mut String, number: usize, submission: &Value) {
    out.push_str(&format!("### Submission {number}\n"));
    for (label, key) in [("Type", "submission_type"), ("Number", "submission_number"), ("Status", "submission_status"), ("Status Date", "submission_status_date")] {
        line(out, label, &submission[key]);
    }
    for (label, key) in [("Review Priority", "review_priority"), ("Class Code", "submission_class_code"), ("Class Description", "submission_class_code_description")] {
        if !kit::show(&submission[key]).is_empty() {
            line(out, label, &submission[key]);
        }
    }
    let documents = kit::array(&submission["application_docs"]);
    if !documents.is_empty() {
        out.push_str("- **Documents:**\n");
    }
    for document in documents {
        let link = kit::md_link(&kit::show_or(&document["type"], "Document"), kit::text(document, "url"));
        out.push_str(&format!("  - {link} ({})\n", ui::escape_markdown(&kit::show_or(&document["date"], "N/A"))));
    }
    out.push('\n');
}

/// Everything the source says about one application.
fn page(drug: &Value, meta: &Value) -> String {
    let brand = kit::show_or(&drug["products"][0]["brand_name"], "Unknown");
    let mut out = format!("# {}\n\n## Basic Information\n", ui::escape_markdown(&brand));
    line(&mut out, "Application Number", &drug["application_number"]);
    line(&mut out, "Sponsor", &drug["sponsor_name"]);
    line(&mut out, "Generic Name", &drug["openfda"]["generic_name"][0]);
    let products = kit::array(&drug["products"]);
    out.push_str(if products.is_empty() { "\n" } else { "\n## Products\n" });
    products.iter().for_each(|entry| product(&mut out, entry));
    let mut fda = String::new();
    for (label, key) in [
        ("Brand Names", "brand_name"),
        ("Generic Names", "generic_name"),
        ("Manufacturers", "manufacturer_name"),
        ("Product Types", "product_type"),
        ("Product NDCs", "product_ndc"),
    ] {
        listed(&mut fda, label, &drug["openfda"][key]);
    }
    if !fda.is_empty() {
        out.push_str(&format!("## FDA Data\n{fda}\n"));
    }
    let submissions = kit::array(&drug["submissions"]);
    if !submissions.is_empty() {
        out.push_str("## Submissions\n");
    }
    for (index, entry) in submissions.iter().enumerate() {
        submission(&mut out, index + 1, entry);
    }
    out.push_str("---\n\n*Data sourced from openFDA. Please refer to official FDA documentation for medical decisions.*\n");
    let disclaimer = kit::md(&meta["disclaimer"]);
    if !disclaimer.is_empty() {
        out.push_str(&format!("\n**openFDA states:** {disclaimer}\n"));
    }
    let updated = kit::md(&meta["last_updated"]);
    if !updated.is_empty() {
        out.push_str(&format!("\nData last updated by openFDA: {updated}\n"));
    }
    out
}

fn copies(view: &mut View, ids: &mut Vec<String>, brief: &Value) {
    for (title, key, said) in [
        ("Copy Application Number", "number", "Application number copied"),
        ("Copy Brand Name", "brand", "Brand name copied"),
        ("Copy Generic Name", "generic", "Generic name copied"),
    ] {
        let text = kit::text(brief, key);
        if !text.is_empty() {
            ids.push(kit::copy(view, title, text, said));
        }
    }
}

struct Drugs;

impl App for Drugs {
    fn home(&self, _: &str, _: &Value) -> Value {
        json!({"search": "remote"})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if let Some(number) = screen["number"].as_str() {
            let answer = ask(application_url(number)).await?;
            let drug = answer["results"].get(0).ok_or_else(|| Fault::titled("Not Found", "openFDA does not list this application any more."))?;
            screen["page"] = json!(page(drug, &answer["meta"]));
            screen["drug"] = brief(drug);
            return Ok(());
        }
        let appending = screen["appending"] == true;
        let skip = if appending { screen["next"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0) } else { 0 };
        let mut answer = ask(search_url(kit::text(screen, "query"), skip)).await?;
        let new: Vec<Value> = answer["results"].as_array_mut().map(std::mem::take).unwrap_or_default().iter().map(brief).collect();
        let next = skip.saturating_add(PAGE);
        let total = answer["meta"]["results"]["total"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
        let mut rows = if appending { kit::array(&screen["rows"]).to_vec() } else { vec![] };
        rows.extend(new);
        screen["more"] = json!(next < total && next <= LAST_SKIP && rows.len() < MOST_ROWS);
        screen["next"] = json!(next);
        screen["total"] = json!(total);
        screen["rows"] = Value::Array(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if let Some(number) = screen["number"].as_str() {
            let drug = &screen["drug"];
            let mut ids = vec![kit::open(view, "View on FDA API", &application_url(number))];
            copies(view, &mut ids, drug);
            ids.push(kit::refresh(view));
            let brand = kit::text(drug, "brand");
            return (if brand.is_empty() { number } else { brand }.into(), kit::detail(kit::text(screen, "page"), vec![], ids));
        }
        let mut rows = vec![];
        for (index, drug) in kit::array(&screen["rows"]).iter().enumerate() {
            let (number, brand) = (kit::text(drug, "number"), kit::text(drug, "brand"));
            let mut ids = vec![];
            if !number.is_empty() {
                ids.push(view.action("View Details", "push", json!({"number": number})));
                ids.push(kit::open(view, "View on FDA API", &application_url(number)));
            }
            copies(view, &mut ids, drug);
            let extras = ["generic", "form", "route", "number"].map(|key| kit::text(drug, key).to_owned()).into();
            let title = if brand.is_empty() { "Unknown Brand" } else { brand };
            let icon = kit::icon("document", "blue");
            rows.push(Row { id: &format!("{index}-{number}"), title, subtitle: kit::text(drug, "sponsor"), icon, extras, actions: ids }.build());
        }
        if rows.is_empty() {
            rows.push(kit::nothing(screen, "No Results", "openFDA has no approved drug with this name. Check the spelling or try its generic name.", &[]));
        }
        let props = kit::props(screen, "Search by brand, generic name or ingredient", screen["more"] == true);
        ("Search Drugs".into(), kit::collection(screen, rows, props))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Drugs, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_cannot_become_an_operator() {
        assert_eq!(phrase("  a\\b \"OR\"\n c "), "\"a\\\\b \\\"OR\\\" c\"");
        let url = search_url("аспирин 💊", 50);
        assert!(url.contains("skip=50") && url.contains("generic_name%3A%22%D0%B0") && !url.contains(' '), "{url}");
        assert!(!search_url("  ", 0).contains("search="));
        assert!(application_url("NDA1\" OR x:\"").contains("NDA1%5C%22%20OR%20x%3A%5C%22"));
    }

    #[test]
    fn a_page_keeps_the_words_of_the_source() {
        let drug = json!({
            "application_number": "NDA1", "openfda": {"brand_name": ["A", "B"], "generic_name": ["GEN"], "product_ndc": []},
            "products": [
                {"brand_name": "A*", "reference_drug": "TBD", "active_ingredients": [{"name": "X", "strength": "5MG **Federal note**"}]},
                {"brand_name": "Second"},
            ],
            "submissions": [{"submission_type": "ORIG", "application_docs": [{"type": "Label", "url": "javascript:x", "date": "20200101"}]}, null],
        });
        let text = page(&drug, &json!({"disclaimer": "Do not rely on openFDA", "last_updated": "2026-12-20"})).replace('\\', "");
        for part in ["# A*", "**Reference Drug:** TBD", "X - 5MG **Federal note**", "### Second", "**Dosage Form:** N/A", "**Brand Names:** A, B", "Label (20200101)", "### Submission 2", "Do not rely on openFDA", "2026-12-20"] {
            assert!(text.contains(part), "{part} is missing in {text}");
        }
        assert!(!text.contains("Product NDCs") && !text.contains("javascript"));
        assert!(page(&Value::Null, &Value::Null).contains("# Unknown"));
    }
}
