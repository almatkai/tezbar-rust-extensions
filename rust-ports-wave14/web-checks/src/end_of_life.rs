//! End of Life: products of endoflife.date and the support dates of their releases.
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

use crate::shared::{self, list, Step};

const API: &str = "https://endoflife.date/api/v1/products";
const SITE: &str = "https://endoflife.date";
const TITLE: &str = "End of Life";
const KIND: &str = "List.Item.Detail";

fn strings(value: &Value) -> Vec<&str> {
    list(value).iter().filter_map(Value::as_str).collect()
}

/// A product name that is safe inside the address of the service.
fn slug(value: &Value) -> Option<&str> {
    let name = value.as_str()?;
    let safe = !name.is_empty()
        && name.len() <= 100
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b));
    safe.then_some(name)
}

/// What the release gets today, with a mark for the list.
fn status(release: &Value) -> (&'static str, &'static str) {
    let is = |key: &str| release[key].as_bool();
    if is("isDiscontinued") == Some(true) {
        return ("🔴", "Discontinued");
    }
    if is("isMaintained") == Some(false) {
        return ("🔴", "End of life");
    }
    match (is("isEoas"), is("isEoes"), is("isEol")) {
        (Some(false), _, _) if is("isLts") == Some(true) => ("🔵", "LTS"),
        (Some(false), _, _) => ("🟢", "Active support"),
        (_, Some(false), Some(true)) | (Some(true), Some(false), _) => ("🟠", "Extended support"),
        (None, None, eol) if eol != Some(true) => ("🟢", "Active support"),
        _ => ("🟢", "Maintained"),
    }
}

fn when(raw: &Value) -> Option<String> {
    let raw = raw.as_str().filter(|raw| !raw.is_empty())?;
    Some(match shared::date(raw) {
        Some(day) => format!("{day} ({})", shared::distance(day, shared::today())),
        None => ui::clean_line(raw, 60),
    })
}

fn facts(product: &Value, release: &Value) -> Vec<Value> {
    let label = |key: &str, other: &str| {
        let named = ui::clean_line(ui::text(&product["labels"], key), 80);
        if named.is_empty() { other.to_owned() } else { named }
    };
    let mut rows = vec![shared::fact(KIND, "Status", status(release).1)];
    let codename = ui::clean_line(ui::text(release, "codename"), 100);
    if !codename.is_empty() {
        rows.push(shared::fact(KIND, "Codename", &codename));
    }
    let mut dated = |title: &str, raw: &Value| {
        if let Some(text) = when(raw) {
            rows.push(shared::fact(KIND, title, &text));
        }
    };
    dated("Released", &release["releaseDate"]);
    dated("Long-term support from", &release["ltsFrom"]);
    dated(&format!("{} until", label("eoas", "Active support")), &release["eoasFrom"]);
    dated(&format!("{} until", label("eol", "Support")), &release["eolFrom"]);
    dated(&format!("{} until", label("eoes", "Extended support")), &release["eoesFrom"]);
    dated("Discontinued", &release["discontinuedFrom"]);
    let latest = &release["latest"];
    let version = ui::clean_line(ui::text(latest, "name"), 100);
    if !version.is_empty() {
        rows.push(shared::line(KIND));
        rows.push(shared::link(KIND, "Latest version", &version, ui::text(latest, "link")));
        if let Some(text) = when(&latest["date"]) {
            rows.push(shared::fact(KIND, "Latest version released", &text));
        }
    }
    rows
}

async fn products(state: &mut Value, screen: &Value, fresh: bool) -> Value {
    let data = match shared::get_json("endoflife.date", API, fresh).await {
        Ok(data) if data["result"].is_array() => data,
        other => {
            let reason = other.err().unwrap_or_else(|| "The product list has changed its format".into());
            return shared::failed(state, TITLE, "Could not load the products", &reason, Some(("Open endoflife.date", SITE)));
        }
    };
    let mut view = ui::View::default();
    let found: Vec<&Value> = list(&data["result"])
        .iter()
        .filter(|p| slug(&p["name"]).is_some())
        .filter(|p| {
            let words = [ui::text(p, "label"), ui::text(p, "name")];
            shared::matches(shared::query(screen), words.into_iter().chain(strings(&p["aliases"])).chain(strings(&p["tags"])))
        })
        .collect();
    let refresh = [view.action("Refresh", "refresh", Value::Null)];
    if found.is_empty() {
        let message = shared::Message { heading: "No products found", text: "Try another name or tag." };
        return shared::notice(state, view, TITLE, message, &refresh);
    }
    let limit = shared::pages(screen) * shared::PAGE;
    let rows = found
        .iter()
        .take(limit)
        .map(|product| {
            let name = ui::text(product, "name");
            let label = ui::clean_line(ui::text(product, "label"), 200);
            let label = if label.is_empty() { name.to_owned() } else { label };
            let actions = [
                view.action("Show Releases", "push", json!({"product": name, "label": label, "q": ""})),
                view.action("View on endoflife.date", "open", format!("{SITE}/{name}")),
            ];
            let aliases = shared::short(&strings(&product["aliases"]).join(", "), 50);
            let tags = shared::short(&strings(&product["tags"]).join(", "), 50);
            shared::row(name, &label, &aliases, "", &[tags], &actions)
        })
        .collect();
    let root = ui::node(
        "List",
        json!({
            "searchBarPlaceholder": "Search products",
            "actionIds": refresh,
            "pagination": {"hasMore": found.len() > limit},
        }),
        rows,
    );
    shared::finish(state, view, TITLE, root)
}

