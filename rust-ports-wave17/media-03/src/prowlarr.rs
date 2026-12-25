//! Searching the indexers of the user's own Prowlarr server and handing results to its download
//! client.
use crate::kit::{self, array, show, text, After, App, Fault, View, ASIDE};
use serde_json::{json, Value};
use std::{sync::Mutex, time::{Duration, Instant}};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const STORE: &str = "search-form";
const NAME: &str = "Prowlarr";
const SORTS: [(&str, &str); 4] = [("SeedsDesc", "Most seeds"), ("SeedsAsc", "Least seeds"), ("SizeDesc", "Biggest first"), ("SizeAsc", "Smallest first")];
/// Indexers and categories change rarely.
const FRESH: Duration = Duration::from_secs(300);
/// Rows of one view; the setting can ask for more, which come in steps.
const STEP: usize = 100;

struct Prowlarr {
    payload: Value,
}

/// Indexers and categories of one server, `[{"id", "name"}]` each.
static CHOICES: Mutex<Option<(String, Instant, Value)>> = Mutex::new(None);

/// Names for a tag field, which shows what it holds. Equal names get their number.
fn named(entries: impl Iterator<Item = (i64, String)>) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    for (id, name) in entries {
        let name = if name.is_empty() || out.iter().any(|known| known["name"] == name) { format!("{name} #{id}").trim().to_owned() } else { name };
        out.push(json!({"id": id, "name": name}));
    }
    out
}

fn indexers(answer: &Value) -> Vec<Value> {
    named(array(answer).iter().filter(|indexer| indexer["enable"] == true).filter_map(|indexer| Some((indexer["id"].as_i64()?, show(&indexer["name"])))))
}

fn categories(answer: &Value) -> Vec<Value> {
    let all = array(answer).iter().flat_map(|category| std::iter::once(category).chain(array(&category["subCategories"])));
    named(all.filter_map(|category| Some((category["id"].as_i64()?, show(&category["name"])))))
}

/// The numbers of the chosen names.
fn ids(choices: &Value, names: &[String]) -> Vec<i64> {
    array(choices).iter().filter(|choice| names.iter().any(|name| choice["name"] == *name)).filter_map(|choice| choice["id"].as_i64()).collect()
}

fn sorted(mut results: Vec<Value>, sort: &str) -> Vec<Value> {
    let name = if sort.starts_with("Size") { "size" } else { "seeders" };
    let of = |result: &Value| result[name].as_i64().unwrap_or(0);
    if sort.ends_with("Asc") {
        results.sort_by_key(of);
    } else {
        results.sort_by_key(|result| std::cmp::Reverse(of(result)));
    }
    results
}

fn slim(result: &Value) -> Value {
    json!({
        "guid": ui::bounded(text(result, "guid"), 4000), "indexerId": result["indexerId"].as_i64(), "title": show(&result["title"]),
        "indexer": show(&result["indexer"]), "size": result["size"].as_i64(), "seeders": result["seeders"].as_i64(), "leechers": result["leechers"].as_i64(),
        "categories": array(&result["categories"]).iter().map(|c| show(&c["name"])).filter(|c| !c.is_empty()).collect::<Vec<_>>(),
        "info": text(result, "infoUrl"), "magnet": ui::bounded(text(result, "magnetUrl"), 8000), "download": ui::bounded(text(result, "downloadUrl"), 8000),
    })
}

impl Prowlarr {
    /// The address of the server without a slash at its end, and its key.
    fn server(&self) -> Result<(String, String), Fault> {
        let value = |name: &str| kit::preference(&self.payload, name);
        let key = kit::key_from(&self.payload, "apiKey").ok_or_else(|| Fault::setup("API Key Needed", "Enter the API key of your Prowlarr server in the extension settings. Prowlarr shows it under Settings, General."))?;
        let protocol = if value("protocol") == "https" { "https" } else { "http" };
        // A host may have been pasted as a whole address.
        let host = value("host");
        let host = host.split_once("://").map_or(host.as_str(), |(_, rest)| rest).trim_end_matches('/');
        let port = value("port");
        let base = value("urlBase");
        let base = base.trim_matches('/');
        let mut address = format!("{protocol}://{host}");
        if !port.is_empty() {
            address.push_str(&format!(":{port}"));
        }
        if !base.is_empty() {
            address.push_str(&format!("/{base}"));
        }
        let valid = !host.is_empty() && !host.contains(['/', '?', '#', '@', ' ']) && port.chars().all(|c| c.is_ascii_digit()) && url::Url::parse(&address).is_ok();
        if !valid {
            return Err(Fault::setup("Server Address Needed", "Check the host, port and URL base of your Prowlarr server in the extension settings."));
        }
        Ok((address, key))
    }

