use reqwest::Url;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_font_and_image_service_ports::*;

const API: &str = "https://api.iconify.design";
const CDN: &str = "https://cdn.jsdelivr.net";
const TITLE: &str = "Iconify — Search Icons";
const PAGE: usize = 36;
const ACTIONS: [(&str, &str); 8] = [
    ("paste", "Paste SVG String"),
    ("copy", "Copy SVG String"),
    ("pasteFile", "Paste SVG File"),
    ("copyFile", "Copy SVG File"),
    ("pasteName", "Paste Name"),
    ("copyName", "Copy Name"),
    ("copyURL", "Copy SVG URL"),
    ("copyDataURI", "Copy Data URI"),
];

struct Iconify(Network);

fn svg(data: &Value, prefs: &Value) -> Option<String> {
    let color = text(prefs, "customColor");
    let color = if text(prefs, "iconColor") == "customColor"
        && (color.len() == 4 || color.len() == 7)
        && color.starts_with('#')
        && color[1..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        color
    } else {
        "currentColor"
    };
    let width = data["width"].as_u64().unwrap_or(16);
    let height = data["height"].as_u64().unwrap_or(16);
    let left = data["left"].as_i64().unwrap_or(0);
    let top = data["top"].as_i64().unwrap_or(0);
    let body = text(data, "body").replace("currentColor", color);
    let markup = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{width}\" height=\"{height}\" viewBox=\"{left} {top} {width} {height}\">{body}</svg>");
    let document = roxmltree::Document::parse(&markup).ok()?;
    let safe = document
        .descendants()
        .filter(|n| n.is_element())
        .all(|node| {
            node.tag_name().namespace() == Some("http://www.w3.org/2000/svg")
                && matches!(
                    node.tag_name().name(),
                    "svg"
                        | "path"
                        | "rect"
                        | "circle"
                        | "ellipse"
                        | "line"
                        | "polyline"
                        | "polygon"
                        | "g"
                        | "defs"
                        | "clipPath"
                        | "mask"
                        | "linearGradient"
                        | "radialGradient"
                        | "stop"
                        | "pattern"
                        | "use"
                        | "title"
                        | "desc"
                )
                && node.attributes().all(|at| {
                    let name = at.name();
                    let value = at.value().trim();
                    if name == "href" {
                        return fragment(value)
                            && matches!(
                                at.namespace(),
                                None | Some("http://www.w3.org/1999/xlink")
                            );
                    }
                    if at.namespace().is_some()
                        || name.starts_with("on")
                        || matches!(name, "style" | "src" | "base")
                    {
                        return false;
                    }
                    // Only local paint servers, clip paths and masks are supported.
                    let lower = value.to_ascii_lowercase();
                    !lower.contains('\\')
                        && !lower.contains("://")
                        && (!lower.contains("url(")
                            || lower
                                .strip_prefix("url(")
                                .and_then(|v| v.strip_suffix(')'))
                                .is_some_and(fragment))
                })
        });
    safe.then_some(markup)
}

fn fragment(value: &str) -> bool {
    value.strip_prefix('#').is_some_and(|id| {
        !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.:".contains(&b))
    })
}

fn data_uri(svg: &str) -> String {
    format!(
        "data:image/svg+xml,{}",
        Url::parse("https://api.iconify.design")
            .expect("fixed URL")
            .query_pairs_mut()
            .append_pair("svg", svg)
            .finish()
            .query()
            .unwrap_or_default()
            .trim_start_matches("svg=")
            .replace('+', "%20")
    )
}

