//! PHP docs: the function lookup of php.net, with the pages opened before.
use crate::{
    docs::{self, Listing, Step},
    html, menu,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const SITE: &str = "https://www.php.net";

/// What kind of page an address of the manual leads to, for example "Function".
fn kind(url: &str) -> &'static str {
    let page = url.rsplit('/').next().unwrap_or_default();
    match page.split('.').next().unwrap_or_default() {
        "function" => "Function",
        "class" => "Class",
        "language" | "control-structures" => "Language",
        "book" | "ref" | "intro" => "Extension",
        // "arrayobject.count.php" is a method; "index.php" is not.
        _ if page.matches('.').count() == 2 => "Method",
        _ => "Manual",
    }
}

fn closest(page: &str) -> Vec<Value> {
    let list = html::inner(page, |tag| tag.attr("id").as_deref() == Some("quickref_functions")).unwrap_or_default();
    let mut found = menu::links(list, SITE, |_| false, |_| true);
    for entry in &mut found {
        entry["section"] = "Closest matches".into();
        entry["subtitle"] = kind(ui::text(entry, "url")).into();
    }
    found
}

async fn search(query: &str) -> Result<Vec<Value>, String> {
    let words = docs::encode(query);
    let reply = web::Request::get(format!("{SITE}/manual-lookup.php?pattern={words}")).timeout(15).send().await?;
    let mut found = if (300..400).contains(&reply.status) {
        // The site goes straight to a page whose name is exactly the pattern.
        let page = reply
            .header("location")
            .and_then(|to| Url::parse(SITE).ok()?.join(to).ok())
            .filter(|to| to.host_str().is_some_and(|host| host == "php.net" || host.ends_with(".php.net")))
            .ok_or("php.net sent an unexpected answer")?;
        vec![json!({"title": query, "subtitle": kind(page.as_str()), "url": page.as_str(), "section": "Exact match"})]
    } else {
        let page = reply.success()?.text();
        if !page.contains("quickref_functions") {
            return Err("php.net sent an unexpected answer".into());
        }
        closest(&page)
    };
    found.push(json!({
        "title": format!("Search php.net for \u{201c}{query}\u{201d}"),
        "url": format!("{SITE}/search.php?pattern={words}"),
        "section": "Website",
        "search": true,
    }));
    Ok(found)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(_) => {}
        Step::Verb(verb, entry) => match verb.as_str() {
            "visit" => {
                let reply = ui::open_url(ctx, ui::text(&entry, "url")).await?;
                docs::save_recent(ctx, entry, true).await;
                return Ok(reply);
            }
            "forget" => docs::save_recent(ctx, entry, false).await,
            _ => return Ok(sdk::unchanged()),
        },
    }
    docs::pause(op).await;
    let query = ui::text(state, "query").to_owned();
    let found = if query.is_empty() {
        let mut found = docs::recent(ctx).await;
        found.iter_mut().for_each(|entry| entry["section"] = "Recently opened".into());
        Ok(found)
    } else {
        search(&query).await
    };
    let listing = Listing {
        title: "PHP Documentation",
        placeholder: "Search functions, classes and topics",
        nothing: "Type to search php.net",
        offline: query.is_empty(),
        ..Listing::default()
    };
    Ok(docs::show_hits(ui::View::default(), state, listing, found, &format!("{SITE}/manual/en/"), |view, entry| {
        let url = ui::text(entry, "url");
        let mut actions = vec![if entry["search"] == true {
            view.action("Open in Browser", "open", url)
        } else {
            view.action("Open in Browser", "visit", entry.clone())
        }];
        actions.push(view.action("Copy URL", "copy", url));
        if query.is_empty() {
            actions.push(view.action("Remove from Recent", "forget", entry.clone()));
        }
        ui::list_item(url, ui::text(entry, "title"), ui::text(entry, "subtitle"), None, actions)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closest_matches_are_read() {
        let page = "<ul id=\"other\"><li><a href=\"/x\">x</a></li></ul><ul id=\"quickref_functions\">\n\
            <li><a href=\"/manual/en/function.strlen.php\"><b>strlen</b></a></li><li><a href=\"/manual/en/arrayobject.count.php\">count</a></li></ul><a href=/z>z</a>";
        let found = closest(page);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0], json!({"title": "strlen", "url": "https://www.php.net/manual/en/function.strlen.php",
            "section": "Closest matches", "subtitle": "Function"}));
        assert_eq!(found[1]["subtitle"], "Method");
        assert!(closest("<p>").is_empty());
    }

    #[test]
    fn kinds_come_from_the_address() {
        for (page, expected) in [("class.pdo.php", "Class"), ("language.types.enumerations.php", "Language"),
            ("book.array.php", "Extension"), ("index.php", "Manual"), ("", "Manual")] {
            assert_eq!(kind(&format!("https://www.php.net/manual/en/{page}")), expected, "{page}");
        }
    }
}