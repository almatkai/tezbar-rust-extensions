//! Species, moves, items and rules of the Pokémon games, from the public PokéAPI.
mod api;
mod art;

use crate::kit::{self, text, After, App, Fact, Fault, Page, Row, View};
use api::Api;
use art::{Art, Form};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

const SORTS: [(&str, &str); 4] = [("up", "Sort by Number"), ("down", "Sort by Number, Highest First"), ("a-z", "Sort by Name"), ("z-a", "Sort by Name, Z First")];

// ---------------------------------------------------------------- reading the data

/// A name in the chosen language, or the English key made readable.
fn named(value: &Value, names: &str) -> String {
    let name = ui::clean_line(text(&value[names][0], "name"), 200);
    if name.is_empty() { kit::title_case(text(value, "name")) } else { name }
}

fn species_name(value: &Value) -> String {
    named(value, "pokemonspeciesnames")
}

fn generation(value: &Value) -> String {
    let name = ui::clean_line(text(&value["generation"]["generationnames"][0], "name"), 100);
    if !name.is_empty() {
        return name;
    }
    // The key ends in a Roman number.
    match text(&value["generation"], "name").rsplit_once('-') {
        Some((_, number)) => format!("Generation {}", number.to_uppercase()),
        None => String::new(),
    }
}

/// Texts of the games keep the line breaks of their screens.
fn flowing(raw: &str) -> String {
    let joined = raw.replace("\u{ad}\n", "").replace("\u{ad}\u{c}", "").replace('\u{ad}', "");
    joined.split(|c: char| c.is_whitespace() || c.is_control()).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Effects are paragraphs, or terms with an indented explanation in the next line.
fn effect(raw: &str) -> String {
    let mut paragraphs = vec![String::new()];
    for line in raw.replace("\r", "").replace("\n:", ": ").lines() {
        let words = line.split_whitespace().collect::<Vec<_>>().join(" ");
        match paragraphs.last_mut() {
            Some(last) if !words.is_empty() => {
                if !last.is_empty() {
                    last.push(' ');
                }
                last.push_str(&words);
            }
            _ => paragraphs.push(String::new()),
        }
    }
    paragraphs.retain(|paragraph| !paragraph.is_empty());
    paragraphs.join("\n\n").replace(" : ", ": ")
}

fn number(id: u64) -> String {
    format!("#{id:04}")
}

/// Letters only: no case, accents, hyphens or spaces.
fn normal(raw: &str) -> String {
    raw.nfd().filter(|c| !is_combining_mark(*c) && !c.is_whitespace() && !matches!(c, '-' | '_')).flat_map(char::to_lowercase).collect()
}

fn fits(query: &str, names: &[&str], id: Option<u64>) -> bool {
    let wanted = normal(query);
    wanted.is_empty() || names.iter().any(|name| normal(name).contains(&wanted)) || (id.is_some() && query.trim().trim_start_matches('#').parse().ok() == id)
}

/// An order that looks random and stays the same for one `seed`.
fn mixed(seed: u64, id: u64) -> u64 {
    let mut x = seed ^ id.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// The groups of games that share their data.
struct Groups<'a>(&'a [Value]);

impl Groups<'_> {
    fn find(&self, id: &Value) -> Option<&Value> {
        self.0.iter().find(|group| group["id"] == *id)
    }

    fn of_version(&self, id: &Value) -> Option<&Value> {
        self.0.iter().find(|group| kit::array(&group["versions"]).iter().any(|version| version["id"] == *id))
    }
}

/// "Red & Blue"
fn games(group: &Value) -> String {
    let mut names: Vec<String> = kit::array(&group["versions"]).iter().map(|version| named(version, "versionnames")).collect();
    names.dedup();
    if names.is_empty() { kit::title_case(text(group, "name")) } else { names.join(" & ") }
}

// ---------------------------------------------------------------- types

fn type_of(types: &Value, id: &Value) -> Option<(String, &'static str)> {
    let found = kit::array(types).iter().find(|one| one["id"] == *id)?;
    Some((named(found, "typenames"), art::color(text(found, "name"))))
}

fn type_tags(types: &Value, ids: &[Value]) -> Fact {
    Fact::Tags(if ids.len() == 1 { "Type" } else { "Types" }, ids.iter().filter_map(|id| type_of(types, id)).collect())
}

fn type_ids(list: &Value) -> Vec<Value> {
    kit::array(list).iter().map(|one| one["type"]["id"].clone()).collect()
}

/// How much of its damage an attack keeps.
fn factor(attacker: &Value, defender: &Value) -> f64 {
    let known = kit::array(&attacker["typeefficacies"]).iter().find(|one| one["target_type_id"] == *defender);
    known.and_then(|one| kit::number(&one["damage_factor"])).map_or(1.0, |percent| percent / 100.0)
}

fn sorted(found: Vec<(f64, &Value)>, titles: [&'static str; 4], neutral: bool) -> Vec<Fact> {
    let pick = |title: &'static str, fits: fn(f64) -> bool| {
        let tags = found.iter().filter(|(factor, _)| fits(*factor)).map(|(factor, one)| {
            let name = named(one, "typenames");
            (if *factor == 0.0 || *factor == 1.0 { name } else { format!("{factor}× {name}") }, art::color(text(one, "name")))
        });
        Fact::Tags(title, tags.collect())
    };
    let mut facts = vec![pick(titles[0], |f| f > 1.0), pick(titles[1], |f| f < 1.0 && f > 0.0), pick(titles[2], |f| f == 0.0)];
    if neutral {
        facts.push(pick(titles[3], |f| f == 1.0));
    }
    facts
}

/// What hurts something of these types.
fn defending(types: &Value, own: &[Value], neutral: bool) -> Vec<Fact> {
    let found = kit::array(types).iter().map(|attacker| (own.iter().map(|id| factor(attacker, id)).product(), attacker)).collect();
    sorted(found, ["Weaknesses", "Resistances", "Immunities", "Normal Damage"], neutral)
}

/// What attacks of these types hurt. The better one counts.
fn attacking(types: &Value, own: &[Value], neutral: bool) -> Vec<Fact> {
    let attackers: Vec<&Value> = kit::array(types).iter().filter(|one| own.contains(&one["id"])).collect();
    let found = kit::array(types).iter().map(|defender| (attackers.iter().map(|attacker| factor(attacker, &defender["id"])).fold(0.0, f64::max), defender)).collect();
    sorted(found, ["Super Effective", "Not Very Effective", "No Effect", "Normal Effect"], neutral)
}

// ---------------------------------------------------------------- moves

/// The effect in the chosen language, then in English, then the text of the newest game.
fn effect_of(list: &Value, field: &str, language: u64) -> String {
    let all = kit::array(list);
    let own = all.iter().find(|one| one["language_id"] == language).or(all.first());
    own.map(|one| effect(text(one, field))).unwrap_or_default()
}

