//! The public GraphQL server of PokéAPI. Every answer is kept for the days the user chose.
use crate::{
    cache,
    kit::{self, Fault},
};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::web::Request;

const SERVER: &str = "https://graphql.pokeapi.co/v1beta2";

/// One question. In its text `@` stands for the name in the chosen language, and `%` for the
/// condition "in the chosen language, or in English".
pub struct Query {
    /// The name of its file, and the list in the answer that must not be empty.
    pub key: &'static str,
    pub root: &'static str,
    pub text: &'static str,
}

pub const TYPES: Query = Query { key: "types", root: "type", text: "type(where:{id:{_lte:18}},order_by:{id:asc}){id name typenames@ typeefficacies{damage_factor target_type_id}}" };
pub const SPECIES: Query = Query {
    key: "species",
    root: "pokemonspecies",
    text: "pokemonspecies(order_by:{id:asc}){id name generation{name generationnames@} pokemonspeciesnames@ pokemons(where:{is_default:{_eq:true}}){pokemontypes{type{id}} pokemonstats(order_by:{stat_id:asc}){base_stat}}}",
};
pub const MOVES: Query = Query {
    key: "moves",
    root: "move",
    text: "move(order_by:[{generation_id:asc},{name:asc}]){id name accuracy power pp move_effect_chance type_id generation{name generationnames@} movedamageclass{name} moveeffect{moveeffecteffecttexts%{short_effect language_id}} movenames@ moveflavortexts(where:{language_id:{_eq:$l}},order_by:{version_group_id:desc},limit:1){flavor_text}}",
};
pub const ITEMS: Query = Query {
    key: "items",
    root: "item",
    text: "item(order_by:{id:asc}){id name itemnames@ itemcategory{name itemcategorynames@ itempocket{id name itempocketnames@}} itemeffecttexts%{effect language_id}}",
};
pub const NATURES: Query = Query {
    key: "natures",
    root: "nature",
    text: "nature(order_by:{name:asc}){id name naturenames@ increased_stat:StatByIncreasedStatId{name statnames@} decreased_stat:stat{name statnames@}}",
};
pub const ABILITIES: Query = Query {
    key: "abilities",
    root: "ability",
    text: "ability(order_by:[{generation_id:asc},{name:asc}]){id name generation{name generationnames@} abilitynames@ abilityeffecttexts%{short_effect effect language_id} abilityflavortexts(where:{language_id:{_eq:$l}},order_by:{version_group_id:desc},limit:1){flavor_text}}",
};
pub const DEXES: Query = Query {
    key: "dexes",
    root: "pokedex",
    text: "pokedex(where:{id:{_neq:1},is_main_series:{_eq:true}},order_by:{id:asc}){id name pokedexnames@ pokedexversiongroups{version_group_id}}",
};
pub const GROUPS: Query = Query {
    key: "groups",
    root: "versiongroup",
    text: "versiongroup(order_by:{order:asc}){id name generation_id generation{name generationnames@} versions{id name versionnames@}}",
};
pub const MACHINES: Query = Query { key: "machines", root: "machine", text: "machine{machine_number version_group_id move_id}" };
pub const DEX: Query = Query {
    key: "dex",
    root: "pokemondexnumber",
    text: "pokemondexnumber(where:{pokedex_id:{_eq:$id}},order_by:{pokedex_number:asc}){pokedex_number id:pokemon_species_id pokemonspecy{name pokemonspeciesnames@}}",
};
pub const PROFILE: Query = Query {
    key: "pokemon",
    root: "pokemonspecies",
    text: "pokemonspecies(where:{id:{_eq:$id}}){id name base_happiness capture_rate gender_rate hatch_counter growthrate{name} pokemonshape{name} \
        names:pokemonspeciesnames(where:{language_id:{_in:[1,2,9,$l]}}){language_id name genus} \
        pokemonegggroups{egggroup{name egggroupnames@}} \
        evolutionchain{pokemonspecies(order_by:{order:asc}){id name evolves_from_species_id pokemonspeciesnames@}} \
        pokemondexnumbers{pokedex_number pokedex{id pokedexversiongroups{version_group_id}}} \
        pokemonspeciesflavortexts(where:{language_id:{_eq:$l}},order_by:{version_id:asc}){flavor_text version_id} \
        pokemons(order_by:{id:asc},where:{pokemonforms:{form_name:{_nin:[\"starter\",\"totem\",\"totem-alola\"]}}}){id name height weight base_experience is_default \
        pokemonabilities(order_by:{slot:asc}){is_hidden ability{name abilitynames@}} \
        pokemonstats(order_by:{stat_id:asc}){base_stat effort stat{name statnames@}} \
        pokemontypes(order_by:{slot:asc}){type{id}} \
        pokemonforms(order_by:{form_order:asc}){form_name pokemon_id is_mega pokemonformnames(where:{language_id:{_eq:$l}}){name pokemon_name} pokemonformtypes(order_by:{slot:asc}){type{id}}}}}",
};
pub const PLACES: Query = Query {
    key: "places",
    root: "",
    text: "encounter(where:{pokemon_id:{_eq:$id}},distinct_on:[version_id,location_area_id]){version_id locationarea{name locationareanames@}}",
};
pub const LEARNSET: Query = Query {
    key: "learnset",
    root: "",
    text: "pokemonmove(where:{pokemon_id:{_eq:$id}}){level move_id version_group_id move_learn_method_id} movelearnmethod{id name movelearnmethodnames(where:{language_id:{_eq:9}}){name}}",
};
pub const MOVE: Query = Query {
    key: "move",
    root: "move",
    text: "move(where:{id:{_eq:$id}}){moveflavortexts(where:{language_id:{_eq:$l}}){flavor_text version_group_id} \
        pokemonmoves(distinct_on:[pokemon_id,move_learn_method_id]){pokemon_id move_learn_method_id pokemon{name pokemon_species_id is_default \
        pokemonforms(limit:1){form_name pokemonformnames(where:{language_id:{_eq:$l}}){pokemon_name}} pokemonspecy{name pokemonspeciesnames@}}}} \
        movelearnmethod{id name movelearnmethodnames(where:{language_id:{_eq:9}}){name}}",
};
pub const ITEM: Query = Query {
    key: "item",
    root: "item",
    text: "item(where:{id:{_eq:$id}}){itemflavortexts(where:{language_id:{_eq:$l}}){flavor_text version_group_id} itemprices{purchase_price sell_price version_group_id}}",
};