    async fn fetch(&self, path: &str, timeout: u64) -> Result<Value, Fault> {
        let (server, key) = self.server()?;
        let url = format!("{server}{path}");
        let request = || Request::get(&url).allow_http().header("X-Api-Key", key.clone()).timeout(timeout).limit(32 * 1024 * 1024);
        let reply = kit::read(request).await.map_err(|error| Fault { setup: true, ..Fault::titled("Prowlarr Not Reached", format!("{error} Check that the server runs and its address in the extension settings.")) })?;
        if (300..400).contains(&reply.status) {
            return Err(Fault::setup("Wrong Address", "The server sent the request to another address. Check the connection type and URL base in the extension settings."));
        }
        kit::judge(reply, NAME)
    }

    async fn choices(&self, fresh: bool) -> Result<Value, Fault> {
        let (server, key) = self.server()?;
        let of = format!("{server} {key}");
        if let (false, Ok(kept)) = (fresh, CHOICES.lock()) {
            if let Some((_, _, choices)) = kept.as_ref().filter(|(known, at, _)| *known == of && at.elapsed() < FRESH) {
                return Ok(choices.clone());
            }
        }
        let (first, second) = tokio::join!(self.fetch("/api/v1/indexer", 15), self.fetch("/api/v1/indexer/categories", 15));
        let choices = json!({"indexers": indexers(&first?), "categories": categories(&second?)});
        if let Ok(mut kept) = CHOICES.lock() {
            *kept = Some((of, Instant::now(), choices.clone()));
        }
        Ok(choices)
    }

    async fn results(&self, screen: &mut Value) -> Result<(), Fault> {
        let mut path = format!("/api/v1/search?query={}", sdk::encode_component(text(screen, "text")));
        for name in ["indexerIds", "categories"] {
            for id in array(&screen[name]).iter().filter_map(Value::as_i64) {
                path.push_str(&format!("&{name}={id}"));
            }
        }
        let answer = self.fetch(&path, 100).await?;
        let Some(results) = answer.as_array() else {
            return Err(Fault::titled("Unexpected Answer", "Prowlarr sent an answer that could not be read."));
        };
        let most = kit::preference(&self.payload, "maxSearchResultsCount").parse::<usize>().unwrap_or(100);
        let mut rows = sorted(results.iter().map(slim).collect(), text(screen, "sort"));
        rows.truncate(most);
        screen["shown"] = json!(STEP);
        kit::shelve(screen, rows);
        Ok(())
    }

    fn form(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let kept = &screen["kept"];
        let choices = |name: &str| -> Value { array(&screen["choices"][name]).iter().map(|choice| json!([choice["name"], choice["name"]])).collect() };
        // Names that no longer exist are left out.
        let before = |name: &str, allowed: &str| -> Value {
            let known = array(&screen["choices"][name]);
            let keep = self.payload["preferences"][allowed] == true;
            array(&kept[name]).iter().filter(|name| keep && known.iter().any(|choice| choice["name"] == **name)).cloned().collect()
        };
        let all = if self.payload["preferences"]["keepIndexerSelection"] == true { kept["all"] == true } else { false };
        let sort = SORTS.iter().map(|(value, _)| *value).find(|value| kept["sort"] == *value).unwrap_or("SeedsDesc");
        let sorts: Vec<Value> = SORTS.iter().map(|(value, title)| json!([value, title])).collect();
        let fields = vec![
            kit::field("TextField", "search", "Search", screen, json!(""), json!({"placeholder": "Linux Mint", "required": true, "autoFocus": true})),
            kit::field("Dropdown", "sort", "Sort", screen, json!(sort), json!({"options": sorts})),
            kit::field("Checkbox", "allIndexers", "Indexers", screen, json!(all), json!({"label": "All Indexers"})),
            kit::field("TagPicker", "indexerIds", "Only These", screen, before("indexers", "keepIndexerSelection"), json!({"options": choices("indexers")})),
            kit::field("TagPicker", "categoryIds", "Categories", screen, before("categories", "keepCategorySelection"), json!({"options": choices("categories")})),
            kit::describe("", "Without a choice every indexer and category is searched."),
        ];
        let actions = vec![view.submit("Search", "search", Value::Null), kit::refresh(view)];
        ("Search Torrent".into(), kit::form(fields, actions))
    }