fn move_text(one: &Value, language: u64) -> String {
    let words = effect_of(&one["moveeffect"]["moveeffecteffecttexts"], "short_effect", language);
    let chance = kit::id(&one["move_effect_chance"]);
    let words = if words.is_empty() { flowing(text(&one["moveflavortexts"][0], "flavor_text")) } else { words.replace("$effect_chance", &chance) };
    if words.is_empty() { "No description available.".into() } else { words }
}

fn move_facts(one: &Value, types: &Value) -> Vec<Fact> {
    let value = |name: &str| Some(kit::id(&one[name])).filter(|value| !value.is_empty());
    let or = |value: Option<String>| value.unwrap_or_else(|| "–".into());
    vec![
        type_tags(types, std::slice::from_ref(&one["type_id"])),
        Fact::Label("Category", kit::title_case(text(&one["movedamageclass"], "name"))),
        Fact::Label("Power", or(value("power"))),
        Fact::Label("Accuracy", or(value("accuracy").map(|value| value + " %"))),
        Fact::Label("PP", or(value("pp"))),
    ]
}

fn move_icon(one: &Value) -> Value {
    json!(match text(&one["movedamageclass"], "name") {
        "physical" => "💥",
        "special" => "🌀",
        _ => "✨",
    })
}

// ---------------------------------------------------------------- screens

struct Dex<'a> {
    command: &'a str,
    language: u64,
    days: u64,
    art: Art<'a>,
}

/// Rows under headings, as the smaller screens show them.
fn section(title: String, rows: Vec<Value>) -> Value {
    json!({"title": title, "rows": rows})
}

fn into_sections(rows: Vec<(String, Value)>) -> Value {
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for (title, row) in rows {
        match sections.iter_mut().find(|(name, _)| *name == title) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((title, vec![row])),
        }
    }
    sections.into_iter().map(|(title, rows)| section(title, rows)).collect()
}

/// Keeps the page that is shown of what was found.
fn keep(screen: &mut Value, found: Vec<Value>) {
    let limit = screen["limit"].as_u64().and_then(|limit| usize::try_from(limit).ok()).unwrap_or(kit::ROWS);
    screen["left"] = json!(found.len() > limit);
    screen["rows"] = found.into_iter().take(limit).collect();
}

/// A picture that leads to the profile.
fn tile(key: &str, id: u64, title: &str, subtitle: &str, image: &str, view: &mut View, shared: &[String]) -> Value {
    let mut actions = vec![view.action("Show Profile", "push", json!({"kind": "profile", "id": id, "title": title}))];
    actions.extend_from_slice(shared);
    ui::node("Grid.Item", json!({"id": key, "content": image, "title": title, "subtitle": subtitle, "actionIds": actions}), vec![])
}

