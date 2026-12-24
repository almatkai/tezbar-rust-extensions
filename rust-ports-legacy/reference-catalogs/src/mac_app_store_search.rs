use crate::{ui, ACTION, REFRESH, RUN, SEARCH};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_RESULTS: usize = 50;
const MAX_DESCRIPTION_CHARS: usize = 400;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchResult {
    pub id: String,
    pub name: String,
    pub description: String,
    pub seller_name: String,
    pub url: String,
    pub artist: Option<String>,
    pub icon: Option<String>,
}

#[derive(Deserialize)]
struct ItunesResponse {
    #[serde(default)]
    results: Vec<ItunesEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItunesEntry {
    bundle_id: Option<String>,
    track_id: Option<u64>,
    track_name: Option<String>,
    description: Option<String>,
    seller_name: Option<String>,
    track_view_url: Option<String>,
    artist_view_url: Option<String>,
    artwork_url60: Option<String>,
}

fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for (idx, ch) in collapsed.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn valid_external_url(raw: &str, https_only: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 || trimmed.chars().any(char::is_control) {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    let allowed = if https_only {
        parsed.scheme() == "https"
    } else {
        matches!(
            parsed.scheme(),
            "https" | "http" | "macappstore" | "itms-apps"
        )
    };
    if allowed {
        Some(parsed.into())
    } else {
        None
    }
}

pub fn build_search_url(term: &str) -> Result<Url, String> {
    let encoded = sdk::encode_form_query(term);
    let prod = format!("https://itunes.apple.com/search?media=software&entity=macSoftware&term={encoded}");
    let rel = format!("/search?media=software&entity=macSoftware&term={encoded}");
    ui::endpoint_url(&prod, "TEZBAR_MAC_APP_STORE_FIXTURE_ORIGIN", &rel)
}

pub fn parse_results(bytes: &[u8]) -> Result<Vec<SearchResult>, String> {
    let parsed: ItunesResponse =
        serde_json::from_slice(bytes).map_err(|_| "Mac App Store returned invalid JSON")?;
    let mut out = Vec::new();
    for entry in parsed.results.into_iter().take(MAX_RESULTS) {
        let Some(name) = entry
            .track_name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(url) = entry
            .track_view_url
            .as_deref()
            .and_then(|u| valid_external_url(u, false))
        else {
            continue;
        };
        let id = entry
            .bundle_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| entry.track_id.map(|n| n.to_string()))
            .unwrap_or_else(|| name.clone());
        let description = entry
            .description
            .as_deref()
            .map(|s| sanitize_single_line(s, MAX_DESCRIPTION_CHARS))
            .unwrap_or_default();
        let seller_name = entry
            .seller_name
            .as_deref()
            .map(|s| sanitize_single_line(s, 120))
            .unwrap_or_default();
        let artist = entry
            .artist_view_url
            .as_deref()
            .and_then(|u| valid_external_url(u, false));
        let icon = entry
            .artwork_url60
            .as_deref()
            .and_then(|u| valid_external_url(u, true));
        out.push(SearchResult {
            id,
            name,
            description,
            seller_name,
            url,
            artist,
            icon,
        });
    }
    Ok(out)
}

async fn fetch_apps(client: &Client, term: &str) -> Result<Vec<SearchResult>, String> {
    if term.trim().is_empty() {
        return Ok(Vec::new());
    }
    let url = build_search_url(term)?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|_| "Could not reach Mac App Store search API".to_string())?;
    if !response.status().is_success() {
        return Err(format!(
            "Mac App Store search returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let bytes = ui::read_bounded(response, MAX_RESPONSE_BYTES, "Mac App Store").await?;
    parse_results(&bytes)
}

pub async fn handle(
    ctx: &ExtensionContext,
    client: &Client,
    command: &str,
    operation: &str,
    _payload: &Value,
    state: &mut Value,
    route: &Value,
) -> CoreResult {
    if command != "index" {
        return Err("Unknown command".into());
    }

    let mut effects = Vec::new();
    if operation == ACTION {
        let verb = ui::text(route, "verb");
        let val = route["value"].as_str().unwrap_or_default();
        match verb {
            "open-url" => {
                let url = valid_external_url(val, false).ok_or("Invalid App Store URL")?;
                ui::open_url(ctx, &url).await?;
                return Ok(sdk::unchanged());
            }
            "copy-id" => {
                ui::copy_text(ctx, val).await?;
                let mut reply = sdk::unchanged();
                reply["effects"] = json!([ui::hud("Copied ID to Clipboard", Some(val))]);
                return Ok(reply);
            }
            "copy-url" => {
                ui::copy_text(ctx, val).await?;
                let mut reply = sdk::unchanged();
                reply["effects"] = json!([ui::hud("Copied URL to Clipboard", Some(val))]);
                return Ok(reply);
            }
            _ => return Err("Unknown action".into()),
        }
    }

    let query = ui::text(state, "query").to_string();
    let should_fetch = !query.trim().is_empty()
        && (operation == SEARCH || operation == RUN || operation == REFRESH);
    if query.trim().is_empty() {
        state["results"] = json!([]);
        state["error"] = Value::Null;
    } else if should_fetch {
        match fetch_apps(client, &query).await {
            Ok(results) => {
                state["results"] = json!(results);
                state["error"] = Value::Null;
            }
            Err(err) => {
                state["results"] = json!([]);
                state["error"] = json!(err);
                effects.push(ui::toast("failure", "Search Failed", Some(&err)));
            }
        }
    }

    render(state, effects)
}

fn render(state: &mut Value, effects: Vec<Value>) -> CoreResult {
    let query = ui::text(state, "query");
    let results: Vec<SearchResult> =
        serde_json::from_value(state["results"].clone()).unwrap_or_default();
    let error = state["error"].as_str().map(str::to_owned);

    let mut view = ui::View::default();
    let copy_url_shortcut = (ui::shortcut_mods(), ".");
    let open_author_shortcut = (ui::shortcut_mods(), "o");
    let mut children = Vec::new();

    if results.is_empty() {
        let (title, description) = if let Some(err) = error.as_deref() {
            ("Search Failed", err)
        } else if query.trim().is_empty() {
            (
                "Search Mac App Store",
                "Type an app name to search the Mac App Store.",
            )
        } else {
            ("No Apps Found", "Try a different search term.")
        };
        children.push(ui::node(
            "List.EmptyView",
            json!({
                "icon": "MagnifyingGlass",
                "title": title,
                "description": description
            }),
            vec![],
        ));
    } else {
        let items: Vec<Value> = results
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let open_app = view.action_full(
                    "Open in App Store",
                    "Action.OpenInBrowser",
                    None,
                    None,
                    None,
                    "open-url",
                    json!(item.url),
                );
                let copy_id = view.action_full(
                    "Copy ID to Clipboard",
                    "Action.CopyToClipboard",
                    None,
                    None,
                    None,
                    "copy-id",
                    json!(item.id),
                );
                let copy_url = view.action_full(
                    "Copy URL to Clipboard",
                    "Action.CopyToClipboard",
                    None,
                    None,
                    Some(copy_url_shortcut),
                    "copy-url",
                    json!(item.url),
                );
                let mut action_ids = vec![open_app, copy_id, copy_url];
                if let Some(artist) = &item.artist {
                    action_ids.push(view.action_full(
                        "Open Author Page in App Store",
                        "Action.OpenInBrowser",
                        None,
                        None,
                        Some(open_author_shortcut),
                        "open-url",
                        json!(artist),
                    ));
                }

                let mut props = json!({
                    "id": format!("app:{index}:{}", item.id),
                    "title": item.name,
                    "actionIds": action_ids
                });
                if !item.description.is_empty() {
                    props["subtitle"] = json!(item.description);
                }
                if !item.seller_name.is_empty() {
                    props["accessories"] = json!([{
                        "icon": "Person",
                        "text": item.seller_name,
                        "tooltip": item.seller_name
                    }]);
                }
                if let Some(icon) = &item.icon {
                    props["icon"] = json!({"source": icon});
                }
                ui::node("List.Item", props, vec![])
            })
            .collect();

        children.push(ui::node(
            "List.Section",
            json!({"title": "Results", "subtitle": items.len().to_string()}),
            items,
        ));
    }

    Ok(view.finish_with_effects(
        state,
        "Search App Store",
        "List",
        json!({
            "searchText": query,
            "searchBarPlaceholder": "Search Mac App Store...",
            "filtering": false,
            "__hasServerSearch": true,
            "throttle": true
        }),
        children,
        effects,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_results_extracts_valid_apps_and_filters_bad_schemes() {
        let payload = br#"{
            "resultCount": 2,
            "results": [
                {
                    "bundleId": "com.apple.dt.Xcode",
                    "trackName": "Xcode",
                    "description": "Developer\nTools\tSuite",
                    "sellerName": "Apple",
                    "trackViewUrl": "https://apps.apple.com/us/app/xcode/id497799835?mt=12",
                    "artistViewUrl": "https://apps.apple.com/us/developer/apple/id284417353?mt=12",
                    "artworkUrl60": "https://is1-ssl.mzstatic.com/image/thumb/Xcode60.png"
                },
                {
                    "bundleId": "bad.entry",
                    "trackName": "BadScheme",
                    "trackViewUrl": "javascript:alert(1)"
                }
            ]
        }"#;
        let parsed = parse_results(payload).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "com.apple.dt.Xcode");
        assert_eq!(parsed[0].description, "Developer Tools Suite");
        assert_eq!(parsed[0].seller_name, "Apple");
        assert!(parsed[0].artist.is_some());
        assert!(parsed[0].icon.is_some());
    }
}