pub struct Api<'a> {
    pub ctx: &'a ExtensionContext,
    pub language: u64,
    pub days: u64,
    /// Ask the server again, even when the kept answer is still good.
    pub again: bool,
}

impl Api<'_> {
    /// The `data` of the answer. `id` belongs to questions about one thing.
    pub async fn get(&self, query: &Query, id: Option<u64>) -> Result<Arc<Value>, Fault> {
        let key = format!("{}{}-{}", query.key, id.map(|id| format!("-{id}")).unwrap_or_default(), self.language);
        cache::get(self.ctx, &key, self.days, self.again, ask(query, self.language, id)).await
    }
}

fn body(query: &Query, language: u64, id: Option<u64>) -> Value {
    let text = query.text.replace('@', "(where:{language_id:{_eq:$l}}){name}").replace('%', "(where:{language_id:{_in:[$l,9]}})");
    // The server refuses variables that nothing uses.
    let (mut names, mut values) = (vec![], json!({}));
    if text.contains("$l") {
        names.push("$l:Int!");
        values["l"] = json!(language);
    }
    if text.contains("$id") {
        names.push("$id:Int!");
        values["id"] = json!(id);
    }
    let head = if names.is_empty() { String::new() } else { format!("({})", names.join(",")) };
    json!({"query": format!("query{head}{{{text}}}"), "variables": values})
}

async fn ask(query: &Query, language: u64, id: Option<u64>) -> Result<Value, Fault> {
    let body = body(query, language, id);
    let reply = kit::read(|| Request::post(SERVER, body.clone()).timeout(15)).await?;
    let mut answer = kit::judge(reply, "PokéAPI")?;
    let data = answer["data"].take();
    if !data.is_object() {
        return Err(Fault::titled("No Data", "PokéAPI could not answer this question. Try again later."));
    }
    if !query.root.is_empty() && kit::array(&data[query.root]).is_empty() {
        return Err(Fault::titled("No Data", "PokéAPI sent an empty answer. Try again later."));
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_declare_only_what_they_use() {
        assert_eq!(body(&MACHINES, 9, None), json!({"query": "query{machine{machine_number version_group_id move_id}}", "variables": {}}));
        let one = body(&DEX, 6, Some(2));
        assert!(one["query"].as_str().unwrap().starts_with("query($l:Int!,$id:Int!){pokemondexnumber("));
        assert_eq!(one["variables"], json!({"l": 6, "id": 2}));
        for query in [&TYPES, &SPECIES, &MOVES, &ITEMS, &NATURES, &ABILITIES, &DEXES, &GROUPS, &DEX, &PROFILE, &PLACES, &LEARNSET, &MOVE, &ITEM] {
            let text = body(query, 9, Some(1))["query"].as_str().unwrap().to_owned();
            assert_eq!(text.matches('{').count(), text.matches('}').count(), "{}", query.key);
            assert_eq!(text.matches('(').count(), text.matches(')').count(), "{}", query.key);
        }
    }
}
