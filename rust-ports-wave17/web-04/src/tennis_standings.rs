//! Tennis Standings: the live and the race rankings of ATP and WTA from tennisranks.bieda.it.
use crate::{
    kit::{self, fact, mark, text, After, App, Fact, Fault, Page, Row, View},
    net::Service,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

const GRAY: &str = "secondarytext";
/// So many players take part in the finals at the end of the season.
const FINALISTS: i64 = 8;

/// The three letters that sport uses for a country, the two letters of its flag, and its name.
/// Players from Belarus and Russia play without a flag.
const COUNTRIES: &str = "AFG AF Afghanistan;ALB AL Albania;ALG DZ Algeria;AND AD Andorra;AGO AO Angola;ANG AO Angola;ANT AG Antigua & Barbuda;ARG AR Argentina;\
ARM AM Armenia;ARU AW Aruba;AUS AU Australia;AUT AT Austria;AZE AZ Azerbaijan;BAH BS Bahamas;BRN BH Bahrain;BAN BD Bangladesh;BAR BB Barbados;BLR -- Belarus;\
BEL BE Belgium;BLZ BZ Belize;BIZ BZ Belize;BEN BJ Benin;BER BM Bermuda;BHU BT Bhutan;BOL BO Bolivia;BIH BA Bosnia & Herzegovina;BOT BW Botswana;BRA BR Brazil;\
IVB VG British Virgin Islands;BRU BN Brunei Darussalam;BUL BG Bulgaria;BUR BF Burkina Faso;BDI BI Burundi;CAM KH Cambodia;CMR CM Cameroon;CAN CA Canada;\
CPV CV Cape Verde;CAY KY Cayman Islands;CAF CF Central African Republic;TCH TD Chad;CHA TD Chad;CHI CL Chile;CHN CN China;COL CO Colombia;COM KM Comoros;\
CGO CG Congo;COD CD Congo, Democratic Republic;COK CK Cook Islands;CRC CR Costa Rica;CIV CI Côte d'Ivoire;CRO HR Croatia;CUB CU Cuba;CYP CY Cyprus;\
CZE CZ Czech Republic;DEN DK Denmark;DJI DJ Djibouti;DMA DM Dominica;DOM DO Dominican Republic;ECU EC Ecuador;EGY EG Egypt;ESA SV El Salvador;\
GEQ GQ Equatorial Guinea;ERI ER Eritrea;EST EE Estonia;ESW SZ Eswatini;ETH ET Ethiopia;FAR FO Faroe Islands;FIJ FJ Fiji;FIN FI Finland;FRA FR France;\
GAB GA Gabon;GAM GM Gambia;GEO GE Georgia;GER DE Germany;GHA GH Ghana;GRE GR Greece;GRN GD Grenada;GUM GU Guam;GUA GT Guatemala;GUI GN Guinea;\
GBR GB Great Britain;GBS GW Guinea-Bissau;GUY GY Guyana;HAI HT Haiti;HON HN Honduras;HKG HK Hong Kong;HUN HU Hungary;ISL IS Iceland;IND IN India;\
INA ID Indonesia;IRI IR Iran;IRQ IQ Iraq;IRL IE Ireland;ISR IL Israel;ITA IT Italy;JAM JM Jamaica;JPN JP Japan;JOR JO Jordan;KAZ KZ Kazakhstan;KEN KE Kenya;\
PRK KP North Korea;KOR KR South Korea;KOS XK Kosovo;KUW KW Kuwait;KGZ KG Kyrgyzstan;LAO LA Laos;LAT LV Latvia;LBN LB Lebanon;LIB LB Lebanon;LBR LR Liberia;\
LBA LY Libya;LIE LI Liechtenstein;LTU LT Lithuania;LUX LU Luxembourg;MAC MO Macao;MAD MG Madagascar;MAW MW Malawi;MAS MY Malaysia;MDV MV Maldives;MLI ML Mali;\
MLT MT Malta;MHL MH Marshall Islands;MTN MR Mauritania;MRI MU Mauritius;MEX MX Mexico;FSM FM Micronesia;MDA MD Moldova;MON MC Monaco;MGL MN Mongolia;\
MNE ME Montenegro;MAR MA Morocco;MOZ MZ Mozambique;MYA MM Myanmar;NAM NA Namibia;NMI MP Northern Mariana Islands;NRU NR Nauru;NEP NP Nepal;NED NL Netherlands;\
AHO NL Netherlands Antilles;NZL NZ New Zealand;NCA NI Nicaragua;NIG NE Niger;NGR NG Nigeria;NIR GB Northern Ireland;MKD MK North Macedonia;NOR NO Norway;\
OMA OM Oman;PAK PK Pakistan;PLW PW Palau;PLE PS Palestine;PAN PA Panama;PNG PG Papua New Guinea;PAR PY Paraguay;PER PE Peru;PHI PH Philippines;POL PL Poland;\
POR PT Portugal;PUR PR Puerto Rico;QAT QA Qatar;ROU RO Romania;RUS -- Russia;RWA RW Rwanda;SKN KN Saint Kitts & Nevis;LCA LC Saint Lucia;\
VIN VC Saint Vincent & the Grenadines;SAM WS Samoa;SMR SM San Marino;STP ST São Tomé & Príncipe;KSA SA Saudi Arabia;SEN SN Senegal;SRB RS Serbia;\
SEY SC Seychelles;SLE SL Sierra Leone;SIN SG Singapore;SGP SG Singapore;SVK SK Slovakia;SLO SI Slovenia;SOL SB Solomon Islands;SOM SO Somalia;\
RSA ZA South Africa;SSD SS South Sudan;ESP ES Spain;SRI LK Sri Lanka;SDN SD Sudan;SUD SD Sudan;SUR SR Suriname;SWE SE Sweden;SUI CH Switzerland;SYR SY Syria;\
TPE TW Taiwan;TWN TW Taiwan;TJK TJ Tajikistan;TAN TZ Tanzania;THA TH Thailand;TLS TL Timor-Leste;TOG TG Togo;TGA TO Tonga;TTO TT Trinidad & Tobago;\
TUN TN Tunisia;TUR TR Turkey;TKM TM Turkmenistan;TCA TC Turks & Caicos Islands;TUV TV Tuvalu;UGA UG Uganda;UKR UA Ukraine;UAE AE United Arab Emirates;\
USA US United States;URU UY Uruguay;UZB UZ Uzbekistan;VAN VU Vanuatu;VEN VE Venezuela;VIE VN Vietnam;ISV VI Virgin Islands, US;YEM YE Yemen;ZAM ZM Zambia;\
ZIM ZW Zimbabwe";

/// The flag and the name of a country.
fn country(code: &str) -> (String, &'static str) {
    let known = COUNTRIES.split(';').find_map(|line| {
        let (sport, rest) = line.split_once(' ')?;
        (sport == code).then(|| rest.split_once(' ')).flatten()
    });
    let Some((letters, name)) = known else { return ("🏳️".into(), "Unknown") };
    // A flag is written as the two letters of the country in a special alphabet.
    let flag: Option<String> = letters.bytes().map(|b| char::from_u32(0x1F1E6 + u32::from(b.checked_sub(b'A')?))).collect();
    (flag.unwrap_or_else(|| "🏳️".into()), name)
}

/// Small letters without accents.
fn folded(name: &str) -> String {
    name.trim().to_lowercase().nfd().filter(|c| !is_combining_mark(*c)).collect()
}

/// `+3`, `-2`, `0`
fn signed(number: i64) -> String {
    if number > 0 { format!("+{number}") } else { number.to_string() }
}

fn trend(number: i64) -> &'static str {
    match number {
        0 => GRAY,
        1.. => "green",
        _ => "red",
    }
}