impl Dex<'_> {
    /// Fetches what is not there yet and picks what the screen shows.
    async fn fill(&self, ctx: &ExtensionContext, screen: &mut Value, again: bool) -> Result<(), Fault> {
        let api = Api { ctx, language: self.language, days: self.days, again };
        let query = text(screen, "query").to_owned();
        let kind = text(screen, "kind").to_owned();
        let id = screen["id"].as_u64();
        match kind.as_str() {
            "pokemon" | "weakness" => {
                let (species, types) = tokio::try_join!(api.get(&api::SPECIES, None), api.get(&api::TYPES, None))?;
                let wanted = text(screen, "type").to_owned();
                let mut found: Vec<&Value> = kit::array(&species["pokemonspecies"])
                    .iter()
                    .filter(|one| wanted.is_empty() || type_ids(&one["pokemons"][0]["pokemontypes"]).iter().any(|id| kit::id(id) == wanted))
                    .filter(|one| fits(&query, &[text(one, "name"), &species_name(one)], one["id"].as_u64()))
                    .collect();
                let id = |one: &Value| one["id"].as_u64().unwrap_or(0);
                match (text(screen, "sort"), screen["seed"].as_u64()) {
                    (_, Some(seed)) => found.sort_by_key(|one| mixed(seed, id(one))),
                    ("down", _) => found.reverse(),
                    ("a-z", _) => found.sort_by_key(|one| species_name(one).to_lowercase()),
                    ("z-a", _) => found.sort_by_key(|one| std::cmp::Reverse(species_name(one).to_lowercase())),
                    _ => {}
                }
                screen["types"] = types["type"].clone();
                keep(screen, found.into_iter().cloned().collect());
            }
            "regional_pokedex" => {
                let (dexes, groups) = tokio::try_join!(api.get(&api::DEXES, None), api.get(&api::GROUPS, None))?;
                let (dexes, groups) = (kit::array(&dexes["pokedex"]), Groups(kit::array(&groups["versiongroup"])));
                let options = dexes.iter().map(|dex| {
                    let group = groups.find(&dex["pokedexversiongroups"][0]["version_group_id"]);
                    (group.map_or("Other".into(), games), json!([kit::id(&dex["id"]), named(dex, "pokedexnames")]))
                });
                screen["options"] = into_sections(options.collect());
                let chosen = dexes.iter().map(|dex| dex["id"].as_u64()).find(|dex| dex.is_some() && *dex == screen["dex"].as_u64()).or(dexes.first().map(|dex| dex["id"].as_u64())).flatten();
                screen["dex"] = json!(chosen);
                let entries = api.get(&api::DEX, chosen).await?;
                let entries = kit::array(&entries["pokemondexnumber"]).iter();
                let found = entries.filter(|one| fits(&query, &[text(&one["pokemonspecy"], "name"), &species_name(&one["pokemonspecy"])], one["pokedex_number"].as_u64()));
                keep(screen, found.cloned().collect());
            }
            "type_chart" => {
                let types = api.get(&api::TYPES, None).await?;
                screen["types"] = types["type"].clone();
                let found = kit::array(&types["type"]).iter().filter(|one| fits(&query, &[text(one, "name"), &named(one, "typenames")], None));
                keep(screen, found.cloned().collect());
            }
            "ability" | "nature" => {
                let (question, names) = if kind == "ability" { (&api::ABILITIES, "abilitynames") } else { (&api::NATURES, "naturenames") };
                let data = api.get(question, None).await?;
                let found = kit::array(&data[question.root]).iter().filter(|one| fits(&query, &[text(one, "name"), &named(one, names)], None));
                keep(screen, found.cloned().collect());
            }
            "move" => {
                let (moves, types) = tokio::try_join!(api.get(&api::MOVES, None), api.get(&api::TYPES, None))?;
                let wanted = text(screen, "type");
                let found = kit::array(&moves["move"]).iter().filter(|one| wanted.is_empty() || kit::id(&one["type_id"]) == wanted);
                let found = found.filter(|one| fits(&query, &[text(one, "name"), &named(one, "movenames")], None)).cloned().collect();
                screen["types"] = types["type"].clone();
                keep(screen, found);
            }
            "item" => {
                let items = api.get(&api::ITEMS, None).await?;
                let items = kit::array(&items["item"]);
                let pocket = |one: &Value| (named(&one["itemcategory"]["itempocket"], "itempocketnames"), kit::id(&one["itemcategory"]["itempocket"]["id"]));
                let pockets: BTreeMap<String, String> = items.iter().map(pocket).collect();
                screen["options"] = pockets.iter().map(|(name, id)| json!([id, name])).collect();
                let wanted = text(screen, "pocket");
                let mut found: Vec<&Value> = items.iter().filter(|one| wanted.is_empty() || pocket(one).1 == wanted).filter(|one| fits(&query, &[text(one, "name"), &named(one, "itemnames")], None)).collect();
                found.sort_by_key(|one| pocket(one).0);
                keep(screen, found.into_iter().cloned().collect());
            }
            "profile" | "forms" => {
                let (species, types) = tokio::try_join!(api.get(&api::PROFILE, id), api.get(&api::TYPES, None))?;
                (screen["data"], screen["types"]) = (species["pokemonspecies"][0].clone(), types["type"].clone());
            }
            "entries" => {
                let (species, groups) = tokio::try_join!(api.get(&api::PROFILE, id), api.get(&api::GROUPS, None))?;
                screen["sections"] = entries(&species["pokemonspecies"][0], &Groups(kit::array(&groups["versiongroup"])));
            }
            "places" => {
                let (places, groups) = tokio::try_join!(api.get(&api::PLACES, id), api.get(&api::GROUPS, None))?;
                screen["sections"] = places_of(kit::array(&places["encounter"]), &Groups(kit::array(&groups["versiongroup"])));
            }
            "texts" | "prices" => {
                let (question, list) = if text(screen, "of") == "move" { (&api::MOVE, "moveflavortexts") } else { (&api::ITEM, "itemflavortexts") };
                let (data, groups) = tokio::try_join!(api.get(question, id), api.get(&api::GROUPS, None))?;
                let one = &data[question.root][0];
                let groups = Groups(kit::array(&groups["versiongroup"]));
                let rows = kit::array(&one[if kind == "prices" { "itemprices" } else { list }]).iter().filter_map(|entry| {
                    let group = groups.find(&entry["version_group_id"])?;
                    let row = json!({"title": games(group), "text": flowing(text(entry, "flavor_text")), "buy": entry["purchase_price"], "sell": entry["sell_price"]});
                    Some((generation(group), row))
                });
                screen["sections"] = into_sections(rows.collect());
            }
            "learnset" => {
                let ((learnset, groups), (machines, moves, types)) = tokio::try_join!(
                    async { tokio::try_join!(api.get(&api::LEARNSET, id), api.get(&api::GROUPS, None)) },
                    async { tokio::try_join!(api.get(&api::MACHINES, None), api.get(&api::MOVES, None), api.get(&api::TYPES, None)) },
                )?;
                screen["types"] = types["type"].clone();
                learnset_of(screen, &learnset, kit::array(&groups["versiongroup"]), kit::array(&machines["machine"]), &|one| (named(one, "movenames"), move_text(one, self.language)), kit::array(&moves["move"]));
            }
            "learners" => {
                let data = api.get(&api::MOVE, id).await?;
                let found = learners(&data).into_iter().filter(|one| fits(&query, &[text(one, "title")], one["species"].as_u64()));
                keep(screen, found.collect());
            }
            _ => {}
        }
        Ok(())
    }

    fn picture(&self, id: u64, title: &str) -> String {
        format!("![{}]({})", ui::escape_markdown(title), self.art.image(id, None))
    }

    // ------------------------------------------------------------ grids

    fn grid(&self, screen: &Value, view: &mut View) -> Page {
        let kind = text(screen, "kind");
        let mut shared = vec![];
        if kind == "pokemon" {
            shared.push(view.action("Surprise Me", "shuffle", Value::Null));
            shared.extend(SORTS.iter().map(|(sort, title)| view.action(title, "sort", *sort)));
        }
        shared.push(kit::refresh(view));
        let by_number = screen["seed"].is_null() && matches!(text(screen, "sort"), "" | "up" | "down");
        let mut rows = vec![];
        for one in kit::array(&screen["rows"]) {
            let id = one["id"].as_u64().unwrap_or(0);
            rows.push(match kind {
                "pokemon" => {
                    let stats = kit::array(&one["pokemons"][0]["pokemonstats"]).iter().zip(["HP", "Atk", "Def", "SpA", "SpD", "Spe"]).map(|(stat, short)| format!("{short} {}", kit::id(&stat["base_stat"])));
                    let subtitle = format!("{}  {}", number(id), stats.collect::<Vec<_>>().join(" "));
                    let title = species_name(one);
                    (if by_number { generation(one) } else { String::new() }, tile(&id.to_string(), id, &title, &subtitle, &self.art.image(id, None), view, &shared))
                }
                "regional_pokedex" => {
                    let place = one["pokedex_number"].as_u64().unwrap_or(0);
                    (String::new(), tile(&format!("{place}-{id}"), id, &species_name(&one["pokemonspecy"]), &format!("#{place:03}"), &self.art.image(id, None), view, &shared))
                }
                _ => {
                    let (species, own, method) = (one["species"].as_u64().unwrap_or(0), one["own"].as_u64().unwrap_or(0), text(one, "method"));
                    let image = self.art.single(species, own, text(one, "form"));
                    (method.to_owned(), tile(&format!("{method}-{own}"), species, text(one, "title"), &number(species), &image, view, &shared))
                }
            });
        }
        let mut children = self.menu(screen, view);
        if rows.is_empty() {
            children.push(ui::empty("Grid.EmptyView", "No Pokémon Found", "Search by name or number.", &shared));
        }
        let mut sections: Vec<(String, Vec<Value>)> = vec![];
        for (title, row) in rows {
            match sections.last_mut().filter(|(name, _)| *name == title) {
                Some((_, rows)) => rows.push(row),
                None => sections.push((title, vec![row])),
            }
        }
        for (title, rows) in sections {
            if title.is_empty() { children.extend(rows) } else { children.push(ui::node("Grid.Section", json!({"title": title}), rows)) }
        }
        let title = match kind {
            "pokemon" => "Pokédex".to_owned(),
            "regional_pokedex" => "Regional Pokédex".to_owned(),
            _ => format!("{} – Learned By", text(screen, "title")),
        };
        Page::new(title, ui::node("Grid", self.props(screen, json!({"columns": 6, "searchBarPlaceholder": "Name or number"})), children))
    }

    fn props(&self, screen: &Value, mut props: Value) -> Value {
        for (name, value) in [("__hasServerSearch", json!(true)), ("filtering", json!(false)), ("searchText", json!(text(screen, "query"))), ("pagination", json!({"hasMore": screen["left"] == true}))] {
            props[name] = value;
        }
        props
    }

    /// The menu beside the search field.
    fn menu(&self, screen: &Value, view: &mut View) -> Vec<Value> {
        let kind = text(screen, "kind");
        if matches!(kind, "regional_pokedex" | "learnset") {
            let (verb, tooltip) = if kind == "learnset" { ("group", "Games") } else { ("dex", "Regional Pokédex") };
            let id = view.callback(verb, Value::Null);
            let item = |option: &Value| ui::node("List.Dropdown.Item", json!({"value": option[0], "title": option[1]}), vec![]);
            let sections = kit::array(&screen["options"]).iter().map(|one| ui::node("List.Dropdown.Section", json!({"title": one["title"]}), kit::array(&one["rows"]).iter().map(item).collect()));
            return vec![ui::node("List.Dropdown", json!({"tooltip": tooltip, "value": kit::id(&screen[verb]), "actionId": id}), sections.collect())];
        }
        let (verb, tooltip, all) = match kind {
            "pokemon" | "weakness" | "move" => ("type", "Type", "All Types"),
            "item" => ("pocket", "Pocket", "All Pockets"),
            _ => return vec![],
        };
        let mut options = vec![(String::new(), all.to_owned())];
        if verb == "type" {
            options.extend(kit::array(&screen["types"]).iter().map(|one| (kit::id(&one["id"]), named(one, "typenames"))));
        } else {
            options.extend(kit::array(&screen["options"]).iter().map(|one| (kit::id(&one[0]), kit::id(&one[1]))));
        }
        vec![view.dropdown(tooltip, text(screen, verb), verb, options.iter().map(|(value, title)| (value.as_str(), title.as_str())))]
    }

    // ------------------------------------------------------------ lists

    fn row(&self, one: &Value, screen: &Value, view: &mut View, refresh: &str) -> (String, Value) {
        let (kind, types) = (text(screen, "kind"), &screen["types"]);
        let id = kit::id(&one["id"]);
        let heading = |title: &str| format!("# {}\n\n", ui::escape_markdown(title));
        let push = |view: &mut View, action: &str, kind: &str, of: &str, title: &str| view.action(action, "push", json!({"kind": kind, "of": of, "id": one["id"], "title": title, "server": kind == "learners", "query": ""}));
        let mut group = generation(one);
        let mut row = Row { id: &id, ..Row::default() };
        let (title, markdown, facts);
        match kind {
            "weakness" => {
                title = species_name(one);
                let own = type_ids(&one["pokemons"][0]["pokemontypes"]);
                row.accessories = vec![kit::note(number(one["id"].as_u64().unwrap_or(0)))];
                row.actions = vec![push(view, "Show Profile", "profile", "", &title)];
                markdown = self.picture(one["id"].as_u64().unwrap_or(0), &title);
                facts = std::iter::once(type_tags(types, &own)).chain(defending(types, &own, false)).collect();
            }
            "type_chart" => {
                title = named(one, "typenames");
                let own = [one["id"].clone()];
                row.icon = json!({"source": "●", "tintColor": art::color(text(one, "name"))});
                let mut all = vec![Fact::Label("As an Attack", title.clone())];
                all.extend(attacking(types, &own, true));
                all.extend([Fact::Line, Fact::Label("As a Defender", title.clone())]);
                all.extend(defending(types, &own, true));
                (markdown, facts, group) = (String::new(), all, String::new());
            }
            "ability" => {
                title = named(one, "abilitynames");
                let effects = &one["abilityeffecttexts"];
                let words = [effect_of(effects, "effect", self.language), effect_of(effects, "short_effect", self.language), flowing(text(&one["abilityflavortexts"][0], "flavor_text"))];
                let words = words.into_iter().find(|words| !words.is_empty()).unwrap_or_else(|| "No description available.".into());
                row.actions = vec![kit::copy(view, "Copy Description", &words, "Description Copied")];
                (markdown, facts) = (heading(&title) + &ui::escape_markdown(&words), vec![]);
            }
            "nature" => {
                title = named(one, "naturenames");
                let stat = |field: &str| if one[field].is_object() { named(&one[field], "statnames") } else { String::new() };
                let (up, down) = (stat("increased_stat"), stat("decreased_stat"));
                // Some natures raise and lower the same stat, so nothing changes.
                row.accessories = if up.is_empty() || up == down { vec![kit::tag("No Change", "secondary")] } else { vec![kit::tag(format!("+10 % {up}"), "green"), kit::tag(format!("−10 % {down}"), "red")] };
                (markdown, facts, group) = (String::new(), vec![], String::new());
            }
            "move" => {
                title = named(one, "movenames");
                row.icon = move_icon(one);
                row.actions = vec![push(view, "Show Descriptions", "texts", "move", &title), push(view, "Show Who Learns It", "learners", "move", &title)];
                (markdown, facts) = (heading(&title) + &ui::escape_markdown(&move_text(one, self.language)), move_facts(one, types));
            }
            _ => {
                title = named(one, "itemnames");
                row.icon = json!(format!("https://raw.githubusercontent.com/PokeAPI/sprites/master/sprites/items/{}.png", sdk::encode_component(text(one, "name"))));
                row.actions = vec![push(view, "Show Descriptions", "texts", "item", &title), push(view, "Show Prices", "prices", "item", &title)];
                let words = effect_of(&one["itemeffecttexts"], "effect", self.language);
                let words = if words.is_empty() { "No effect description available." } else { &words };
                group = named(&one["itemcategory"]["itempocket"], "itempocketnames");
                (markdown, facts) = (heading(&title) + &ui::escape_markdown(words), vec![Fact::Label("Category", named(&one["itemcategory"], "itemcategorynames"))]);
            }
        }
        row.title = &title;
        row.actions.extend([kit::copy(view, "Copy Name", &title, "Name Copied"), refresh.to_owned()]);
        let mut item = row.build();
        if kind != "nature" {
            kit::aside(&mut item, &markdown, facts);
        }
        (group, item)
    }

    fn list(&self, screen: &Value, view: &mut View) -> Page {
        let refresh = kit::refresh(view);
        let kind = text(screen, "kind");
        let mut children = self.menu(screen, view);
        let mut sections: Vec<(String, Vec<Value>)> = vec![];
        for one in kit::array(&screen["rows"]) {
            let (group, row) = self.row(one, screen, view, &refresh);
            match sections.last_mut().filter(|(name, _)| *name == group) {
                Some((_, rows)) => rows.push(row),
                None => sections.push((group, vec![row])),
            }
        }
        let some = !sections.is_empty();
        for (title, rows) in sections {
            if title.is_empty() { children.extend(rows) } else { children.push(ui::section(&title, rows)) }
        }
        if !some {
            children.push(ui::empty("List.EmptyView", "Nothing Found", "Try another name, or another choice in the menu.", &[refresh]));
        }
        let title = match kind {
            "weakness" => "Weaknesses",
            "type_chart" => "Type Chart",
            "ability" => "Abilities",
            "nature" => "Natures",
            "move" => "Moves",
            _ => "Items",
        };
        Page::new(title, kit::list(children, self.props(screen, json!({"isShowingDetail": some && kind != "nature", "searchBarPlaceholder": "Name"}))))
    }

    /// Entries, places, descriptions and learnsets.
    fn sections(&self, screen: &Value, view: &mut View) -> Page {
        let mut children = self.menu(screen, view);
        let refresh = kit::refresh(view);
        let sections = kit::array(&screen["sections"]);
        for (outer, one) in sections.iter().enumerate() {
            let rows = kit::array(&one["rows"]).iter().take(500).enumerate().map(|(inner, row)| {
                let (title, words) = (text(row, "title"), text(row, "text"));
                let mut actions = vec![];
                if !words.is_empty() {
                    actions.push(kit::copy(view, "Copy Text", words, "Text Copied"));
                }
                actions.push(refresh.clone());
                let taught = &row["move"];
                let icon = if taught.is_object() { move_icon(taught) } else { Value::Null };
                let mut item = Row { id: &format!("{outer}-{inner}"), title, icon, accessories: vec![kit::note(text(row, "note"))], actions, ..Row::default() }.build();
                let facts = if taught.is_object() { move_facts(taught, &screen["types"]) } else { vec![] };
                kit::aside(&mut item, &format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(words)), facts);
                item
            });
            let rows = rows.collect();
            children.push(ui::section(text(one, "title"), rows));
        }
        let kind = text(screen, "kind");
        let (title, none) = match kind {
            "entries" => ("Pokédex Entries", "The games have no entries in this language."),
            "places" => ("Where to Find", "It cannot be met in the wild."),
            "learnset" => ("Learnset", "PokéAPI lists no moves."),
            _ => ("Descriptions", "The games have no descriptions in this language."),
        };
        if sections.is_empty() {
            children.push(ui::empty("List.EmptyView", "Nothing Found", none, &[refresh]));
        }
        Page::new(format!("{} – {title}", text(screen, "title")), kit::list(children, json!({"isShowingDetail": !sections.is_empty()})))
    }

    fn prices(&self, screen: &Value, view: &mut View) -> Page {
        let mut markdown = format!("# {}\n\n", ui::escape_markdown(text(screen, "title")));
        let sections = kit::array(&screen["sections"]);
        let price = |value: &Value| kit::number(value).filter(|price| *price > 0.0).map_or("–".into(), |price| format!("${}", kit::grouped(price)));
        for one in sections {
            markdown += &format!("### {}\n\n| Games | Buy | Sell |\n|---|---|---|\n", ui::escape_markdown(text(one, "title")));
            for row in kit::array(&one["rows"]) {
                markdown += &format!("| {} | {} | {} |\n", ui::escape_markdown(text(row, "title")), price(&row["buy"]), price(&row["sell"]));
            }
            markdown.push('\n');
        }
        if sections.is_empty() {
            markdown += "PokéAPI lists no prices for this item.";
        }
        let refresh = kit::refresh(view);
        Page::new(format!("{} – Prices", text(screen, "title")), kit::detail(&markdown, vec![], vec![refresh]))
    }

    // ------------------------------------------------------------ one species

    /// Types, abilities, size, weaknesses and base stats.
    fn facts(&self, one: &Value, own: &[Value], types: &Value) -> Vec<Fact> {
        let abilities = kit::array(&one["pokemonabilities"]).iter().map(|slot| {
            let name = named(&slot["ability"], "abilitynames");
            if slot["is_hidden"] == true { (format!("{name} (hidden)"), "secondary") } else { (name, "blue") }
        });
        let stats = kit::array(&one["pokemonstats"]);
        let tags = stats.iter().map(|stat| (format!("{} {}", named(&stat["stat"], "statnames"), kit::id(&stat["base_stat"])), if text(&stat["stat"], "name").starts_with("special") { "green" } else { "yellow" }));
        let total: f64 = stats.iter().filter_map(|stat| kit::number(&stat["base_stat"])).sum();
        // The server counts in decimeters and hectograms.
        let tenth = |name: &str, unit: &str| kit::number(&one[name]).map(|value| format!("{} {unit}", value / 10.0)).unwrap_or_default();
        let mut facts = vec![type_tags(types, own), Fact::Tags("Abilities", abilities.collect()), Fact::Label("Height", tenth("height", "m")), Fact::Label("Weight", tenth("weight", "kg")), Fact::Line];
        facts.extend(defending(types, own, false));
        facts.extend([Fact::Line, Fact::Tags("Base Stats", tags.collect()), Fact::Label("Total", if total > 0.0 { kit::grouped(total) } else { String::new() })]);
        facts
    }

    fn profile(&self, screen: &Value, view: &mut View) -> Page {
        let (one, types) = (&screen["data"], &screen["types"]);
        let id = one["id"].as_u64().unwrap_or(0);
        let named_in = |language: u64| kit::array(&one["names"]).iter().find(|name| name["language_id"] == language);
        let name_in = |language: u64| named_in(language).map(|name| ui::clean_line(text(name, "name"), 100)).unwrap_or_default();
        let title = [name_in(self.language), name_in(9), kit::title_case(text(one, "name"))].into_iter().find(|name| !name.is_empty()).unwrap_or_default();
        let varieties = kit::array(&one["pokemons"]);
        let main = varieties.iter().find(|variety| variety["is_default"] == true).or(varieties.first()).unwrap_or(&Value::Null);

        let safe = |raw: &str| ui::escape_markdown(raw);
        let mut markdown = format!("# {} {}\n\n", number(id), safe(&title));
        let original = [name_in(1), name_in(2)].into_iter().filter(|name| !name.is_empty() && *name != title).collect::<Vec<_>>().join(" · ");
        for line in [original, named_in(self.language).map(|name| flowing(text(name, "genus"))).unwrap_or_default()] {
            if !line.is_empty() {
                markdown += &format!("*{}*\n\n", safe(&line));
            }
        }
        let newest = kit::array(&one["pokemonspeciesflavortexts"]).last().map(|entry| flowing(text(entry, "flavor_text"))).unwrap_or_default();
        markdown += &format!("{}\n\n{}\n\n", safe(&newest), self.picture(id, &title));

        let efforts = kit::array(&main["pokemonstats"]).iter().filter(|stat| kit::number(&stat["effort"]).is_some_and(|effort| effort > 0.0));
        let efforts = efforts.map(|stat| format!("{} {}", kit::id(&stat["effort"]), named(&stat["stat"], "statnames"))).collect::<Vec<_>>().join(", ");
        let eggs = kit::array(&one["pokemonegggroups"]).iter().map(|group| named(&group["egggroup"], "egggroupnames")).collect::<Vec<_>>().join(", ");
        let training = [
            ("EV yield", efforts), ("Catch rate", kit::id(&one["capture_rate"])), ("Base friendship", kit::id(&one["base_happiness"])),
            ("Base experience", kit::id(&main["base_experience"])), ("Growth rate", kit::title_case(text(&one["growthrate"], "name"))),
        ];
        let breeding = [("Egg groups", eggs), ("Egg cycles", kit::id(&one["hatch_counter"]))];
        for (heading, lines) in [("Training", &training[..]), ("Breeding", &breeding[..])] {
            markdown += &format!("## {heading}\n\n");
            for (label, value) in lines.iter().filter(|(_, value)| !value.is_empty()) {
                markdown += &format!("- {label}: {}\n", safe(value));
            }
            markdown.push('\n');
        }

        let family = kit::array(&one["evolutionchain"]["pokemonspecies"]);
        markdown += "## Evolutions\n\n";
        let lines = evolutions(family);
        if lines.is_empty() {
            markdown += "It does not evolve.";
        }
        for line in lines {
            let cells = |cell: &dyn Fn(&Value) -> String| format!("| {} |\n", line.iter().map(|one| cell(one)).collect::<Vec<_>>().join(" | "));
            markdown += &cells(&|one| format!("{} {}", safe(&species_name(one)), number(one["id"].as_u64().unwrap_or(0))));
            markdown += &cells(&|_| "---".into());
            markdown += &cells(&|one| self.picture(one["id"].as_u64().unwrap_or(0), &species_name(one)));
            markdown.push('\n');
        }

        let english = name_in(9);
        let site = if self.language == 1 { format!("https://zukan.pokemon.co.jp/detail/{id}") } else { format!("https://www.pokemon.com/us/pokedex/{}", sdk::encode_component(text(one, "name"))) };
        let wiki = if english.is_empty() { String::new() } else { format!("https://bulbapedia.bulbagarden.net/wiki/{}_(Pok%C3%A9mon)", sdk::encode_component(&english.replace(' ', "_"))) };
        let mut facts = vec![Fact::Link("Official Website", title.clone(), site), Fact::Link("Bulbapedia", english.clone(), wiki.clone()), Fact::Line];
        facts.extend(self.facts(main, &type_ids(&main["pokemontypes"]), types));
        let gender = kit::number(&one["gender_rate"]);
        facts.extend([
            Fact::Line,
            match gender {
                Some(rate) if (0.0..=8.0).contains(&rate) => Fact::Tags("Gender", vec![(format!("♂ {} %", (8.0 - rate) * 12.5), "blue"), (format!("♀ {} %", rate * 12.5), "magenta")]),
                _ => Fact::Label("Gender", "Unknown".into()),
            },
            Fact::Label("Shape", kit::title_case(text(&one["pokemonshape"], "name"))),
        ]);

        let mut actions = vec![];
        for (label, kind) in [("Pokédex Entries", "entries"), ("Forms", "forms"), ("Learnset", "learnset"), ("Where to Find", "places")] {
            actions.push(view.action(label, "push", json!({"kind": kind, "id": id, "title": title})));
        }
        for other in family.iter().filter(|other| other["id"] != one["id"]).take(20) {
            let name = species_name(other);
            actions.push(view.action(&format!("Go to {name}"), "push", json!({"kind": "profile", "id": other["id"], "title": name})));
        }
        if !wiki.is_empty() {
            actions.push(view.action("Open in Bulbapedia", "open", wiki));
        }
        actions.push(kit::copy(view, "Copy Name", &title, "Name Copied"));
        actions.push(kit::refresh(view));
        Page::new(title, kit::detail(&markdown, facts, actions))
    }

    fn forms(&self, screen: &Value, view: &mut View) -> Page {
        let (species, name) = (screen["id"].as_u64().unwrap_or(0), text(screen, "title"));
        let refresh = kit::refresh(view);
        let forms = self.art.forms(species, kit::array(&screen["data"]["pokemons"]));
        let row = |(index, (variety, form, look)): (usize, &(&Value, &Value, bool))| {
            let names = &form["pokemonformnames"][0];
            let title = [text(names, "pokemon_name"), text(names, "name"), name].into_iter().find(|name| !name.is_empty()).unwrap_or_default().to_owned();
            let key = text(form, "form_name");
            let image = self.art.image(species, Some(&Form { name: key, id: form["pokemon_id"].as_u64().unwrap_or(species), index, look: *look }));
            let own = [type_ids(&form["pokemonformtypes"]), type_ids(&variety["pokemontypes"])].into_iter().find(|types| !types.is_empty()).unwrap_or_default();
            let mut accessories = vec![];
            if form["is_mega"] == true {
                accessories.push(kit::tag("Mega", "purple"));
            }
            if key.ends_with("gmax") {
                accessories.push(kit::tag("Gigantamax", "red"));
            }
            let mut item = Row { id: &index.to_string(), title: &title, accessories, actions: vec![refresh.clone()], ..Row::default() }.build();
            kit::aside(&mut item, &format!("![{}]({image})", ui::escape_markdown(&title)), self.facts(variety, &own, &screen["types"]));
            item
        };
        let mut rows: Vec<Value> = forms.iter().enumerate().take(kit::ROWS).map(row).collect();
        let some = !rows.is_empty();
        if !some {
            rows.push(ui::empty("List.EmptyView", "No Forms", "PokéAPI lists no forms.", std::slice::from_ref(&refresh)));
        }
        Page::new(format!("{name} – Forms"), kit::list(rows, json!({"isShowingDetail": some})))
    }
}

