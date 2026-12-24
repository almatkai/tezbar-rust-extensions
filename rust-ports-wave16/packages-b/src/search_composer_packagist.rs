//! Search Composer Packagist: PHP packages through Packagist's own search API.
use crate::kit::{self, Found, Spec};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SITE: &str = "https://packagist.org";
const SPEC: Spec = Spec {
    title: "Search Packagist",
    placeholder: "Search packages",
    hint: "Type a package name or what it does, such as monolog",
};

fn read(reply: &Value) -> Result<Found, String> {
    let found = reply["results"].as_array().ok_or("Packagist returned an unexpected answer")?;
    let rows = found
        .iter()
        // Virtual packages have no page of their own and cannot be installed by themselves.
        .filter(|package| !ui::text(package, "name").is_empty() && package["virtual"] != true)
        .map(|package| {
            let abandoned = &package["abandoned"];
            json!({
                "name": kit::line(package, "name", 300),
                "about": kit::line(package, "description", 600),
                "repository": ui::text(package, "repository"),
                "stars": package["favers"].as_u64().unwrap_or_default(),
                "downloads": package["downloads"].as_u64().unwrap_or_default(),
                // Either true or the name of the package to use instead.
                "abandoned": abandoned.is_string() || *abandoned == true,
                "instead": ui::clean_line(abandoned.as_str().unwrap_or_default(), 300),
            })
        })
        .collect();
    Ok(Found { rows, more: reply["next"].is_string() })
}

async fn fetch(query: &str, page: u64) -> Result<Found, String> {
    if query.is_empty() {
        return Ok(Found { rows: vec![], more: false });
    }
    let page = page.to_string();
    let url = kit::address(&format!("{SITE}/search.json"), &[("q", query), ("per_page", "30"), ("page", &page)]);
    web::Request::get(url).json().await.and_then(|reply| read(&reply))
}

async fn search(state: &mut Value) {
    let found = fetch(ui::text(state, "query"), 1).await;
    kit::keep(state, found);
}

fn draw(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let rows = kit::list(&state["rows"])
        .iter()
        .map(|package| {
            let (name, instead) = (ui::text(package, "name"), ui::text(package, "instead"));
            let mut actions = vec![
                view.action("Copy Composer Require Command", "copy", format!("composer require {name}")),
                view.action("Copy Composer Require Dev Command", "copy", format!("composer require --dev {name}")),
                view.action("Copy Package Name", "copy", name),
            ];
            kit::open(&mut view, &mut actions, "Open Repository", ui::text(package, "repository"));
            kit::open(&mut view, &mut actions, "Open Packagist Page", &format!("{SITE}/packages/{}", kit::path(name)));
            if !instead.is_empty() {
                actions.push(view.action("Copy Replacement Package Name", "copy", instead));
            }
            let abandoned = match (package["abandoned"] == true, instead) {
                (false, _) => String::new(),
                (true, "") => "abandoned".into(),
                (true, other) => format!("abandoned, use {}", kit::short(other, 40)),
            };
            let downloads = format!("{} installs", kit::compact(package["downloads"].as_u64().unwrap_or_default()));
            let stars = format!("\u{2605} {}", kit::thousands(package["stars"].as_u64().unwrap_or_default()));
            kit::row(name, "raycast-Box", name, ui::text(package, "about"), &[&abandoned, &downloads, &stars], actions)
        })
        .collect();
    let sections = kit::rows_for(state, rows);
    kit::results(view, state, &SPEC, sections, json!({}))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if kit::typing(op, payload, state).await {
        search(state).await;
        return Ok(draw(state));
    }
    match op {
        kit::MORE => {
            let next = kit::next_page(state);
            let found = fetch(ui::text(state, "query"), next).await?;
            kit::append(state, found, "name");
        }
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            if verb == "refresh" {
                search(state).await;
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abandoned_packages_name_their_replacement() {
        let reply = json!({"next": "https://packagist.org/x", "results": [
            {"name": "swiftmailer/swiftmailer", "abandoned": "symfony/mailer"},
            {"name": "a/b", "abandoned": true}, {"name": "c/d"}, {"name": "psr/log-implementation", "virtual": true}, {}
        ]});
        let found = read(&reply).unwrap();
        let seen: Vec<_> = found.rows.iter().map(|r| (r["abandoned"] == true, ui::text(r, "instead"))).collect();
        assert_eq!(seen, [(true, "symfony/mailer"), (true, ""), (false, "")]);
        assert!(found.more && read(&json!({"status": "error"})).is_err());
    }
}
