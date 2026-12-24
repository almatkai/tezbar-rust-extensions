//! Parcel Tracker: parcels at Korean and some international couriers.
//!
//! The service of the original (delivery-tracker.kr) no longer exists. This port asks
//! tracker.delivery instead, which covers the same main couriers without an account.
use crate::shared::{self, list, Problem, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://apis.tracker.delivery/carriers";
const STORE: &str = "packages";
const PLACEHOLDER: &str = "Type your tracking number";

async fn get(url: String) -> Result<Value, Problem> {
    // Like the original, the couriers and their messages are in Korean where they have both.
    let reply = web::Request::get(url).header("Accept-Language", "ko").timeout(15).send().await?;
    shared::answer(reply, "")
}

async fn carriers() -> Result<Value, Problem> {
    let answer = get(API.into()).await?;
    let known = list(&answer).iter().filter(|carrier| !ui::text(carrier, "id").is_empty());
    let known: Vec<Value> = known.map(|carrier| json!({"id": carrier["id"], "name": ui::clean_line(ui::text(carrier, "name"), 100)})).collect();
    if known.is_empty() { Err("The service sent no list of couriers".into()) } else { Ok(known.into()) }
}

/// The number without spaces and dashes, when it has eight digits in a row.
fn number(raw: &str) -> Option<String> {
    let number: String = raw.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    let long = number.split(|c: char| !c.is_ascii_digit()).any(|digits| digits.len() >= 8);
    (long && number.len() <= 40 && number.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(number)
}

async fn track(carrier: &str, number: &str) -> Result<Value, Problem> {
    let answer = get(format!("{API}/{}/tracks/{}", sdk::encode_component(carrier), sdk::encode_component(number))).await?;
    if !answer["state"].is_object() && !answer["progresses"].is_array() {
        return Err("The service sent an answer this extension cannot read".into());
    }
    let mut steps: Vec<&Value> = list(&answer["progresses"]).iter().collect();
    steps.sort_by_key(|step| chrono::DateTime::parse_from_rfc3339(ui::text(step, "time")).ok());
    let steps: Vec<Value> = steps
        .iter()
        .take(300)
        .map(|step| {
            json!({
                "time": step["time"],
                "status": ui::clean_line(ui::text(&step["status"], "text"), 100),
                "place": ui::clean_line(ui::text(&step["location"], "name"), 200),
                "text": ui::clean_line(ui::text(step, "description"), 500),
            })
        })
        .collect();
    Ok(json!({
        "item": ui::clean_line(ui::text(&answer, "item"), 200),
        "state": ui::clean_line(ui::text(&answer["state"], "text"), 100),
        "done": answer["state"]["id"] == "delivered",
        "steps": steps,
    }))
}

fn same(package: &Value, wanted: &Value) -> bool {
    package["carrier"] == wanted["carrier"] && package["number"] == wanted["number"]
}

async fn packages(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    let store = sdk::read_store(ctx, STORE).await?;
    Ok(list(&store["packages"]).iter().filter(|package| package["number"].is_string()).cloned().collect())
}

async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), String> {
    let write = move |store: &mut Value| {
        let mut packages = list(&store["packages"]).to_vec();
        edit(&mut packages);
        *store = json!({"packages": packages});
        Ok(())
    };
    sdk::update_store(ctx, STORE, write).await.map(|_| ())
}

/// The package on screen, in the form that is stored.
fn package(state: &Value) -> Value {
    let data = &state["result"]["data"];
    json!({
        "carrier": state["carrier"],
        "carrierName": state["carrierName"],
        "number": state["number"],
        "item": data["item"],
        "done": data["done"] == true,
    })
}

fn circle(done: bool) -> Value {
    if done { json!({"source": "Checkmark", "tintColor": "green"}) } else { json!({"source": "Circle", "tintColor": "blue"}) }
}

fn carrier_list(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    if !state["carriers"]["data"].is_array() {
        let child = shared::failed(&mut view, "Could not load the couriers", &state["carriers"]);
        return shared::finish(view, state, "Track Packages", ui::node("List", json!({}), vec![child]));
    }
    let mut rows = vec![];
    for carrier in list(&state["carriers"]["data"]) {
        let (id, name) = (ui::text(carrier, "id"), ui::text(carrier, "name"));
        let mut row = ui::list_item(id, name, id, None, vec![view.action("Next", "choose", carrier.clone())]);
        row["props"]["icon"] = json!("Circle");
        rows.push(row);
    }
    shared::finish(view, state, "Track Packages", ui::node("List", json!({"searchBarPlaceholder": "Choose a courier"}), rows))
}

fn parcel(state: &mut Value) -> Value {
    let saved = state["saved"] == true;
    let (query, name) = (ui::text(state, "query").to_owned(), ui::text(state, "carrierName").to_owned());
    let mut view = ui::View::default();
    let (data, mut children) = (&state["result"]["data"], vec![]);
    if data.is_object() {
        let done = data["done"] == true;
        let page = format!("https://tracker.delivery/#/{}/{}", sdk::encode_component(ui::text(state, "carrier")), ui::text(state, "number"));
        let mut actions = vec![];
        if !saved {
            actions.push(view.action("Save", "save", Value::Null));
        }
        actions.push(view.action("Refresh", "refresh", Value::Null));
        actions.push(view.action("Open in Browser", "open", page));
        actions.push(view.action("Copy Tracking Number", "copy", ui::text(state, "number")));
        let item = ui::text(data, "item");
        let title = if item.is_empty() { ui::text(state, "number").to_owned() } else { format!("Item: {item}") };
        let mut row = ui::list_item("parcel", &title, ui::text(data, "state"), Some(&name), actions.clone());
        row["props"]["icon"] = circle(done);
        children.push(ui::section(if done { "Delivery completed" } else { "Delivery not completed" }, vec![row]));
        let steps = list(&data["steps"]).iter().enumerate().map(|(index, step)| {
            let status = ui::text(step, "status");
            let title = if status.is_empty() { "-" } else { status };
            let text = [ui::text(step, "text"), ui::text(step, "place")].into_iter().find(|text| !text.is_empty() && *text != status);
            let mut row = ui::list_item(&format!("step-{index}"), title, text.unwrap_or_default(), None, actions.clone());
            row["props"]["icon"] = json!("Circle");
            shared::notes(&mut row, [shared::local(ui::text(step, "time"))]);
            row
        });
        let steps: Vec<Value> = steps.collect();
        if !steps.is_empty() {
            children.push(ui::section("Delivery history", steps));
        }
    } else if state["result"]["error"].is_string() {
        children.push(shared::failed(&mut view, "Couldn't find your parcel", &state["result"]));
    } else {
        let (title, text) = match query.is_empty() {
            true => ("Type your tracking number to start", ""),
            false => ("This number is too short", "A tracking number has at least 8 digits."),
        };
        children.push(ui::empty("List.EmptyView", title, text, &[]));
    }
    let back = view.callback("back", Value::Null);
    let mut root = match saved {
        true => ui::node("List", json!({"searchBarPlaceholder": "Filter"}), children),
        false => shared::search_list(&query, PLACEHOLDER, children),
    };
    root["props"]["backActionId"] = json!(back);
    shared::finish(view, state, &format!("Track {name} Package"), root)
}

async fn package_list(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let packages = packages(ctx).await?;
    *state = json!({});
    let mut view = ui::View::default();
    let mut children = vec![];
    for (title, done) in [("Delivery not completed", false), ("Delivery completed", true)] {
        let mut rows = vec![];
        for package in packages.iter().filter(|package| (package["done"] == true) == done) {
            let (number, item) = (ui::text(package, "number"), ui::text(package, "item"));
            let actions = vec![view.action("Tracking", "track", package.clone()), view.action("Remove Item", "remove", package.clone())];
            let id = format!("{}-{number}", ui::text(package, "carrier"));
            let (title, subtitle) = if item.is_empty() { (number, "") } else { (item, number) };
            let mut row = ui::list_item(&id, title, subtitle, Some(ui::text(package, "carrierName")), actions);
            row["props"]["icon"] = circle(done);
            rows.push(row);
        }
        if !rows.is_empty() {
            children.push(ui::section(title, rows));
        }
    }
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No saved packages", "Track a package with Track Packages and choose Save.", &[]));
    }
    Ok(shared::finish(view, state, "Manage Packages", ui::node("List", json!({"searchBarPlaceholder": "Filter packages"}), children)))
}