/// Every way through a family, from its first member to a last one.
fn evolutions(family: &[Value]) -> Vec<Vec<&Value>> {
    let after = |id: &Value| family.iter().filter(|one| one["evolves_from_species_id"] == *id && !id.is_null()).collect::<Vec<_>>();
    let mut lines = vec![];
    for first in family.iter().filter(|one| one["evolves_from_species_id"].is_null()) {
        for second in after(&first["id"]) {
            let thirds = after(&second["id"]);
            if thirds.is_empty() {
                lines.push(vec![first, second]);
            }
            lines.extend(thirds.into_iter().map(|third| vec![first, second, third]));
        }
    }
    lines
}

/// One entry for each group of games, newest first.
fn entries(species: &Value, groups: &Groups) -> Value {
    let mut found: Vec<(&Value, String)> = vec![];
    for entry in kit::array(&species["pokemonspeciesflavortexts"]) {
        let Some(group) = groups.of_version(&entry["version_id"]) else { continue };
        if !found.iter().any(|(known, _)| known["id"] == group["id"]) {
            found.push((group, flowing(text(entry, "flavor_text"))));
        }
    }
    found.sort_by_key(|(group, _)| std::cmp::Reverse(group["generation_id"].as_u64()));
    let rows = found.into_iter().map(|(group, words)| {
        // Number 1 is the national Pokédex, which has the same number everywhere.
        let dex = kit::array(&species["pokemondexnumbers"]).iter().rev().find(|dex| dex["pokedex"]["id"] != 1 && kit::array(&dex["pokedex"]["pokedexversiongroups"]).iter().any(|one| one["version_group_id"] == group["id"]));
        let place = dex.and_then(|dex| dex["pokedex_number"].as_u64()).map(number).unwrap_or_default();
        (generation(group), json!({"title": games(group), "note": place, "text": words}))
    });
    into_sections(rows.collect())
}

