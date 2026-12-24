//! Zipcodebase: postal codes, their places and the distances between them.
use crate::shared::{self, list, pairs, plain, Panel, Problem, ACT, MORE, PAGE, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://app.zipcodebase.com/api/v1/";

/// One question to the service.
struct Ask {
    path: &'static str,
    query: Vec<(&'static str, String)>,
    /// What was asked, for the heading of the list.
    about: String,
}

/// One line of the answer.
struct Row {
    title: String,
    note: String,
    copy: (&'static str, String),
    facts: Vec<(String, String)>,
}

fn unit(payload: &Value) -> &'static str {
    if payload["preferences"]["default_unit"] == "miles" { "miles" } else { "km" }
}

/// Codes separated by commas, without the spaces around the commas.
fn codes(raw: &str) -> String {
    raw.split(',').map(str::trim).filter(|code| !code.is_empty()).collect::<Vec<_>>().join(",")
}

fn length(raw: &str, name: &str) -> Result<String, Problem> {
    let number = raw.replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0);
    number.map(|n| n.to_string()).ok_or_else(|| format!("The {name} must be a number greater than zero.").into())
}

fn limit(payload: &Value) -> Result<String, Problem> {
    match ui::text(&payload["preferences"], "default_limit").trim() {
        "" => Ok("10".into()),
        text => match text.parse::<u32>() {
            Ok(limit) if limit > 0 => Ok(limit.to_string()),
            _ => Err(Problem::key("Default Limit in the extension settings must be a whole number greater than zero.")),
        },
    }
}

fn ask(command: &str, payload: &Value) -> Result<Ask, Problem> {
    let given = |name: &str| shared::argument(payload, name);
    let unit = unit(payload);
    let country = ("country", given("country"));
    let (path, mut query) = match command {
        "get-postal-code-location-information" => ("search", vec![("codes", codes(&given("codes"))), country]),
        "get-postal-code-distance" => {
            ("distance", vec![("code", given("code")), ("compare", codes(&given("compare"))), country, ("unit", unit.into())])
        }
        "get-postal-codes-within-radius" => {
            let radius = length(&given("radius"), "radius")?;
            ("radius", vec![("code", given("code")), ("radius", radius), country, ("unit", unit.into())])
        }
        "get-postal-codes-within-distance" => {
            let distance = length(&given("distance"), "distance")?;
            ("match", vec![("codes", codes(&given("codes"))), ("distance", distance), country, ("unit", unit.into())])
        }
        "get-postal-codes-by-city" => {
            ("code/city", vec![("city", given("city")), country, ("state_name", given("state_name")), ("limit", limit(payload)?)])
        }
        "get-postal-codes-by-state" => ("code/state", vec![("state_name", given("state_name")), country, ("limit", limit(payload)?)]),
        "get-states-by-country" => ("country/province", vec![country]),
        _ => return Err("Unknown command".into()),
    };
    query.retain(|(_, value)| !value.is_empty());
    let about = query.iter().filter(|(name, _)| *name != "limit").map(|(name, value)| format!("{}: {value}", name.replace('_', " ")));
    let about = about.collect::<Vec<_>>().join(" | ");
    Ok(Ask { path, query, about })
}

async fn fetch(payload: &Value, path: &str, query: &[(&str, String)]) -> Result<Value, Problem> {
    let key = shared::secret(payload, "api_key", "Zipcodebase", "app.zipcodebase.com")?;
    let mut all = vec![("apikey", key)];
    all.extend(query.iter().map(|(name, value)| (*name, value.as_str())));
    let reply = web::Request::get(shared::address(&format!("{API}{path}"), &all)).timeout(20).send().await?;
    let answer = shared::answer(reply, key)?;
    // Some endpoints report a problem inside an answer that is otherwise good.
    match shared::said(&answer["results"], key).or_else(|| shared::said(&answer, key)) {
        Some(said) => Err(format!("The service says: {said}").into()),
        None => Ok(answer),
    }
}

fn facts(item: &Value) -> Vec<(String, String)> {
    pairs(item).map(|(key, value)| (shared::capital(&key.replace('_', " ")), plain(value))).collect()
}

fn rows(command: &str, answer: &Value, payload: &Value) -> Vec<Row> {
    let results = &answer["results"];
    let unit = answer["query"]["unit"].as_str().unwrap_or(unit(payload));
    match command {
        "get-postal-code-location-information" => {
            // One code can exist in several countries, and more than once in one of them.
            let places = pairs(results).flat_map(|(code, places)| list(places).iter().map(move |place| (code, place)));
            places
                .map(|(code, place)| Row {
                    title: code.clone(),
                    note: [plain(&place["city"]), plain(&place["country_code"])].iter().filter(|t| !t.is_empty()).cloned().collect::<Vec<_>>().join(", "),
                    copy: ("Copy as JSON", place.to_string()),
                    facts: facts(place),
                })
                .collect()
        }
        "get-postal-code-distance" => {
            let from = shared::argument(payload, "code");
            let row = |(to, distance): (&String, &Value)| {
                let distance = format!("{} {unit}", plain(distance));
                Row { title: format!("{from} - {to}"), note: distance.clone(), copy: ("Copy Distance", distance), facts: vec![] }
            };
            pairs(results).map(row).collect()
        }
        "get-postal-codes-within-radius" => {
            let row = |item: &Value| Row {
                title: plain(&item["code"]),
                note: format!("{} {unit}", plain(&item["distance"])),
                copy: ("Copy as JSON", item.to_string()),
                facts: facts(item),
            };
            list(results).iter().map(row).collect()
        }
        "get-postal-codes-within-distance" => {
            let row = |item: &Value| Row {
                title: format!("{} - {}", plain(&item["code_1"]), plain(&item["code_2"])),
                note: format!("{} {unit}", plain(&item["distance"])),
                copy: ("Copy as JSON", item.to_string()),
                facts: vec![],
            };
            list(results).iter().map(row).collect()
        }
        _ => {
            let texts = list(results).iter().map(plain).filter(|text| !text.is_empty());
            texts.map(|text| Row { title: text.clone(), note: String::new(), copy: ("Copy to Clipboard", text), facts: vec![] }).collect()
        }
    }
}

fn show(state: &mut Value, command: &str, payload: &Value) -> Value {
    let title = match command {
        "get-postal-code-location-information" => "Postal Code Locations",
        "get-postal-code-distance" => "Postal Code Distance",
        "get-postal-codes-within-radius" => "Postal Codes Within Radius",
        "get-postal-codes-within-distance" => "Postal Codes Within Distance",
        "get-postal-codes-by-city" => "Postal Codes by City",
        "get-postal-codes-by-state" => "Postal Codes by State",
        _ => "States by Country",
    };
    let answer = &state["result"]["data"];
    if !answer.is_object() {
        return shared::failure(state, title, "Could not ask Zipcodebase");
    }
    let query = ui::text(state, "query").to_owned();
    let limit = state["limit"].as_u64().map_or(PAGE, |n| n as usize);
    let about = ui::text(&state["result"], "about").to_owned();
    let all = rows(command, answer, payload);
    // The names alone are what one pastes into a list; anything richer stays JSON.
    let everything = match all.first().is_some_and(|row| row.note.is_empty()) {
        true => all.iter().map(|row| row.title.as_str()).collect::<Vec<_>>().join(","),
        false => answer["results"].to_string(),
    };
    let wanted = query.to_lowercase();
    let hit = |row: &&Row| row.title.to_lowercase().contains(&wanted) || row.note.to_lowercase().contains(&wanted);
    let found: Vec<&Row> = all.iter().filter(hit).collect();
    let detailed = found.iter().any(|row| !row.facts.is_empty());
    let mut view = ui::View::default();
    let mut children = vec![];
    for (index, row) in found.iter().take(limit).enumerate() {
        let actions = vec![
            view.action(row.copy.0, "copy", row.copy.1.as_str()),
            view.action("Copy All", "copy-all", Value::Null),
            view.action("Refresh", "refresh", Value::Null),
        ];
        let mut item = ui::list_item(&index.to_string(), &row.title, "", Some(&row.note), actions);
        if detailed {
            let mut panel = Panel::side();
            for (title, text) in &row.facts {
                panel.known(title, text);
            }
            item["children"] = json!([panel.beside("")]);
        }
        children.push(item);
    }
    let child = if children.is_empty() {
        let refresh = [view.action("Refresh", "refresh", Value::Null)];
        ui::empty("List.EmptyView", "No results", &about, &refresh)
    } else {
        ui::section(&format!("{about} ({})", found.len()), children)
    };
    let more = found.len() > limit;
    let mut root = shared::search_list(&query, "Filter the results", vec![child]);
    root["props"]["isShowingDetail"] = json!(detailed);
    root["props"]["pagination"] = json!({"hasMore": more});
    state["everything"] = json!(everything);
    shared::finish(view, state, title, root)
}

async fn load(command: &str, payload: &Value) -> Result<(Value, String), Problem> {
    let ask = ask(command, payload)?;
    Ok((fetch(payload, ask.path, &ask.query).await?, ask.about))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "get-remaining-requests" {
        if op != RUN {
            return Ok(sdk::unchanged());
        }
        let left = fetch(payload, "status", &[]).await.map(|status| plain(&status["remaining_requests"])).map_err(|problem| problem.text)?;
        return match left.as_str() {
            "" => Err("Zipcodebase did not say how many requests remain".into()),
            left => Ok(sdk::no_view(&format!("Remaining requests: {left}"))),
        };
    }
    let (verb, data) = match op {
        RUN => ("refresh".to_owned(), Value::Null),
        SEARCH => {
            state["query"] = json!(shared::term(ui::text(payload, "searchText")));
            state["limit"] = json!(PAGE);
            Default::default()
        }
        MORE => {
            state["limit"] = json!(state["limit"].as_u64().unwrap_or(0) + PAGE as u64);
            Default::default()
        }
        ACT => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    if let Some(reply) = shared::common(ctx, &verb, &data).await {
        return reply;
    }
    match verb.as_str() {
        "copy-all" => return ui::copy_text(ctx, ui::text(state, "everything"), "Copied all results").await,
        "refresh" => {
            let result = match load(command, payload).await {
                Ok((answer, about)) => json!({"data": answer, "about": about}),
                Err(problem) => shared::outcome(Err(problem)),
            };
            *state = json!({"result": result, "limit": PAGE});
        }
        _ => {}
    }
    Ok(show(state, command, payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_are_checked_before_they_are_sent() {
        let payload = |arguments: Value| json!({"argumentValues": arguments, "preferences": {"default_unit": "miles", "default_limit": "x"}});
        let asked = ask("get-postal-codes-within-radius", &payload(json!({"code": "SW1A 1AA", "radius": "2,5", "country": "GB"}))).unwrap_or_else(|p| panic!("{}", p.text));
        assert_eq!(asked.query, [("code", "SW1A 1AA".into()), ("radius", "2.5".into()), ("country", "GB".into()), ("unit", "miles".into())]);
        assert_eq!(asked.about, "code: SW1A 1AA | radius: 2.5 | country: GB | unit: miles");
        for bad in ["", "0", "-1", "много", "1e999", "NaN"] {
            assert!(ask("get-postal-codes-within-distance", &payload(json!({"distance": bad}))).is_err(), "{bad}");
        }
        assert!(ask("get-postal-codes-by-city", &payload(json!({"city": "Oslo"}))).is_err_and(|problem| problem.key));
        assert_eq!(codes(" 1 , ,2,"), "1,2");
    }

    #[test]
    fn answers_become_rows() {
        let payload = json!({"argumentValues": {"code": "10005"}});
        let line = |command: &str, answer: Value| rows(command, &answer, &payload).iter().map(|row| format!("{}|{}|{}", row.title, row.note, row.copy.1)).collect::<Vec<_>>();
        assert_eq!(line("get-postal-code-distance", json!({"query": {"unit": "km"}, "results": {"10006": 0.4}})), ["10005 - 10006|0.4 km|0.4 km"]);
        assert_eq!(line("get-states-by-country", json!({"results": ["Oslo", 5, null, " "]})), ["Oslo||Oslo", "5||5"]);
        let places = json!({"results": {"1": [{"city": "A", "country_code": "X", "state": null}, {"city": "", "country_code": "Y"}], "2": null}});
        let found = rows("get-postal-code-location-information", &places, &payload);
        assert_eq!(found.iter().map(|row| row.note.as_str()).collect::<Vec<_>>(), ["A, X", "Y"]);
        assert!(found[0].facts.contains(&("Country code".into(), "X".into())), "{:?}", found[0].facts);
        for command in ["get-postal-codes-within-radius", "get-postal-codes-within-distance", "get-postal-code-distance"] {
            assert!(rows(command, &json!({"results": []}), &payload).is_empty() && rows(command, &json!(null), &payload).is_empty());
        }
    }
}