fn formatted_name(set: &str, icon: &str, format: &str) -> String {
    fn pascal(text: &str) -> String {
        text.split(['-', '_'])
            .filter(|s| !s.is_empty())
            .map(|part| format!("{}{}", part[..1].to_ascii_uppercase(), &part[1..]))
            .collect()
    }
    let set_case = pascal(set);
    let icon_case = pascal(icon);
    match format {
        "IconName" => icon_case,
        "icon-name" => icon.to_owned(),
        "set-name-icon-name" => format!("{set}-{icon}"),
        "set-name/icon-name" => format!("{set}/{icon}"),
        "set-name--icon-name" => format!("{set}--{icon}"),
        "setNameIconName" if !set_case.is_empty() => format!(
            "{}{}{icon_case}",
            set_case[..1].to_ascii_lowercase(),
            &set_case[1..]
        ),
        "SetNameIconName" => format!("{set_case}{icon_case}"),
        "<SetNameIconName />" => format!("<{set_case}{icon_case} />"),
        "<set-name-icon-name />" => format!("<{set}-{icon} />"),
        "i-set-name:icon-name" => format!("i-{set}:{icon}"),
        "i-set-name-icon-name" => format!("i-{set}-{icon}"),
        "icon-[set-name--icon-name]" => format!("icon-[{set}--{icon}]"),
        _ => format!("{set}:{icon}"),
    }
}

fn icon_row(payload: &Value, set: &str, name: &str, icon: &str) -> Option<Value> {
    let record = payload["icons"].get(icon)?;
    let body = record["body"].as_str()?;
    if body.len() > 24 * 1024 {
        return None;
    }
    let dimension = |key: &str| record.get(key).or_else(|| payload.get(key));
    Some(json!({
        "set":set,"id":icon,"name":name,"body":body,"width":dimension("width"),"height":dimension("height"),
        "left":dimension("left"),"top":dimension("top")
    }))
}

impl Iconify {
    async fn search(&self, query: &str) -> Result<Vec<Value>, String> {
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let url = self.0.endpoint(API, "/search");
        let data = fetch_json(
            self.0
                .client
                .get(url)
                .query(&[("query", query), ("limit", "100")]),
            "Iconify",
            JSON_LIMIT,
        )
        .await?;
        let mut hits = Vec::new();
        let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut seen = HashSet::new();
        for hit in data["icons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .take(100)
        {
            let Some((set, icon)) = hit.split_once(':') else {
                continue;
            };
            if identifier(set) && identifier(icon) && seen.insert(hit) {
                hits.push((set.to_owned(), icon.to_owned()));
                groups.entry(set.into()).or_default().push(icon.into());
            }
        }
        let mut jobs = tokio::task::JoinSet::new();
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(12));
        for (set, icons) in groups {
            let url = self.0.endpoint(API, &format!("/{set}.json"));
            let request = self.0.client.get(url).query(&[("icons", icons.join(","))]);
            let name = caption(&data["collections"][&set], "name", 100);
            let slots = slots.clone();
            jobs.spawn(async move {
                let _permit = slots
                    .acquire()
                    .await
                    .map_err(|_| "Iconify request interrupted.")?;
                let payload = fetch_json(request, "Iconify", JSON_LIMIT).await?;
                Ok::<_, String>((set, name, payload))
            });
        }
        let mut results = BTreeMap::new();
        while let Some(result) = jobs.join_next().await {
            let (set, name, payload) = result.map_err(|_| "Iconify request interrupted.")??;
            results.insert(set, (name, payload));
        }
        Ok(hits
            .into_iter()
            .filter_map(|(set, id)| {
                let (name, payload) = results.get(&set)?;
                icon_row(payload, &set, name, &id)
            })
            .collect())
    }

    async fn collections(&self) -> CoreResult {
        let url = self
            .0
            .endpoint(CDN, "/gh/iconify/icon-sets/collections.json");
        let data = fetch_json(self.0.client.get(url), "Iconify collections", JSON_LIMIT).await?;
        let sets: Vec<_> = data
            .as_object()
            .ok_or("Iconify returned invalid collections.")?
            .iter()
            .filter(|(id, row)| identifier(id) && row["hidden"] != true)
            .take(512)
            .map(|(id, row)| {
                let name = caption(row, "name", 100);
                json!({"id":id,"name":if name.is_empty() { id } else { &name }})
            })
            .collect();
        Ok(json!(sets))
    }