/// What the list needs to know about a player. Somebody without a name or a place is left out.
fn player(raw: &Value) -> Option<Value> {
    let (name, ranking) = (ui::clean_line(text(raw, "name"), 200), raw["ranking"].as_i64()?);
    let mut kept = json!({"name": name, "ranking": ranking, "country": ui::clean_line(text(raw, "country"), 10), "currentTournament": ui::clean_line(text(raw, "currentTournament"), 200)});
    let fields = kept.as_object_mut()?;
    for key in ["id", "age", "points", "careerHigh", "countryRank", "rankingChange", "pointsChange", "next", "max"] {
        fields.insert(key.into(), json!(raw[key].as_i64()));
    }
    (!name.is_empty()).then_some(kept)
}

struct Tennis;

fn title(screen: &Value) -> String {
    let kind = if screen["path"].as_str().is_some_and(|path| path.starts_with("race")) { "Race" } else { "Live" };
    format!("{} {kind} Rankings", if screen["path"].as_str().is_some_and(|path| path.ends_with("wta")) { "WTA" } else { "ATP" })
}

fn is_race(screen: &Value) -> bool {
    text(screen, "path").starts_with("race")
}

fn facts(player: &Value) -> Vec<Fact> {
    let (flag, name) = country(text(player, "country"));
    let number = |key: &str| player[key].as_i64().map_or("-".to_owned(), |number| number.to_string());
    let change = |key: &str| player[key].as_i64().unwrap_or(0);
    let best = |good: bool| if good { "yellow" } else { GRAY };
    let mut facts = vec![
        fact(text(player, "name"), format!("{name} {flag}")),
        fact("Age", number("age")),
        fact("Points", number("points")),
        Fact::Line,
        mark("Current ranking", number("ranking"), GRAY),
    ];
    if player["careerHigh"].is_number() {
        facts.push(mark("Career high", number("careerHigh"), best(player["careerHigh"] == player["ranking"])));
    }
    facts.extend([
        mark("Country rank", number("countryRank"), best(player["countryRank"] == 1)),
        Fact::Line,
        mark("Ranking change from previous release", signed(change("rankingChange")), trend(change("rankingChange"))),
        mark("Points change from previous release", signed(change("pointsChange")), trend(change("pointsChange"))),
        Fact::Line,
        fact("Current tournament", if text(player, "currentTournament").is_empty() { "-" } else { text(player, "currentTournament") }),
        fact("Points after winning the next match", number("next")),
        fact("Points after winning the tournament", number("max")),
    ]);
    facts
}