async fn releases(state: &mut Value, screen: &Value, fresh: bool) -> Value {
    let name = slug(&screen["product"]).unwrap_or_default();
    let title = format!("{} Releases", ui::text(screen, "label"));
    let page = format!("{SITE}/{name}");
    let data = match shared::get_json("endoflife.date", &format!("{API}/{name}"), fresh).await {
        Ok(data) if data["result"]["releases"].is_array() => data,
        other => {
            let reason = other.err().unwrap_or_else(|| "The product page has changed its format".into());
            return shared::failed(state, &title, "Could not load the releases", &reason, Some(("View on endoflife.date", &page)));
        }
    };
    let product = &data["result"];
    let mut view = ui::View::default();
    let general = [view.action("View on endoflife.date", "open", page), view.action("Refresh", "refresh", Value::Null)];
    let found: Vec<&Value> = list(&product["releases"])
        .iter()
        .filter(|r| {
            let texts = [ui::text(r, "name"), ui::text(r, "label"), ui::text(r, "codename"), status(r).1];
            shared::matches(shared::query(screen), texts)
        })
        .collect();
    if found.is_empty() {
        let message = shared::Message { heading: "No releases found", text: "Try another version." };
        return shared::notice(state, view, &title, message, &general);
    }
    let limit = shared::pages(screen) * shared::PAGE;
    let rows = found
        .iter()
        .take(limit)
        .enumerate()
        .map(|(index, release)| {
            let (mark, text) = status(release);
            let mut actions = vec![general[0].clone()];
            if let Some(link) = tezbar_port_kit::web::safe_link(ui::text(&release["latest"], "link")) {
                actions.push(view.action("View Latest Release", "open", link));
            }
            let label = ui::clean_line(ui::text(release, "label"), 200);
            let label = if label.is_empty() { ui::clean_line(ui::text(release, "name"), 200) } else { label };
            let row = shared::row(&format!("release-{index}"), &label, "", mark, &[text.into()], &actions);
            shared::with_detail(row, None, facts(product, release))
        })
        .collect();
    let root = ui::node(
        "List",
        json!({
            "isShowingDetail": true,
            "searchBarPlaceholder": "Search releases",
            "actionIds": general,
            "pagination": {"hasMore": found.len() > limit},
        }),
        rows,
    );
    shared::finish(state, view, &title, root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"q": ""})).await? {
        Step::Show { fresh } => fresh,
        Step::Done(reply) => return Ok(reply),
        Step::Verb(..) => false,
    };
    let screen = shared::top(state);
    Ok(if screen["product"].is_string() {
        releases(state, &screen, fresh).await
    } else {
        products(state, &screen, fresh).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn support_is_told_from_the_flags() {
        for (release, expected) in [
            (json!({"isDiscontinued": true, "isMaintained": true}), "Discontinued"),
            (json!({"isMaintained": false, "isEoas": false}), "End of life"),
            (json!({"isMaintained": true, "isEoas": false, "isLts": true}), "LTS"),
            (json!({"isMaintained": true, "isEoas": false, "isLts": false}), "Active support"),
            (json!({"isMaintained": true, "isEol": true, "isEoes": false}), "Extended support"),
            (json!({"isMaintained": true, "isEoas": true, "isEol": false, "isEoes": false}), "Extended support"),
            (json!({"isMaintained": true, "isEoas": true, "isEol": false, "isEoes": null}), "Maintained"),
            (json!({"isMaintained": true, "isEol": false}), "Active support"),
        ] {
            assert_eq!(status(&release).1, expected, "{release}");
        }
    }

    #[test]
    fn names_cannot_change_the_address() {
        for good in ["nodejs", "red-hat-openshift", "visual_studio", "c++"] {
            assert_eq!(slug(&json!(good)), Some(good));
        }
        for bad in [json!("../x"), json!("a/b"), json!("a?b"), json!(""), json!(null), json!("ж")] {
            assert_eq!(slug(&bad), None, "{bad}");
        }
    }

    #[test]
    fn missing_fields_do_not_panic() {
        assert_eq!(facts(&json!({}), &json!({})).len(), 1);
        assert_eq!(when(&json!("soon")), Some("soon".into()));
        assert_eq!(when(&json!(null)), None);
    }
}