    async fn collection_icons(&self, set: &str, name: &str) -> Result<Vec<Value>, String> {
        let url = self
            .0
            .endpoint(CDN, &format!("/gh/iconify/icon-sets/json/{set}.json"));
        let data = fetch_json(
            self.0.client.get(url),
            "Iconify collection",
            16 * 1024 * 1024,
        )
        .await?;
        let icons = data["icons"]
            .as_object()
            .ok_or("Iconify returned no icon set.")?;
        Ok(icons
            .keys()
            .filter(|id| identifier(id))
            .take(25000)
            .filter_map(|id| icon_row(&data, set, name, id))
            .collect())
    }

    fn render(&self, state: &mut Value, prefs: &Value, browse: bool) -> Value {
        next_generation(state);
        let mut actions = Vec::new();
        let mut rows = Vec::new();
        let query = text(state, "query");
        let query_lower = query.to_ascii_lowercase();
        let page = state["page"].as_u64().unwrap_or_default() as usize;
        let mut hits = state["icons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|data| !browse || text(data, "id").contains(&query_lower))
            .skip(page * PAGE)
            .peekable();
        for entry in hits.by_ref().take(PAGE) {
            let set = text(entry, "set");
            let id = text(entry, "id");
            let key = format!("{set}:{id}");
            let markup = svg(entry, prefs);
            let mut menu = ACTIONS.to_vec();
            menu.retain(|(op, _)| {
                markup.is_some() || matches!(*op, "copyName" | "pasteName" | "copyURL")
            });
            if let Some(index) = menu
                .iter()
                .position(|p| p.0 == text(prefs, "primaryAction"))
            {
                let primary = menu.remove(index);
                menu.insert(0, primary);
            }
            let ids: Vec<_> = menu
                .into_iter()
                .map(|(op, title)| {
                    let id = item_action(state, &key, op);
                    actions.push(action(&id, title));
                    id
                })
                .collect();
            let mut item = row("Grid", &key, id, text(entry, "name"), &ids);
            if let Some(svg) = markup {
                item["props"]["content"] = json!({"source":data_uri(&svg)});
            }
            rows.push(item);
        }
        for (available, op, label) in [
            (page > 0, "previous", "Previous Page"),
            (hits.peek().is_some(), "next", "Next Page"),
        ] {
            if available {
                let id = item_action(state, "page", op);
                actions.push(action(&id, label));
                rows.push(row("Grid", op, label, "", &[id]));
            }
        }
        let mut extras = json!({"columns":6});
        if browse {
            let sets = std::iter::once(("".into(), "Select Icon Set".into())).chain(
                state["sets"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|row| (text(row, "id").into(), text(row, "name").into())),
            );
            extras["searchBarAccessory"] = dropdown("collection", text(state, "collection"), sets);
        }
        let empty = if browse && text(state, "collection").is_empty() {
            "Select an icon set"
        } else if !browse && query.is_empty() {
            "Type to search all icons"
        } else {
            "No matching icons"
        };
        view(
            "Grid",
            TITLE,
            if browse {
                "Filter icons in set"
            } else {
                "Search all icons"
            },
            query,
            empty,
            rows,
            actions,
            extras,
        )
    }

    async fn invoke(
        &self,
        ctx: &ExtensionContext,
        payload: &Value,
        state: &mut Value,
        browse: bool,
    ) -> CoreResult {
        let id = text(payload, "actionId");
        let prefs = &payload["preferences"];
        if id == "collection" && browse {
            let value = text(&payload["formValues"], "value");
            let icons = if value.is_empty() {
                Vec::new()
            } else {
                let item = state["sets"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|item| item["id"] == value)
                    .ok_or("Unknown Iconify collection.")?;
                self.collection_icons(value, text(item, "name")).await?
            };
            state["icons"] = json!(icons);
            state["collection"] = json!(value);
            state["query"] = json!("");
            state["page"] = json!(0);
            return Ok(self.render(state, prefs, browse));
        }
        let (key, op) = parse_item_action(state, id)?;
        if key == "page" {
            let page = state["page"].as_u64().unwrap_or_default();
            let count = state["icons"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|data| {
                    !browse || text(data, "id").contains(&text(state, "query").to_ascii_lowercase())
                })
                .count();
            state["page"] = json!(match op {
                "next" if (page as usize + 1) * PAGE < count => page + 1,
                "previous" if page > 0 => page - 1,
                _ => return Err("No more icon results.".into()),
            });
            return Ok(self.render(state, prefs, browse));
        }
        let (set, id) = key.split_once(':').ok_or("Unknown icon.")?;
        let icon = state["icons"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|row| row["set"] == set && row["id"] == id)
            .ok_or("Unknown icon.")?;
        if op == "copyURL" {
            return effect(sdk::copy(ctx, &format!("{API}/{set}/{id}.svg")).await?);
        }
        if matches!(op, "copyName" | "pasteName") {
            return clipboard_text(
                ctx,
                &formatted_name(set, id, text(prefs, "iconNameFormat")),
                op == "pasteName",
            )
            .await;
        }
        let markup = svg(icon, prefs)
            .ok_or("This icon has SVG features that Tezbar cannot export safely.")?;
        match op {
            "copy" | "paste" => clipboard_text(ctx, &markup, op == "paste").await,
            "copyDataURI" => effect(sdk::copy(ctx, &data_uri(&markup)).await?),
            "copyFile" | "pasteFile" => {
                let dest = ctx
                    .paths
                    .data_dir
                    .join("svg")
                    .join(set)
                    .join(format!("{id}.svg"));
                atomic_write(&dest, markup.as_bytes(), true)?;
                effect(
                    ctx.host("host.clipboard.writeFiles", json!({"paths":[dest]}))
                        .await?,
                )?;
                if op == "pasteFile" {
                    effect(ctx.host("host.clipboard.paste", json!({})).await?)
                } else {
                    Ok(sdk::unchanged())
                }
            }
            _ => Err("Unknown Iconify action.".into()),
        }
    }
}

async fn clipboard_text(ctx: &ExtensionContext, value: &str, paste: bool) -> CoreResult {
    if paste {
        effect(
            ctx.host("host.clipboard.pasteText", json!({"text":value}))
                .await?,
        )
    } else {
        effect(sdk::copy(ctx, value).await?)
    }
}

impl Extension for Iconify {
    fn id(&self) -> &'static str {
        "com.tezbar.native.iconify"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        &["search-icons", "view-icons"]
    }
    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        method: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let browse = command == "view-icons";
            let work = async {
                match method {
                    "extension:run-command" => {
                        let query = query(payload)?;
                        let (sets, icons) = if browse {
                            (self.collections().await?, Vec::new())
                        } else {
                            (json!([]), self.search(query).await?)
                        };
                        *state = json!({"generation":generation(state),"query":query,"page":0,"icons":icons,"sets":sets});
                    }
                    "extension:search-text-changed" => {
                        let query = query(payload)?;
                        if !browse {
                            state["icons"] = json!(self.search(query).await?);
                        }
                        state["query"] = json!(query);
                        state["page"] = json!(0);
                    }
                    "extension:invoke-action" => {
                        return self.invoke(ctx, payload, state, browse).await
                    }
                    "extension:refresh-session" | "extension:dispose-session" => {
                        return Ok(sdk::unchanged())
                    }
                    _ => return Err("Unknown Iconify operation.".into()),
                }
                Ok(self.render(state, &payload["preferences"], browse))
            };
            tokio::time::timeout(Duration::from_secs(22), work)
                .await
                .map_err(|_| "Iconify request timed out.")?
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(Iconify(Network::new()?)).await
}
