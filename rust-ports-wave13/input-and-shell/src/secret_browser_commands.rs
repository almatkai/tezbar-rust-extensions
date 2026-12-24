//! Secret Browser Commands: a searchable list of the internal pages of Chromium browsers.
mod catalog;
mod parse;

use catalog::{find_browser, Browser, Page, BROWSERS};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const TITLE: &str = "Secret Browser Commands";
const PAGE_SIZE: usize = 100;
const STARRED: [&str; 5] = ["extensions", "bookmarks", "downloads", "whats-new", "flags"];
/// Windows browsers ignore an internal address that another program gives them.
const CAN_OPEN: bool = cfg!(target_os = "macos");

struct Choices {
    browser: &'static Browser,
    starred: Vec<String>,
    details: bool,
    unusable: bool,
}

impl Choices {
    async fn read(ctx: &ExtensionContext) -> Self {
        let store = sdk::read_store(ctx, "choices").await.unwrap_or_default();
        let starred = match store["starred"].as_array() {
            Some(list) => list.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
            None => STARRED.map(str::to_owned).to_vec(),
        };
        Self {
            browser: find_browser(ui::text(&store, "browser")).unwrap_or(&BROWSERS[2]),
            starred,
            details: store["details"] != false,
            unusable: store["unusable"] != false,
        }
    }
}

async fn choose(ctx: &ExtensionContext, key: &'static str, value: Value) -> Result<(), String> {
    sdk::update_store(ctx, "choices", move |store| {
        store[key] = value;
        Ok(())
    })
    .await
    .map(|_| ())
}

/// Most pages get the browser's own scheme; "chrome-untrusted://" pages are complete already.
fn address(browser: &Browser, path: &str) -> String {
    if path.contains("://") {
        path.to_owned()
    } else {
        format!("{}{path}", browser.scheme)
    }
}

fn platform() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else {
        "mac"
    }
}

fn relevant(page: &Page, browser: &Browser, query: &str) -> bool {
    let here = platform();
    page.supported_browsers.iter().any(|b| b == browser.key)
        && (page.platforms.is_empty() || page.platforms.iter().any(|p| p == here))
        && !page.excluded_platforms.iter().any(|p| p == here)
        && [page.name.as_str(), &address(browser, &page.path), &page.description.replace("{browser}", browser.name)]
            .iter()
            .any(|text| text.to_lowercase().contains(query))
}

/// Every setting that hides this page, not only the first: turning one off may not be enough.
fn hidden_by(page: &Page, preferences: &Value, unusable: bool) -> Vec<&'static str> {
    let on = |key: &str| preferences[key] != false;
    let mut reasons = vec![];
    if on("hideDebugUrls") && page.is_debug_command {
        reasons.push("crash commands");
    }
    if on("hideUntrustedUrls") && page.is_untrusted {
        reasons.push("untrusted commands");
    }
    if on("hideDeprecatedUrls") && page.is_deprecated {
        reasons.push("removed commands");
    }
    if !unusable && page.not_directly_reachable && page.requires_feature_flag.is_empty() {
        reasons.push("unusable commands");
    }
    reasons
}

fn kind(page: &Page) -> &'static str {
    if page.is_deprecated {
        "Removed"
    } else if page.is_debug_command {
        "Crashes or hangs the browser"
    } else if page.is_internal_debugging {
        "Internal debugging"
    } else if page.is_untrusted {
        "Isolated (untrusted)"
    } else {
        "Standard"
    }
}