/// Loads the parcel on screen. The state of a saved one is updated in the list.
async fn load(ctx: &ExtensionContext, state: &mut Value) {
    let result = track(ui::text(state, "carrier"), ui::text(state, "number")).await;
    state["result"] = shared::outcome(result);
    if state["saved"] == true && state["result"]["data"].is_object() {
        let new = package(state);
        let edit = move |packages: &mut Vec<Value>| {
            // It may have been removed in another window; then it stays removed.
            if let Some(old) = packages.iter_mut().find(|old| same(old, &new)) {
                *old = new;
            }
        };
        let _ = change(ctx, edit).await;
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let manage = command == "myPackages";
    let (verb, data) = match op {
        RUN if manage => return package_list(ctx, state).await,
        RUN => {
            *state = json!({"carriers": shared::outcome(carriers().await)});
            return Ok(carrier_list(state));
        }
        SEARCH if state["carrier"].is_string() && state["saved"] != true => {
            let query = shared::term(ui::text(payload, "searchText"));
            let number = number(&query);
            state["query"] = json!(query);
            state["number"] = json!(number);
            state["result"] = Value::Null;
            if number.is_some() {
                shared::pause().await;
                load(ctx, state).await;
            }
            return Ok(parcel(state));
        }
        ACT => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    if let Some(reply) = shared::common(ctx, &verb, &data).await {
        return reply;
    }
    match verb.as_str() {
        "choose" => {
            *state = json!({"carriers": state["carriers"], "carrier": data["id"], "carrierName": data["name"]});
        }
        "track" => {
            *state = json!({"saved": true, "carrier": data["carrier"], "carrierName": data["carrierName"], "number": data["number"]});
            load(ctx, state).await;
        }
        "back" if manage => return package_list(ctx, state).await,
        "back" => *state = json!({"carriers": state["carriers"]}),
        "refresh" if state["carrier"].is_string() => load(ctx, state).await,
        "refresh" => state["carriers"] = shared::outcome(carriers().await),
        "save" if state["result"]["data"].is_object() => {
            let new = package(state);
            let edit = move |packages: &mut Vec<Value>| match packages.iter_mut().find(|old| same(old, &new)) {
                Some(old) => *old = new,
                None => packages.push(new),
            };
            change(ctx, edit).await?;
            return Ok(shared::notify(parcel(state), "Saved", true));
        }
        "remove" => {
            let name = [ui::text(&data, "item"), ui::text(&data, "number")].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
            if !shared::confirm(ctx, &format!("Remove \"{name}\" from your packages?"), "Remove").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, move |packages| packages.retain(|package| !same(package, &data))).await?;
            return Ok(shared::notify(package_list(ctx, state).await?, "Removed", true));
        }
        _ => {}
    }
    if state["carrier"].is_string() {
        return Ok(parcel(state));
    }
    if manage {
        return package_list(ctx, state).await;
    }
    Ok(carrier_list(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_need_eight_digits() {
        for (raw, wanted) in [("1234-5678-9012", "123456789012"), (" 12345678 ", "12345678"), ("EB123456789KR", "EB123456789KR")] {
            assert_eq!(number(raw).as_deref(), Some(wanted));
        }
        let long = "1".repeat(41);
        for bad in ["", "1234567", "1234567a1234567", "12345678/../x", "택배12345678", "١٢٣٤٥٦٧٨", long.as_str()] {
            assert_eq!(number(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_stored_package_has_its_state() {
        let state = json!({"carrier": "kr.epost", "carrierName": "Korea Post", "number": "1", "result": {"data": {"item": "책", "done": true}}});
        let stored = package(&state);
        assert_eq!((stored["done"] == true, ui::text(&stored, "item")), (true, "책"));
        assert!(same(&stored, &json!({"carrier": "kr.epost", "number": "1"})) && !same(&stored, &json!({"carrier": "kr.cj", "number": "1"})));
    }
}
