//! Headlines of the German news service tagesschau, one public feed per section.
use crate::{feed::{self, Entry}, markup, shared::{self, Board, ACTION, REFRESH, RUN}};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const SITE: &str = "https://www.tagesschau.de/";
const FIRST: &str = "main";
/// The key under which the last section is remembered.
const SECTION: &str = "tagesschau-section";

/// Group, then value, name and path of each section.
type Group = (&'static str, &'static [(&'static str, &'static str, &'static str)]);
const SECTIONS: &[Group] = &[
    (
        "Überblick",
        &[
            ("main", "Alle Meldungen", "infoservices/alle-meldungen-100"),
            ("homepage", "Startseite", "index"),
        ],
    ),
    (
        "Inland",
        &[
            ("inland", "Inland gesamt", "inland/index"),
            ("innenpolitik", "Innenpolitik", "inland/innenpolitik/index"),
            ("gesellschaft", "Gesellschaft", "inland/gesellschaft/index"),
            ("regional", "Regional", "inland/regional/index"),
            ("baden-wuerttemberg", "Baden-Württemberg", "inland/regional/badenwuerttemberg/index"),
            ("bayern", "Bayern", "inland/regional/bayern/index"),
            ("berlin", "Berlin", "inland/regional/berlin/index"),
            ("brandenburg", "Brandenburg", "inland/regional/brandenburg/index"),
            ("bremen", "Bremen", "inland/regional/bremen/index"),
            ("hamburg", "Hamburg", "inland/regional/hamburg/index"),
            ("hessen", "Hessen", "inland/regional/hessen/index"),
            ("mecklenburg-vorpommern", "Mecklenburg-Vorpommern", "inland/regional/mecklenburgvorpommern/index"),
            ("niedersachsen", "Niedersachsen", "inland/regional/niedersachsen/index"),
            ("nordrhein-westfalen", "Nordrhein-Westfalen", "inland/regional/nordrheinwestfalen/index"),
            ("rheinland-pfalz", "Rheinland-Pfalz", "inland/regional/rheinlandpfalz/index"),
            ("saarland", "Saarland", "inland/regional/saarland/index"),
            ("sachsen", "Sachsen", "inland/regional/sachsen/index"),
            ("sachsen-anhalt", "Sachsen-Anhalt", "inland/regional/sachsenanhalt/index"),
            ("schleswig-holstein", "Schleswig-Holstein", "inland/regional/schleswigholstein/index"),
            ("thueringen", "Thüringen", "inland/regional/thueringen/index"),
        ],
    ),
    (
        "Ausland",
        &[
            ("ausland", "Ausland gesamt", "ausland/index"),
            ("europa", "Europa", "ausland/europa/index"),
            ("amerika", "Amerika", "ausland/amerika/index"),
            ("afrika", "Afrika", "ausland/afrika/index"),
            ("asien", "Asien", "ausland/asien/index"),
            ("ozeanien", "Ozeanien", "ausland/ozeanien/index"),
        ],
    ),
    (
        "Wirtschaft",
        &[
            ("wirtschaft", "Wirtschaft gesamt", "wirtschaft/index"),
            ("finanzen", "Finanzen", "wirtschaft/finanzen/index"),
            ("unternehmen", "Unternehmen", "wirtschaft/unternehmen/index"),
            ("verbraucher", "Verbraucher", "wirtschaft/verbraucher/index"),
            ("technologien", "Technologien", "wirtschaft/technologie/index"),
            ("weltwirtschaft", "Weltwirtschaft", "wirtschaft/weltwirtschaft/index"),
            ("konjunktur", "Konjunktur", "wirtschaft/konjunktur/index"),
        ],
    ),
    (
        "Wissen",
        &[
            ("wissen", "Wissen gesamt", "wissen/index"),
            ("gesundheit", "Gesundheit", "wissen/gesundheit/index"),
            ("klima-umwelt", "Klima und Umwelt", "wissen/klima/index"),
            ("forschung", "Forschung", "wissen/forschung/index"),
            ("technologie", "Technologie", "wissen/technologie/index"),
        ],
    ),
    (
        "Recherche",
        &[
            ("faktenfinder", "Faktenfinder", "faktenfinder/index"),
            ("investigativ", "Investigativ", "investigativ/index"),
        ],
    ),
];

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => *state = json!({"section": shared::recall(ctx, SECTION).await}),
        REFRESH => {}
        ACTION => match ui::route(state, payload) {
            Some((verb, _)) if verb == "section" => {
                let section = shared::chosen(payload);
                if address(&section).is_none() || section == ui::text(state, "section") {
                    return Ok(draw(state));
                }
                *state = json!({"section": section});
                shared::remember(ctx, SECTION, section).await;
            }
            Some((verb, data)) if verb != "refresh" => {
                return shared::common(ctx, &verb, &data).await.unwrap_or_else(|| Ok(sdk::unchanged()));
            }
            Some(_) => {}
            None => return Ok(draw(state)),
        },
        _ => return Ok(sdk::unchanged()),
    }
    if address(ui::text(state, "section")).is_none() {
        state["section"] = json!(FIRST);
    }
    let url = address(ui::text(state, "section")).ok_or("Unknown section")?;
    let loaded = feed::load(&url, 6 * 1024 * 1024).await;
    shared::keep(state, loaded.map(|news| news.iter().map(story).collect()))?;
    Ok(draw(state))
}

fn address(section: &str) -> Option<String> {
    let mut all = SECTIONS.iter().flat_map(|(_, sections)| sections.iter());
    all.find(|(value, ..)| *value == section).map(|(.., path)| format!("{SITE}{path}~rss2.xml"))
}

fn story(entry: &Entry) -> Value {
    json!({
        "title": entry.title,
        "link": entry.link,
        "published": entry.published,
        "summary": shared::shorten(&markup::markdown(entry.html()), 4000),
    })
}

fn draw(state: &mut Value) -> Value {
    let mut view = View::default();
    let groups = SECTIONS.iter().map(|(group, sections)| {
        let items = sections.iter().map(|(value, name, _)| shared::menu_item(value, name)).collect();
        ui::node("List.Dropdown.Section", json!({"title": group}), items)
    });
    let menu = shared::menu(&mut view, "Section", ui::text(state, "section"), "section", groups.collect());
    let look = Board {
        title: "Tagesschau",
        placeholder: "Filter headlines",
        icon: "🗞️",
        failed: "Could not load the headlines",
        empty: ("No headlines", "This section has no headlines right now. Choose another one in the menu."),
    };
    let news = state["data"].take();
    let reply = shared::board(state, view, &look, Some(menu), &shared::list(&news).iter().collect::<Vec<_>>());
    state["data"] = news;
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_section_has_its_own_feed() {
        let values: Vec<_> = SECTIONS.iter().flat_map(|(_, all)| all.iter().map(|(value, ..)| *value)).collect();
        let mut feeds: Vec<_> = values.iter().map(|value| address(value).unwrap()).collect();
        assert_eq!(feeds.len(), 42);
        feeds.sort();
        feeds.dedup();
        assert_eq!(feeds.len(), 42);
        assert_eq!(address("main").unwrap(), "https://www.tagesschau.de/infoservices/alle-meldungen-100~rss2.xml");
        assert_eq!(address("klima-umwelt").unwrap(), "https://www.tagesschau.de/wissen/klima/index~rss2.xml");
        assert_eq!(address("Mars"), None);
    }
}
