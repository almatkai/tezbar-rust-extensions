use crate::{
    array, http, open, read_setting, required, text, ui, with_notice, write_setting, Command, Port,
    RUN,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult};
use url::Url;

const ACTIVE: &str = "active-site";

fn site(raw: &str) -> Result<Url, String> {
    let url = http::link(raw.trim()).ok_or("Enter a Confluence Cloud site URL.")?;
    if url
        .host_str()
        .is_none_or(|host| !host.ends_with(".atlassian.net") || host == ".atlassian.net")
        || url.port().is_some()
        || !matches!(url.path(), "/" | "/wiki" | "/wiki/")
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Use the HTTPS address of an atlassian.net site.".into());
    }
    url.join("/")
        .map_err(|_| "Invalid Confluence Cloud site.".into())
}

fn sites(prefs: &Value) -> Result<Vec<Url>, String> {
    let mut sites = vec![site(text(prefs, "siteUrl"))?];
    let secondary = text(prefs, "secondSiteUrl");
    if !secondary.trim().is_empty() {
        let secondary = site(secondary)?;
        if !sites.contains(&secondary) {
            sites.push(secondary);
        }
    }
    Ok(sites)
}

pub async fn handle(port: &Port, command: &str, input: &mut Command<'_>) -> CoreResult {
    let prefs = input.prefs();
    let sites = sites(&prefs)?;
    let active = {
        let _guard = port.settings.lock().await;
        if input.verb() == "site" {
            let chosen = input.data().as_str().unwrap_or_default();
            let selected = sites
                .iter()
                .find(|site| site.as_str() == chosen)
                .ok_or("Site is no longer configured.")?;
            write_setting(&input.ctx.paths.data_dir, ACTIVE, selected.as_str())?;
            chosen.to_owned()
        } else {
            read_setting(&input.ctx.paths.data_dir, ACTIVE)?
        }
    };
    let site = sites
        .iter()
        .find(|site| site.as_str() == active)
        .unwrap_or(&sites[0]);
    match command {
        "new-page" | "new-blog" | "new-whiteboard" => {
            if input.operation != RUN {
                return Ok(sdk::unchanged());
            }
            let mut url = site
                .join(&format!(
                    "wiki/create-content/{}",
                    command.trim_start_matches("new-")
                ))
                .map_err(|_| "Invalid creation URL.")?;
            url.query_pairs_mut().extend_pairs([
                ("spaceKey", ""),
                ("parentPageId", ""),
                ("withFallback", "true"),
                ("source", "createBlankFabricPage"),
            ]);
            open(input.ctx, &url).await
        }
        "switch-site" => {
            let mut view = ui::View::default();
            let mut rows = Vec::new();
            for item in &sites {
                let action = view.action("Switch Site", "site", json!(item.as_str()));
                rows.push(view.row(
                    item.host_str().unwrap_or_default(),
                    if item == site { "Active" } else { "" },
                    vec![action],
                ));
            }
            let result = view.list(
                input.state,
                "Switch Confluence Site",
                None,
                rows,
                "No Configured Sites",
            );
            Ok(if input.verb() == "site" {
                with_notice(result, "Confluence Site Switched")
            } else {
                result
            })
        }
        "go" | "popular" => navigate(input, site, command),
        _ => results(port, input, &prefs, site, command).await,
    }
}

fn navigate(input: &mut Command<'_>, site: &Url, command: &str) -> CoreResult {
    let mut view = ui::View::default();
    let mut rows = Vec::new();
    let locations: &[(&str, &str, &str)] = if command == "popular" {
        &[(
            "Open Popular in Confluence",
            "Find Popular under Discover what?s happening",
            "wiki/home",
        )]
    } else {
        &[
            ("Home", "", "wiki/home"),
            ("Recent", "", "wiki/home/recent"),
            ("Starred", "", "wiki/home/starred"),
            ("Drafts", "", "wiki/home/drafts"),
            ("Spaces", "", "wiki/spaces"),
            ("People", "", "wiki/people/search"),
            ("Templates", "", "wiki/templates"),
            ("Search", "", "wiki/search"),
        ]
    };
    for (title, subtitle, path) in locations {
        let url = site
            .join(path)
            .map_err(|_| "Invalid Confluence page URL.")?;
        let actions = ui::links(&mut view, "Open in Confluence", &url);
        rows.push(view.row(title, subtitle, actions));
    }
    Ok(view.list(
        input.state,
        if command == "popular" {
            "Popular Content"
        } else {
            "Go to Confluence"
        },
        None,
        rows,
        "No Locations",
    ))
}