/// Whether the search or the menu hides somebody.
fn narrowed(screen: &Value) -> bool {
    !text(screen, "query").trim().is_empty() || !matches!(text(screen, "country"), "" | "all")
}

impl App for Tennis {
    fn home(&self, payload: &Value) -> Value {
        let path = match text(payload, "command") {
            "atp-race" => "race/atp",
            "wta-race" => "race/wta",
            "wta-live-rankings" => "live-ranking/wta",
            _ => "live-ranking/atp",
        };
        json!({"local": true, "path": path, "country": "all", "details": false})
    }

    async fn load(&self, _ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let service = Service { name: "tennisranks.bieda.it", reason: |_| None, secret: String::new() };
        let address = format!("https://tennisranks.bieda.it/{}", text(screen, "path"));
        let answer = service.read(|| web::Request::get(&address)).await?;
        let players: Vec<Value> = answer.as_array().ok_or_else(|| service.strange())?.iter().filter_map(player).take(5000).collect();
        if players.is_empty() && !kit::array(&answer).is_empty() {
            return Err(service.strange());
        }
        screen["rows"] = players.into();
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let mut codes: Vec<&str> = kit::array(&screen["rows"]).iter().map(|player| text(player, "country")).collect();
        codes.sort_unstable();
        codes.dedup();
        let mut found: Vec<(&str, String, &str)> = codes.into_iter().map(|code| (country(code), code)).map(|((flag, name), code)| (name, flag, code)).collect();
        found.sort();
        let mut options = kit::options(&[("all", "🌍 All countries")]);
        options.extend(found.into_iter().map(|(name, flag, code)| (code.to_owned(), if name == "Unknown" { format!("{flag} {name} ({code})") } else { format!("{flag} {name}") })));
        Some(kit::Choice { tooltip: "Select country", key: "country", selected: text(screen, "country"), reload: false, keep: None }.build(view, &options))
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let title = title(screen);
        let (query, chosen, details) = (folded(text(screen, "query")), text(screen, "country"), screen["details"] == true);
        let (found, more) = kit::chosen(screen, |player| folded(text(player, "name")).contains(&query) && (chosen == "all" || text(player, "country") == chosen));
        let mut rows = vec![];
        for player in found {
            let mut actions = vec![view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null)];
            if narrowed(screen) {
                actions.push(view.action("Show Player in Ranking", "find", player.clone()));
            }
            actions.push(kit::refresh(view));
            let mut accessories = vec![];
            if !details {
                if is_race(screen) && player["ranking"].as_i64().is_some_and(|place| place <= FINALISTS) {
                    accessories.push(kit::tag("Q", "yellow"));
                }
                if let Some(change) = player["pointsChange"].as_i64().filter(|change| *change != 0) {
                    accessories.push(kit::tag(signed(change), trend(change)));
                }
                accessories.push(kit::note(player["points"].as_i64().map_or("-".into(), |points| points.to_string())));
            }
            let change = player["rankingChange"].as_i64().filter(|change| *change != 0).map(signed).unwrap_or_default();
            let line = format!("{}. {} {}", player["ranking"], country(text(player, "country")).0, text(player, "name"));
            // The place alone is not enough: the service gives some of them twice.
            let id = format!("{}-{}-{}", player["ranking"], player["id"], text(player, "name"));
            let mut item = Row { id: &id, title: &line, subtitle: &change, accessories, actions, ..Row::default() }.build();
            if details {
                kit::aside(&mut item, "", &facts(player));
            }
            rows.push(item);
        }
        let rows = if rows.is_empty() {
            let again = kit::refresh(view);
            vec![ui::empty("List.EmptyView", "No Players Found", "Try another name or another country.", &[again])]
        } else {
            vec![ui::section(&title, rows)]
        };
        let mut props = kit::searched("Search player", screen, more);
        props["isShowingDetail"] = json!(details);
        Page::new(title, kit::list(rows, props))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "details" => screen["details"] = json!(screen["details"] != true),
            // The whole list again, down to this player. The app keeps the row selected.
            "find" => {
                let place = kit::array(&screen["rows"]).iter().position(|player| *player == data).ok_or_else(Fault::unknown)?;
                screen["query"] = json!("");
                screen["country"] = json!("all");
                screen["shown"] = json!((place + 1).max(kit::ROWS));
            }
            _ => return Err(Fault::unknown()),
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Tennis, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countries_have_a_flag_and_a_name() {
        assert_eq!(country("SUI"), ("🇨🇭".into(), "Switzerland"));
        assert_eq!(country("CIV").1, "Côte d'Ivoire");
        assert_eq!(country("RUS"), ("🏳️".into(), "Russia"));
        for strange in ["", "XXX", "sui", "SUI CH", "Ж"] {
            assert_eq!(country(strange), ("🏳️".into(), "Unknown"), "{strange}");
        }
        for line in COUNTRIES.split(';') {
            let parts: Vec<&str> = line.splitn(3, ' ').collect();
            assert!(parts.len() == 3 && parts[0].len() == 3 && parts[1].len() == 2 && !parts[2].starts_with(' '), "{line}");
        }
    }

    #[test]
    fn names_are_found_without_accents() {
        assert_eq!(folded(" Björn ŠVĀRCS "), "bjorn svarcs");
        assert_eq!(folded("Ёлкин 🎾"), "елкин 🎾");
        assert!(folded(&"é".repeat(10_000)).chars().all(|c| c == 'e'));
    }

    #[test]
    fn players_need_a_name_and_a_place() {
        let kept = player(&json!({"id": 4, "ranking": 2, "name": "A\nB", "points": "many", "country": null})).unwrap();
        assert_eq!((&kept["name"], &kept["points"], &kept["country"]), (&json!("A B"), &Value::Null, &json!("")));
        for bad in [json!({"ranking": 1}), json!({"name": "A"}), json!({"name": "A", "ranking": "1"}), json!(3), Value::Null] {
            assert_eq!(player(&bad), None, "{bad}");
        }
        assert_eq!([signed(3), signed(0), signed(-3)], ["+3", "0", "-3"]);
        assert_eq!([trend(3), trend(0), trend(-3)], ["green", GRAY, "red"]);
    }
}