/// For each game the places where it can be met.
fn places_of(all: &[Value], groups: &Groups) -> Value {
    let mut found: Vec<(&Value, &Value, Vec<String>)> = vec![];
    for one in all {
        let Some(group) = groups.of_version(&one["version_id"]) else { continue };
        let Some(version) = kit::array(&group["versions"]).iter().find(|version| version["id"] == one["version_id"]) else { continue };
        let place = named(&one["locationarea"], "locationareanames");
        match found.iter_mut().find(|(_, known, _)| known["id"] == version["id"]) {
            Some((.., places)) if places.contains(&place) => {}
            Some((.., places)) => places.push(place),
            None => found.push((group, version, vec![place])),
        }
    }
    found.sort_by_key(|(group, version, _)| (group["generation_id"].as_u64(), version["id"].as_u64()));
    let rows = found.into_iter().map(|(group, version, places)| {
        let note = if places.len() == 1 { "1 place".into() } else { format!("{} places", places.len()) };
        (generation(group), json!({"title": named(version, "versionnames"), "note": note, "text": places.join("\n\n")}))
    });
    into_sections(rows.collect())
}

/// The moves learned in the chosen games, by the way they are learned.
fn learnset_of(screen: &mut Value, data: &Value, groups: &[Value], machines: &[Value], describe: &dyn Fn(&Value) -> (String, String), moves: &[Value]) {
    let learned = kit::array(&data["pokemonmove"]);
    let known: Vec<&Value> = groups.iter().rev().filter(|group| learned.iter().any(|one| one["version_group_id"] == group["id"])).collect();
    screen["options"] = into_sections(known.iter().map(|group| (generation(group), json!([kit::id(&group["id"]), games(group)]))).collect());
    let chosen = known.iter().find(|group| kit::id(&group["id"]) == kit::id(&screen["group"])).or(known.first());
    let Some(chosen) = chosen.map(|group| group["id"].clone()) else {
        screen["sections"] = json!([]);
        return;
    };
    let mut rows: Vec<((u8, String, u64, String), Value)> = vec![];
    for one in learned.iter().filter(|one| one["version_group_id"] == chosen) {
        let Some(taught) = moves.iter().find(|taught| taught["id"] == one["move_id"]) else { continue };
        let level = one["level"].as_u64().unwrap_or(0);
        let method = kit::array(&data["movelearnmethod"]).iter().find(|method| method["id"] == one["move_learn_method_id"]);
        let (order, way, place, note) = match one["move_learn_method_id"].as_u64() {
            Some(1) if level == 0 => (1, "On Evolution".to_owned(), 0, String::new()),
            Some(1) => (0, "By Level".to_owned(), level, format!("Level {level}")),
            Some(4) => {
                let machine = machines.iter().find(|machine| machine["move_id"] == one["move_id"] && machine["version_group_id"] == chosen).and_then(|machine| machine["machine_number"].as_u64());
                (2, "By Machine".to_owned(), machine.unwrap_or(u64::MAX), machine.map(|number| format!("TM{number:03}")).unwrap_or_default())
            }
            _ => (3, method.map(|method| named(method, "movelearnmethodnames")).unwrap_or_else(|| "Other".into()), 0, String::new()),
        };
        let (title, words) = describe(taught);
        let row = json!({"title": title, "note": note, "text": words, "move": taught});
        rows.push(((order, way, place, title), row));
    }
    rows.sort_by(|(a, _), (b, _)| a.cmp(b));
    rows.dedup_by(|(a, _), (b, _)| a == b);
    screen["sections"] = into_sections(rows.into_iter().map(|((_, way, ..), row)| (way, row)).collect());
    screen["group"] = json!(kit::id(&chosen));
}