    fn list(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let results = kit::shelved(screen);
        let details = screen["details"] == true;
        let shown = screen["shown"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(STEP);
        let count = |value: &Value| value.as_i64().map_or("?".into(), kit::thousands);
        let mut rows = vec![];
        for (index, result) in results.iter().take(shown).enumerate() {
            let peers = format!("{} / {}", count(&result["seeders"]), count(&result["leechers"]));
            let size = result["size"].as_i64().filter(|size| *size > 0).map(|size| kit::bytes(&json!(size))).unwrap_or_default();
            let names: Vec<String> = array(&result["categories"]).iter().map(show).collect();
            let note = [text(result, "indexer"), &size, &peers.replace(' ', ""), names.first().map_or("", String::as_str)].join(" | ");
            let mut actions = vec![
                view.action("Add to Download Client", "add", json!({"guid": result["guid"], "indexerId": result["indexerId"], "title": result["title"]})),
                view.action("Toggle Details", "details", Value::Null),
            ];
            for (title, name) in [("Copy Magnet URL", "magnet"), ("Copy Download URL", "download")] {
                if !text(result, name).is_empty() {
                    actions.push(view.action(title, "take", json!({"index": index, "name": name})));
                }
            }
            let mut row = kit::row(&format!("r{index}"), text(result, "title"), "", "", &[if details { "" } else { &note }], actions);
            if details {
                let panel = vec![
                    kit::label(ASIDE, "Title", text(result, "title")),
                    kit::link(ASIDE, "Info URL", "Link", text(result, "info")),
                    kit::label(ASIDE, "Indexer", text(result, "indexer")),
                    kit::label(ASIDE, "Size", &size),
                    kit::label(ASIDE, "Seeders / Leechers", &peers),
                    kit::tags(ASIDE, "Categories", &names),
                ];
                kit::aside(&mut row, "", panel);
            }
            rows.push(row);
        }
        let more = results.len() > shown;
        if rows.is_empty() {
            let again = kit::refresh(view);
            rows.push(ui::empty("List.EmptyView", "No Results", "No indexer found anything. Go back to try other words or categories.", &[again]));
        }
        let props = json!({"isShowingDetail": details && !results.is_empty(), "searchBarPlaceholder": "Filter the results", "pagination": {"hasMore": more}});
        (format!("Results for {}", text(screen, "text")), ui::node("List", props, rows))
    }
}

impl App for Prowlarr {
    fn home(&self) -> Value {
        json!({"kind": "form"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "results" {
            return self.results(screen).await;
        }
        let fresh = screen["choices"].is_object() || screen["fault"].is_object();
        screen["choices"] = self.choices(fresh).await?;
        screen["kept"] = sdk::read_store(ctx, STORE).await?;
        Ok(())
    }

    async fn more(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        screen["shown"] = json!(screen["shown"].as_u64().unwrap_or(0).saturating_add(STEP as u64));
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "results" { self.list(screen, view) } else { self.form(screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "search" => {
                kit::typed(screen, payload);
                let values = &payload["formValues"];
                let words = ui::clean_line(text(values, "search"), 500);
                if words.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("search", "Enter what to search for".into())]));
                }
                let all = values["allIndexers"] == true;
                let (chosen, wanted) = (kit::chosen(payload, "indexerIds"), kit::chosen(payload, "categoryIds"));
                let indexers = if all { vec![] } else { ids(&screen["choices"]["indexers"], &chosen) };
                let categories = ids(&screen["choices"]["categories"], &wanted);
                let sort = SORTS.iter().map(|(value, _)| *value).find(|value| values["sort"] == *value).unwrap_or("SeedsDesc");
                let form = json!({"sort": sort, "all": all, "indexers": chosen, "categories": wanted});
                kit::change(ctx, STORE, move |saved| {
                    *saved = form;
                    Ok(())
                })
                .await?;
                Ok(After::Push(json!({"kind": "results", "text": words, "sort": sort, "indexerIds": indexers, "categories": categories})))
            }
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                Ok(After::Redraw)
            }
            // The addresses can hold the key of the server, so they are copied but never shown.
            "take" => {
                let results = kit::shelved(screen);
                let index = data["index"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(usize::MAX);
                let address = results.get(index).map(|result| text(result, text(&data, "name"))).unwrap_or_default();
                if address.is_empty() {
                    return Ok(After::Redraw);
                }
                ui::checked(sdk::copy(ctx, address).await?, "Tezbar could not write to the clipboard")?;
                Ok(After::Said("Copied the Address".into(), String::new()))
            }
            "add" => {
                let (server, key) = self.server()?;
                let body = json!({"guid": data["guid"], "indexerId": data["indexerId"]});
                let request = Request::post(format!("{server}/api/v1/search"), body).allow_http().header("X-Api-Key", key).timeout(60);
                let reply = request.send().await.map_err(|error| Fault::titled("Not Confirmed", format!("{error} Look into your download client before you try again.")))?;
                if !reply.ok() {
                    // Prowlarr says why in `message`, for example that no download client is set up.
                    let why = reply.json().map(|answer| ui::clean_line(text(&answer, "message"), 300)).unwrap_or_default();
                    let fault = kit::refused(reply.status, NAME);
                    return Err(if why.is_empty() || reply.status == 401 { fault } else { Fault::titled("Not Added", why.replace(&kit::preference(&self.payload, "apiKey"), "…")) });
                }
                Ok(After::Said("Added to the Download Client".into(), text(&data, "title").to_owned()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Prowlarr { payload: payload.clone() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_is_put_together_from_the_settings() {
        let of = |values: Value| {
            let mut all = json!({"host": "localhost", "port": "9696", "protocol": "http", "urlBase": "", "apiKey": "k"});
            for (name, value) in values.as_object().unwrap() {
                all[name] = value.clone();
            }
            Prowlarr { payload: json!({"preferences": all}) }.server().map(|(address, _)| address)
        };
        assert_eq!(of(json!({})).unwrap(), "http://localhost:9696");
        assert_eq!(of(json!({"host": "http://nas.local/", "protocol": "https", "port": "", "urlBase": "/prowlarr/"})).unwrap(), "https://nas.local/prowlarr");
        for bad in [json!({"host": ""}), json!({"host": "a/b"}), json!({"port": "x"}), json!({"apiKey": ""})] {
            assert!(of(bad).unwrap_err().setup);
        }
    }

    #[test]
    fn choices_have_their_own_names() {
        let found = indexers(&json!([{"id": 1, "name": "A", "enable": true}, {"id": 2, "name": "A", "enable": true}, {"id": 3, "name": "B"}, 5]));
        assert_eq!(found, [json!({"id": 1, "name": "A"}), json!({"id": 2, "name": "A #2"})]);
        let found = json!(categories(&json!([{"id": 2000, "name": "Movies", "subCategories": [{"id": 2010, "name": "Movies/HD"}]}])));
        assert_eq!(ids(&found, &["Movies/HD".into(), "gone".into()]), [2010]);
    }

    #[test]
    fn results_are_sorted_by_the_chosen_number() {
        let results = vec![json!({"seeders": 1, "size": 9}), json!({"size": 5}), json!({"seeders": 7, "size": 7})];
        let sizes = |sort: &str| sorted(results.clone(), sort).iter().map(|r| r["size"].as_i64().unwrap()).collect::<Vec<_>>();
        assert_eq!((sizes("SeedsDesc"), sizes("SeedsAsc")), (vec![7, 9, 5], vec![5, 9, 7]));
        assert_eq!((sizes("SizeDesc"), sizes("SizeAsc")), (vec![9, 7, 5], vec![5, 7, 9]));
    }
}
