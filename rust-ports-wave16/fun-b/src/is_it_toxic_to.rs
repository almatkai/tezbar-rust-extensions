//! Is It Toxic To?: plants from the ASPCA list that are toxic to cats, dogs or horses.
use crate::shared::{self, Step, PANEL};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const FEED: &str = "https://foldaway.github.io/toxic-plant-list-scraper/toxicPlants.json";
const TITLE: &str = "Is It Toxic To?";
const HOUR: Duration = Duration::from_secs(3600);

async fn load(fresh: bool) -> Result<Arc<Value>, String> {
    shared::cached(FEED, if fresh { shared::FRESH } else { HOUR }, async {
        let plants = shared::send("The plant list", web::Request::get(FEED)).await?.json()?;
        if shared::list(&plants).iter().any(|plant| plant["name"].is_string()) {
            Ok(plants)
        } else {
            Err("The plant list has changed and cannot be read".into())
        }
    })
    .await
}

fn animals(plant: &Value) -> Vec<String> {
    let known = |animal: &Value| match animal.as_str()? {
        "cat" => Some("\u{1f431} Cat"),
        "dog" => Some("\u{1f436} Dog"),
        "horse" => Some("\u{1f434} Horse"),
        _ => None,
    };
    shared::list(&plant["toxicTo"]).iter().filter_map(known).map(str::to_owned).collect()
}

fn names(plant: &Value) -> Vec<String> {
    shared::list(&plant["commonNames"]).iter().take(40).map(shared::show).filter(|name| !name.is_empty()).collect()
}

fn facts(plant: &Value) -> Vec<Value> {
    let mut rows = shared::labels(
        PANEL,
        &[
            ("Name", shared::show(&plant["name"])),
            ("Scientific Name", shared::show(&plant["scientificName"])),
            ("Family", shared::show(&plant["family"])),
        ],
    );
    rows.extend(shared::tags(PANEL, "Common Names", &names(plant)));
    rows.extend(shared::tags(PANEL, "Toxic to", &animals(plant)));
    rows.extend(shared::labels(
        PANEL,
        &[
            ("Toxic Principles", shared::show(&plant["toxicPrinciples"])),
            ("Clinical Signs", shared::show(&plant["clinicalSigns"])),
        ],
    ));
    rows.extend(shared::link(PANEL, "Full details", "ASPCA website", ui::text(plant, "link")));
    rows
}

/// Plants that fit the search. A plant whose own name fits comes before one that is only
/// known by that name somewhere.
fn search<'a>(plants: &'a [Value], query: &str) -> Vec<&'a Value> {
    let fits = |plant: &&Value| {
        let all = format!("{} {} {}", shared::show(&plant["name"]), shared::show(&plant["scientificName"]), names(plant).join(" "));
        plant["name"].is_string() && shared::matches(&all, query)
    };
    let mut found: Vec<&Value> = plants.iter().filter(fits).collect();
    found.sort_by_key(|plant| !shared::matches(ui::text(plant, "name"), query));
    found
}

fn draw(state: &mut Value, plants: &[Value]) -> Value {
    let query = ui::text(&shared::top(state), "q").to_owned();
    let mut view = ui::View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let found = search(plants, &query);
    if found.is_empty() {
        let text = "Try its scientific name. This list has only plants known to be toxic, so a missing plant is not proven safe.";
        return shared::notice(state, view, "Can't find your plant?", text, &[refresh]);
    }
    let (shown, pagination) = shared::page(state, found.len());
    let rows = found
        .iter()
        .take(shown)
        .enumerate()
        .map(|(index, plant)| {
            let mut actions = vec![];
            if let Some(link) = web::safe_link(ui::text(plant, "link")) {
                actions.push(view.action("Show Full Details", "open", link));
            }
            actions.push(refresh.clone());
            let row = shared::row(
                &format!("p{index}"),
                &shared::show(&plant["name"]),
                &shared::show(&plant["scientificName"]),
                &[animals(plant).iter().filter_map(|animal| animal.split(' ').next()).collect::<Vec<_>>().join(" ")],
                &actions,
            );
            shared::with_detail(row, "", facts(plant))
        })
        .collect();
    let props = json!({"isShowingDetail": true, "searchBarPlaceholder": "Search for toxic plants",
                       "actionIds": [refresh], "pagination": pagination});
    let root = ui::node("List", props, vec![ui::section(&shared::count(found.len(), "toxic plant"), rows)]);
    shared::finish(state, view, TITLE, root)
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let fresh = match shared::step(ctx, op, payload, state, json!({"v": "plants", "q": ""})).await? {
        Step::Show(fresh) => fresh,
        Step::Other => false,
        Step::Done(reply) => return Ok(reply),
    };
    Ok(match load(fresh).await {
        Ok(plants) => draw(state, shared::list(&plants)),
        Err(reason) => shared::failed(state, TITLE, &reason),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plant_is_found_by_every_name_and_its_own_name_wins() {
        let plants = [
            json!({"name": "Dumbcane", "scientificName": "Dieffenbachia", "commonNames": ["Lily of nowhere"]}),
            json!({"name": "Peace Lily", "scientificName": "Spathiphyllum", "commonNames": null}),
            json!({"scientificName": "Lily"}),
        ];
        let found = |query: &str| search(&plants, query).iter().map(|p| ui::text(p, "name")).collect::<Vec<_>>();
        assert_eq!(found("lily"), ["Peace Lily", "Dumbcane"]);
        assert_eq!(found("dieffen"), ["Dumbcane"]);
        assert_eq!(found("лилия"), [""; 0]);
        assert_eq!(found(""), ["Dumbcane", "Peace Lily"]);
    }

    #[test]
    fn unknown_values_are_left_out() {
        assert_eq!(animals(&json!({"toxicTo": ["cat", "dragon", 4]})), ["\u{1f431} Cat"]);
        assert!(facts(&json!({"toxicTo": "cat", "link": "javascript:1"})).is_empty());
    }
}