/// Everyone who learns a move, by the way they learn it.
fn learners(data: &Value) -> Vec<Value> {
    let methods = kit::array(&data["movelearnmethod"]);
    let mut found: Vec<Value> = kit::array(&data["move"][0]["pokemonmoves"])
        .iter()
        .filter(|one| !["-totem", "-starter"].iter().any(|part| text(&one["pokemon"], "name").contains(part)))
        .map(|one| {
            let creature = &one["pokemon"];
            let form = &creature["pokemonforms"][0];
            let own = text(&form["pokemonformnames"][0], "pokemon_name");
            let title = if creature["is_default"] == true || own.is_empty() { species_name(&creature["pokemonspecy"]) } else { ui::clean_line(own, 100) };
            let method = methods.iter().find(|method| method["id"] == one["move_learn_method_id"]).map(|method| named(method, "movelearnmethodnames")).unwrap_or_else(|| "Other".into());
            json!({"title": title, "species": creature["pokemon_species_id"], "own": one["pokemon_id"], "form": form["form_name"], "method": method, "order": one["move_learn_method_id"]})
        })
        .collect();
    found.sort_by_key(|one| (one["order"].as_u64(), one["species"].as_u64(), one["own"].as_u64()));
    found
}

impl App for Dex<'_> {
    fn home(&self, payload: &Value) -> Value {
        json!({"kind": self.command, "server": true, "query": ui::clean_line(text(&payload["argumentValues"], "search"), 300)})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let opened = std::mem::replace(&mut screen["opened"], json!(true)) == true;
        let searching = screen["searching"] == true;
        if searching {
            screen["limit"] = json!(kit::ROWS);
        }
        // Only Refresh asks the server again.
        self.fill(ctx, screen, opened && !searching).await
    }

    async fn more(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["left"] != true {
            return Ok(());
        }
        screen["limit"] = json!(kit::array(&screen["rows"]).len() + kit::ROWS);
        self.fill(ctx, screen, false).await
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "pokemon" | "regional_pokedex" | "learners" => self.grid(screen, view),
            "profile" => self.profile(screen, view),
            "forms" => self.forms(screen, view),
            "entries" | "places" | "texts" | "learnset" => self.sections(screen, view),
            "prices" => self.prices(screen, view),
            _ => self.list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let value = text(&payload["formValues"], "value");
        match verb {
            "type" | "pocket" | "group" => screen[verb] = json!(value),
            "dex" => screen["dex"] = json!(value.parse::<u64>().ok()),
            "sort" => (screen["sort"], screen["seed"]) = (data, Value::Null),
            "shuffle" => screen["seed"] = json!(u64::from_str_radix(&kit::random_hex(8)?, 16).unwrap_or(1)),
            _ => return Ok(After::Redraw),
        }
        screen["limit"] = json!(kit::ROWS);
        self.fill(ctx, screen, false).await?;
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let number = |name: &str, usual: u64, most: u64| kit::number(&preferences[name]).filter(|value| *value >= 0.0 && *value <= most as f64).map_or(usual, |value| value as u64);
    let style = Some(text(preferences, "artwork")).filter(|style| !style.is_empty()).unwrap_or("official");
    let dex = Dex { command, language: number("language", 9, 20), days: number("duration", 7, 365), art: Art { style, shiny: preferences["shiny"] == true } };
    kit::serve(&dex, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three invented types: Paper beats Stone, Stone cannot touch Paper, Glue is weak against itself.
    fn types() -> Value {
        json!([
            {"id": 1, "name": "paper", "typenames": [{"name": "Paper"}], "typeefficacies": [{"damage_factor": 200, "target_type_id": 2}]},
            {"id": 2, "name": "stone", "typenames": [{"name": "Stone"}], "typeefficacies": [{"damage_factor": 0, "target_type_id": 1}, {"damage_factor": 200, "target_type_id": 2}]},
            {"id": 3, "name": "glue", "typenames": [], "typeefficacies": [{"damage_factor": 50, "target_type_id": 3}]},
        ])
    }

    fn tags(facts: &[Fact]) -> Vec<String> {
        facts.iter().filter_map(|fact| if let Fact::Tags(title, tags) = fact { Some(format!("{title}: {}", tags.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>().join(", "))) } else { None }).collect()
    }

    #[test]
    fn damage_is_multiplied() {
        let types = types();
        assert_eq!(tags(&defending(&types, &[json!(2), json!(3)], true)), ["Weaknesses: 2× Paper, 2× Stone", "Resistances: 0.5× Glue", "Immunities: ", "Normal Damage: "]);
        assert_eq!(tags(&defending(&types, &[json!(1)], false)), ["Weaknesses: ", "Resistances: ", "Immunities: Stone"]);
        assert_eq!(tags(&attacking(&types, &[json!(2), json!(3)], false)), ["Super Effective: 2× Stone", "Not Very Effective: ", "No Effect: "]);
        assert_eq!(tags(&defending(&Value::Null, &[], true)).len(), 4);
    }

    #[test]
    fn search_ignores_accents_and_signs() {
        assert!(fits("Flabebe", &["Flabébé"], None) && fits("ho oh", &["Ho-Oh"], None) && fits("", &[], None) && fits("#0025", &["x"], Some(25)));
        assert!(!fits("25", &["x"], Some(250)) && !fits("я", &["x"], None) && fits("フシギ", &["フシギダネ"], None));
    }

    #[test]
    fn texts_lose_their_line_breaks() {
        assert_eq!(flowing("It be\u{ad}\ncomes\u{c}so  big.\nЯ 😀"), "It becomes so big. Я 😀");
        assert_eq!(effect("Used in battle\n:   Catches one.\n\n    If not, nothing."), "Used in battle: Catches one.\n\nIf not, nothing.");
        assert_eq!((flowing(""), effect("")), (String::new(), String::new()));
    }

    #[test]
    fn families_branch() {
        let one = |id: u64, from: Option<u64>| json!({"id": id, "evolves_from_species_id": from});
        let family = [one(1, None), one(2, Some(1)), one(3, Some(2)), one(4, Some(2)), one(5, Some(1))];
        let ids: Vec<Vec<u64>> = evolutions(&family).iter().map(|line| line.iter().filter_map(|one| one["id"].as_u64()).collect()).collect();
        assert_eq!(ids, [vec![1, 2, 3], vec![1, 2, 4], vec![1, 5]]);
        assert!(evolutions(&family[..1]).is_empty() && evolutions(&[json!({}), json!({})]).is_empty());
    }

    #[test]
    fn a_learnset_is_ordered() {
        let group = |id: u64| json!({"id": id, "name": "g", "generation": {"name": "generation-ii"}, "versions": [{"name": "old"}, {"name": "new"}]});
        let learned = |id: u64, method: u64, level: u64| json!({"move_id": id, "version_group_id": 7, "move_learn_method_id": method, "level": level});
        let data = json!({"pokemonmove": [learned(1, 4, 0), learned(2, 1, 9), learned(1, 1, 3), learned(1, 1, 3), learned(2, 1, 0), learned(99, 1, 1), learned(2, 2, 0)], "movelearnmethod": [{"id": 2, "name": "egg"}]});
        let moves = [json!({"id": 1, "name": "fold"}), json!({"id": 2, "name": "cut-out"})];
        let mut screen = json!({"group": "unknown"});
        learnset_of(&mut screen, &data, &[group(6), group(7)], &[json!({"move_id": 1, "version_group_id": 7, "machine_number": 5})], &|one| (named(one, "movenames"), String::new()), &moves);
        let shown: Vec<String> = kit::array(&screen["sections"]).iter().map(|one| format!("{}: {}", text(one, "title"), kit::array(&one["rows"]).iter().map(|row| format!("{} {}", text(row, "title"), text(row, "note"))).collect::<Vec<_>>().join(", "))).collect();
        assert_eq!(shown, ["By Level: Fold Level 3, Cut Out Level 9", "On Evolution: Cut Out ", "By Machine: Fold TM005", "Egg: Cut Out "]);
        assert_eq!((&screen["group"], &screen["options"][0]["rows"]), (&json!("7"), &json!([["7", "Old & New"]])));
        learnset_of(&mut screen, &Value::Null, &[], &[], &|_| Default::default(), &[]);
        assert_eq!(screen["sections"], json!([]));
    }

    #[test]
    fn mixing_keeps_everyone() {
        let mut order: Vec<u64> = (1..=100).collect();
        order.sort_by_key(|id| mixed(7, *id));
        assert_ne!(order, (1..=100).collect::<Vec<_>>());
        order.sort_unstable();
        assert_eq!(order, (1..=100).collect::<Vec<_>>());
    }
}