fn result_link(site: &Url, raw: &str) -> Option<Url> {
    if raw.is_empty() || raw.starts_with("//") {
        return None;
    }
    let mut url = site.join(raw).ok()?;
    if url.origin() != site.origin() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if !url.path().starts_with("/wiki/") {
        url.set_path(&format!("/wiki{}", url.path()));
    }
    Some(url)
}

async fn results(
    port: &Port,
    input: &mut Command<'_>,
    prefs: &Value,
    site: &Url,
    command: &str,
) -> CoreResult {
    let query = input.query().to_owned();
    let title = match command {
        "people" => "Confluence People",
        "recent" => "Recently Viewed",
        _ => "Search Confluence",
    };
    if query.is_empty() && command != "recent" {
        return Ok(ui::View::default().list(
            input.state,
            title,
            Some(&query),
            vec![],
            "Enter a Search Term",
        ));
    }
    let email = required(
        prefs,
        "atlassianEmail",
        "Atlassian email in extension preferences",
    )?;
    let token = required(
        prefs,
        "atlassianToken",
        "Atlassian API token in extension preferences",
    )?;
    let remote = site
        .join("wiki/rest/api/")
        .map_err(|_| "Invalid Confluence API URL.")?;
    let base = http::api(remote.as_str(), "/confluence/")?;
    let mut path = vec!["search"];
    let escaped = query.replace('\\', "\\\\").replace('"', "\\\"");
    let cql = match command {
        "people" => {
            path.push("user");
            format!("user.fullname ~ \"{escaped}\"")
        }
        "recent" => {
            if query.is_empty() {
                "id in recentlyViewedContent(100)".to_owned()
            } else {
                format!("id in recentlyViewedContent(100) AND text ~ \"{escaped}\"")
            }
        }
        _ => format!("type in (page, blogpost, attachment) AND text ~ \"{escaped}\""),
    };
    let position = match input.verb() {
        "next" | "first" => input.data().clone(),
        _ => input.state["cursor"].clone(),
    };
    let start = position["start"].as_u64().unwrap_or(0);
    let cursor = text(&position, "cursor");
    let mut url = http::endpoint(&base, &path);
    url.query_pairs_mut()
        .append_pair("cql", &cql)
        .append_pair("limit", "50")
        .append_pair("start", &start.to_string());
    if !cursor.is_empty() {
        url.query_pairs_mut().append_pair("cursor", cursor);
    }
    let response = http::send(port.client.get(url).basic_auth(email, Some(token))).await?;
    let mut view = ui::View::default();
    let mut rows = Vec::new();
    for result in array(&response["results"])? {
        let name = if command == "people" {
            text(&result["user"], "displayName")
        } else {
            text(result, "title")
        };
        let name = if name.is_empty() {
            text(result, "title")
        } else {
            name
        };
        let mut actions = Vec::new();
        let link = result_link(site, text(result, "url")).or_else(|| {
            let account = text(&result["user"], "accountId");
            if command == "people" && !account.is_empty() {
                Some(http::endpoint(site, &["wiki", "people", account]))
            } else {
                None
            }
        });
        if let Some(url) = link {
            actions.extend(ui::links(&mut view, "Open in Confluence", &url));
        }
        rows.push(view.row(
            name,
            text(&result["resultGlobalContainer"], "title"),
            actions,
        ));
    }
    // Resolve only the opaque cursor from the API link. Build the next URL from our own endpoint.
    let next = text(&response["_links"], "next");
    if !next.is_empty() && start < 5000 {
        let next_cursor = site.join(next).ok().and_then(|url| {
            url.query_pairs().find_map(|(name, value)| {
                (name == "cursor" && value.len() <= 4096).then(|| value.into_owned())
            })
        });
        view.global(
            "Next Page",
            "next",
            json!({"start":start+50,"cursor":next_cursor}),
        );
    }
    if start > 0 {
        view.global("First Page", "first", json!(0));
    }
    input.state["cursor"] = position;
    Ok(view.list(
        input.state,
        title,
        Some(&query),
        rows,
        "No Matching Results",
    ))
}