fn detail(page: &Page, browser: &Browser, url: &str, starred: bool) -> Value {
    let clean = |text: &str| ui::escape_markdown(&ui::clean_line(text, 2000));
    let description = page.description.replace("{browser}", browser.name);
    let mut text = format!("# {}\n\n{}\n", clean(&page.name), clean(&description));
    if page.is_deprecated {
        text.push_str(&format!("\n**No browser has this page any more.** {}\n", clean(&page.deprecation_note)));
    }
    if !page.requires_feature_flag.is_empty() {
        text.push_str(&format!(
            "\n**Needs a feature switch.** Start the browser with `--enable-features={}`.\n",
            ui::clean_line(&page.requires_feature_flag, 200).replace('`', "")
        ));
    } else if page.not_directly_reachable {
        text.push_str(
            "\n**Does not open in a tab.** The browser lists this address but uses it only inside its own interface.\n",
        );
    }
    if page.is_debug_command {
        text.push_str("\n**This crashes, freezes or closes the browser on purpose.** Unsaved work in it is lost.\n");
    }
    if page.is_internal_debugging {
        text.push_str(&format!(
            "\nTurn on internal debugging pages at `{}chrome-urls` first, or this page stays empty.\n",
            browser.scheme
        ));
    }

    let label = |title: &str, text: &str| {
        ui::node("List.Item.Detail.Metadata.Label", json!({"title": title, "text": text}), vec![])
    };
    let mut rows = vec![label("Address", url), label("Type", kind(page))];
    if !page.is_deprecated {
        let tags = BROWSERS
            .iter()
            .filter(|b| page.supported_browsers.iter().any(|key| key == b.key))
            .map(|b| ui::node("List.Item.Detail.Metadata.TagList.Item", json!({"text": b.name}), vec![]))
            .collect();
        rows.push(ui::node("List.Item.Detail.Metadata.TagList", json!({"title": "Browsers"}), tags));
    }
    let systems = |keys: &[String]| {
        let names = keys.iter().map(|key| match key.as_str() {
            "windows" => "Windows",
            "mac" => "macOS",
            "linux" => "Linux",
            other => other,
        });
        names.collect::<Vec<_>>().join(", ")
    };
    if !page.platforms.is_empty() {
        rows.push(label("Only on", &systems(&page.platforms)));
    }
    if !page.excluded_platforms.is_empty() {
        rows.push(label("Not on", &systems(&page.excluded_platforms)));
    }
    if !CAN_OPEN {
        rows.push(label("To open", &format!("Copy the address and paste it into {}", browser.name)));
    }
    rows.push(label("Starred", if starred { "Yes" } else { "No" }));
    let mut node = ui::node("List.Item.Detail", json!({"markdown": text}), vec![]);
    node["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), rows);
    node
}

async fn list(ctx: &ExtensionContext, payload: &Value, state: &mut Value, again: bool) -> Value {
    let choices = Choices::read(ctx).await;
    let browser = choices.browser;
    let catalog = catalog::load(ctx, again).await;
    let query = ui::text(state, "query").trim().to_lowercase();

    let mut shown = vec![];
    let mut hidden = 0;
    let mut reasons: Vec<&str> = vec![];
    for page in catalog.pages.iter().filter(|page| relevant(page, browser, &query)) {
        let why = hidden_by(page, &payload["preferences"], choices.unusable);
        if why.is_empty() {
            shown.push(page);
        } else {
            hidden += 1;
            reasons.extend(why);
        }
    }
    reasons.sort_unstable();
    reasons.dedup();
    let starred = |page: &Page| choices.starred.contains(&page.id);
    shown.sort_by_key(|page| !starred(page));
    let limit = state["limit"].as_u64().map_or(PAGE_SIZE, |n| n as usize);
    let more = shown.len() > limit;

    let mut view = ui::View::default();
    let shared = [
        view.action("Refresh Command List", "refresh", Value::Null),
        view.action(
            if choices.unusable { "Hide Unusable Commands" } else { "Show Unusable Commands" },
            "unusable",
            !choices.unusable,
        ),
        view.action(if choices.details { "Hide Details" } else { "Show Details" }, "details", !choices.details),
    ];
    let mut rows = vec![];
    for page in shown.iter().take(limit) {
        let url = address(browser, &page.path);
        let mut actions = vec![];
        if CAN_OPEN {
            let target = json!([page.name, url, page.is_debug_command]);
            actions.push(view.action(&format!("Open in {}", browser.name), "open", target));
        }
        actions.push(view.action("Copy URL", "copy", url.as_str()));
        let is_starred = starred(page);
        actions.push(view.action(if is_starred { "Unstar" } else { "Star" }, "star", page.id.as_str()));
        actions.extend(shared.iter().cloned());
        let mut tags = vec![];
        if page.is_deprecated {
            tags.push(json!({"text": "Removed"}));
        }
        if !page.requires_feature_flag.is_empty() {
            tags.push(json!({"text": "Needs a switch"}));
        } else if page.not_directly_reachable {
            tags.push(json!({"text": "Does not open"}));
        }
        if is_starred {
            tags.push(json!({"text": "Starred"}));
        }
        let mut row = ui::list_item(&page.id, &ui::clean_line(&page.name, 200), &page.path, None, actions);
        row["props"]["accessories"] = json!(tags);
        if choices.details {
            row["children"] = json!([detail(page, browser, &url, is_starred)]);
        }
        rows.push(row);
    }

    let empty = rows.is_empty();
    let name = browser.name;
    let children = if empty {
        let mut text = if hidden > 0 {
            format!("{hidden} matching commands are hidden: {}. The extension settings can show them.", reasons.join(", "))
        } else {
            format!("Nothing in {name} matches this search. Try another browser or other words.")
        };
        if let Some(problem) = &catalog.problem {
            text.push_str(&format!(" The full list could not be downloaded. {problem}"));
        }
        vec![ui::empty("List.EmptyView", "No Matching Commands", &text, &shared)]
    } else {
        let title = match &catalog.problem {
            Some(problem) if catalog.pages.len() < catalog::FEWEST => {
                format!("Common pages only: the full list could not be downloaded. {problem}")
            }
            Some(problem) => format!("The list could not be updated. {problem}"),
            None => format!("Pages of {name}"),
        };
        vec![ui::section(&title, rows)]
    };
    let browsers = view.dropdown("Browser", browser.key, "browser", BROWSERS.iter().map(|b| (b.key, b.name)));
    let root = ui::node(
        "List",
        json!({
            "navigationTitle": TITLE,
            "searchBarPlaceholder": "Search internal pages",
            "searchBarAccessory": browsers,
            "isShowingDetail": choices.details && !empty,
            "__hasServerSearch": true,
            "filtering": false,
            "__hasMore": more,
        }),
        children,
    );
    let mut reply = view.finish(state, TITLE, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// macOS only. Pages that crash the browser are opened after a confirmation.
async fn open(ctx: &ExtensionContext, data: &Value) -> CoreResult {
    let browser = Choices::read(ctx).await.browser;
    let name = browser.name;
    let (page, url) = (data[0].as_str().unwrap_or_default(), data[1].as_str().unwrap_or_default());
    if data[2] == true {
        let question = json!({
            "title": format!("Open {page}?"),
            "message": format!("This crashes, freezes or closes {name} on purpose."),
            "detail": "Unsaved work in the browser is lost.",
            "buttons": ["Cancel", format!("Open in {name}")],
            "type": "warning",
        });
        if ctx.host("host.dialog.confirm", question).await?["response"] != 1 {
            return Ok(sdk::unchanged());
        }
    }
    let opening = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/bin/open"))
        .args(["-a", browser.application, url])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .status();
    match tokio::time::timeout(std::time::Duration::from_secs(10), opening).await {
        Ok(Ok(status)) if status.success() => Ok(ui::hud(&format!("Opened in {name}"))),
        _ => Err(format!("{name} could not be opened. Check that it is installed, or copy the URL.")),
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let mut again = false;
    match op {
        "extension:run-command" => {
            // A list that failed to load before is tried again by opening the command.
            again = catalog::failed();
        }
        "extension:search-text-changed" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 500));
            state["limit"] = json!(PAGE_SIZE);
        }
        "extension:load-more" => {
            let limit = state["limit"].as_u64().unwrap_or(PAGE_SIZE as u64);
            state["limit"] = json!((limit + PAGE_SIZE as u64).min(1000));
        }
        "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            match verb.as_str() {
                "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied the URL").await,
                "open" => return open(ctx, &data).await,
                "refresh" => again = true,
                "details" => choose(ctx, "details", data).await?,
                "unusable" => choose(ctx, "unusable", data).await?,
                "browser" => {
                    if let Some(browser) = find_browser(ui::text(&payload["formValues"], "value")) {
                        choose(ctx, "browser", json!(browser.key)).await?;
                    }
                    state["limit"] = json!(PAGE_SIZE);
                }
                "star" => {
                    let id = data.as_str().unwrap_or_default().to_owned();
                    let mut starred = Choices::read(ctx).await.starred;
                    let before = starred.len();
                    starred.retain(|known| *known != id);
                    if starred.len() == before {
                        starred.push(id);
                    }
                    choose(ctx, "starred", json!(starred)).await?;
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(list(ctx, payload, state, again).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(change: impl FnOnce(&mut Page)) -> Page {
        let mut page = Page {
            id: "gpu".into(),
            name: "GPU".into(),
            path: "gpu".into(),
            description: "Graphics in {browser}".into(),
            supported_browsers: vec!["chrome".into()],
            ..Page::default()
        };
        change(&mut page);
        page
    }

    #[test]
    fn addresses_use_the_scheme_of_the_browser() {
        let edge = find_browser("edge").expect("edge");
        assert_eq!(address(edge, "flags"), "edge://flags");
        assert_eq!(address(edge, "chrome-untrusted://print"), "chrome-untrusted://print");
    }

    #[test]
    fn search_covers_name_address_and_description() {
        let chrome = find_browser("chrome").expect("chrome");
        for query in ["", "gpu", "chrome://g", "graphics in google"] {
            assert!(relevant(&page(|_| {}), chrome, query), "{query}");
        }
        assert!(!relevant(&page(|_| {}), chrome, "bookmark"));
        assert!(!relevant(&page(|_| {}), find_browser("edge").expect("edge"), "gpu"), "another browser");
        assert!(!relevant(&page(|p| p.platforms = vec!["linux".into()]), chrome, ""));
        assert!(!relevant(&page(|p| p.excluded_platforms = vec![platform().into()]), chrome, ""));
    }

    #[test]
    fn every_reason_for_hiding_is_named() {
        let both = page(|p| {
            p.is_debug_command = true;
            p.is_untrusted = true;
            p.not_directly_reachable = true;
        });
        assert_eq!(hidden_by(&both, &json!({}), false), ["crash commands", "untrusted commands", "unusable commands"]);
        assert!(hidden_by(&both, &json!({"hideDebugUrls": false, "hideUntrustedUrls": false}), true).is_empty());
        let flagged = page(|p| {
            p.not_directly_reachable = true;
            p.requires_feature_flag = "Feature".into();
        });
        assert!(hidden_by(&flagged, &json!({}), false).is_empty());
    }
}
