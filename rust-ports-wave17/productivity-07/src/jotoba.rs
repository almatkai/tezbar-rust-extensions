//! Jotoba: words and kanji of the Japanese dictionary jotoba.de.
use crate::kit::{self, array, note, strings, text, After, App, Fact, Fault, Page, Row, Setup, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const SITE: &str = "https://jotoba.de";

/// Names of the parts of speech that the service sends: group, kind, long and short form, and the
/// Japanese word inside them in Latin letters and in kana.
const PARTS: [(&str, &str, &str, &str, &str, &str); 34] = [
    ("Noun", "Normal", "Noun", "N.", "", ""),
    ("Noun", "Adverbial", "Adverbial noun", "Adv. n.", "", ""),
    ("Noun", "Prefix", "Noun prefix", "Pref. (n.)", "", ""),
    ("Noun", "Suffix", "Noun suffix", "Suff. (n.)", "", ""),
    ("Noun", "Temporal", "Temporal noun", "Temp. n.", "", ""),
    ("Adjective", "PreNounVerb", "Word describing a noun", "Desc. noun", "", ""),
    ("Adjective", "Keiyoushi", "I adjective", "I adj.", "I", "い"),
    ("Adjective", "KeiyoushiYoiIi", "I adjective, inflected like いい", "I adj. (いい)", "I", "い"),
    ("Adjective", "Ku", "Ku adjective", "Ku adj.", "Ku", "く"),
    ("Adjective", "Na", "Na adjective", "Na adj.", "Na", "な"),
    ("Adjective", "Nari", "Formal na adjective", "Formal na adj.", "na", "な"),
    ("Adjective", "No", "No adjective", "No adj.", "No", "の"),
    ("Adjective", "PreNoun", "Pre-noun adjective", "Pre-n. adj.", "", ""),
    ("Adjective", "Shiku", "Shiku adjective", "Shiku adj.", "Shiku", "しく"),
    ("Adjective", "Taru", "Taru adjective", "Taru adj.", "Taru", "たる"),
    ("Verb", "Unspecified", "Verb of unknown kind", "Unspec. v.", "", ""),
    ("Verb", "Intransitive", "Intransitive verb", "Intrans. v.", "", ""),
    ("Verb", "Transitive", "Transitive verb", "Trans. v.", "", ""),
    ("Verb", "Ichidan", "Ichidan verb", "Ichidan v.", "Ichidan", "一段"),
    ("Verb", "IchidanZuru", "Ichidan zuru verb", "Ichidan zuru v.", "Ichidan zuru", "一段 ずる"),
    ("Verb", "IchidanKureru", "Ichidan kureru verb", "Ichidan kureru v.", "Ichidan kureru", "一段 くれる"),
    ("Verb", "Kuru", "Kuru verb", "Kuru v.", "Kuru", "くる"),
    ("Irregular", "Nu", "Irregular nu verb", "Nu v.", "nu", "ぬ"),
    ("Irregular", "Ru", "Irregular ru verb", "Ru v.", "ru", "る"),
    ("Irregular", "NounOrAuxSuru", "Noun taking suru", "Suru n.", "suru", "する"),
    ("Irregular", "Suru", "Suru verb", "Suru v.", "Suru", "する"),
    ("Irregular", "SuruSpecial", "Special suru verb", "Sp. suru v.", "suru", "する"),
    ("Irregular", "Su", "Irregular su verb", "Su v.", "su", "す"),
    ("", "AuxilaryVerb", "Auxiliary", "Aux.", "", ""),
    ("", "Conjungation", "Conjunction", "Conj.", "", ""),
    ("", "Sfx", "Sound effect", "Sfx.", "", ""),
    ("", "Expr", "Expression", "Expr.", "", ""),
    ("", "Interjection", "Interjection", "Interj.", "", ""),
    ("", "Counter", "Counter", "Count.", "", ""),
];

/// Endings of Godan verbs.
const GODAN: [(&str, &str, &str); 14] = [
    ("Bu", "bu", "ぶ"), ("Gu", "gu", "ぐ"), ("Ku", "ku", "く"), ("Mu", "mu", "む"), ("Nu", "nu", "ぬ"), ("Ru", "ru", "る"), ("Su", "su", "す"),
    ("Tsu", "tsu", "つ"), ("U", "u", "う"), ("Aru", "aru", "ある"), ("USpecial", "u, special", "う, special"), ("Uru", "uru", "うる"),
    ("RuIrreg", "ru, irregular", "る, irregular"), ("IkuYuku", "iku/yuku", "いく/ゆく"),
];

/// `style` is `long`, `short`, `klong` or `kshort`; the last two write Japanese words in kana.
fn part_of_speech(part: &Value, style: &str) -> String {
    let short = matches!(style, "short" | "kshort");
    let kana = style.starts_with('k');
    let member = part.as_object().and_then(|object| object.iter().next());
    let (group, kind) = match (part.as_str(), member) {
        (Some(name), _) => ("", name),
        (None, Some((group, Value::String(kind)))) => (group.as_str(), kind.as_str()),
        (None, Some((_, Value::Object(inner)))) => match inner.iter().next() {
            Some((group, kind)) => (group.as_str(), kind.as_str().unwrap_or_default()),
            None => return String::new(),
        },
        _ => return String::new(),
    };
    if group == "Godan" {
        let (_, latin, own) = GODAN.iter().find(|(name, ..)| *name == kind).unwrap_or(&("", "", ""));
        let (name, ending) = if kana { ("五段", own) } else { ("Godan", latin) };
        return match (short, ending.is_empty()) {
            (_, true) => format!("{name} {}", if short { "v." } else { "verb" }),
            (true, _) => format!("{name} {ending} v."),
            (false, _) => format!("{name} verb ending in {ending}"),
        };
    }
    let Some((_, _, long, brief, latin, own)) = PARTS.iter().find(|(g, k, ..)| *g == group && *k == kind) else {
        // Adverb, Prefix, Particle and whatever the service adds one day.
        return ui::clean_line(if kind.is_empty() { group } else { kind }, 60);
    };
    let shown = if short { brief } else { long };
    if !kana || latin.is_empty() {
        return (*shown).to_owned();
    }
    let start = latin.get(..1).unwrap_or_default().to_uppercase() + latin.get(1..).unwrap_or_default();
    if shown.starts_with(&start) { shown.replacen(&start, own, 1) } else { shown.replacen(latin, own, 1) }
}

fn parts(sense: &Value, style: &str) -> Vec<String> {
    array(&sense["pos"]).iter().map(|part| part_of_speech(part, style)).filter(|part| !part.is_empty()).collect()
}

fn readings(value: &Value) -> Vec<String> {
    strings(value).iter().map(|reading| ui::clean_line(reading, 100).replacen('.', "・", 1).replacen('-', "〜", 1)).collect()
}

fn escaped(value: &str) -> String {
    ui::escape_markdown(&ui::clean_line(value, 1000))
}

/// Name for searching: kanji when there is one.
fn term(word: &Value) -> &str {
    let kanji = text(&word["reading"], "kanji");
    if kanji.is_empty() { text(&word["reading"], "kana") } else { kanji }
}

fn accent(word: &Value) -> String {
    array(&word["pitch"]).iter().map(|p| {
        let part = escaped(text(p, "part"));
        if p["high"] == true { format!("↗{part}↘") } else { part }
    }).collect()
}

/// Meanings in another language than English come one by one; they are put together at the end.
fn senses(word: &Value) -> Vec<Value> {
    let mut english = vec![];
    let mut other: Option<Value> = None;
    for sense in array(&word["senses"]) {
        if text(sense, "language") == "English" {
            english.push(sense.clone());
        } else if let Some(all) = other.as_mut().and_then(|first| first["glosses"].as_array_mut()) {
            all.extend(array(&sense["glosses"]).iter().cloned());
        } else {
            let mut first = json!({"language": text(sense, "language"), "pos": sense["pos"]});
            first["glosses"] = json!(array(&sense["glosses"]));
            other = Some(first);
        }
    }
    english.extend(other);
    english
}

struct Jotoba(Setup);

impl Jotoba {
    /// Results on the left and their details on the right, as chosen in the settings.
    fn beside(&self) -> bool {
        self.0.text("showDetailsInList") != "details"
    }

    fn language(&self) -> &str {
        Some(self.0.text("userLanguage")).filter(|l| !l.is_empty()).unwrap_or("English")
    }

    fn titles(&self) -> (&'static str, &'static str) {
        match self.0.text("kanjiDetailsTitleDisplayType") {
            "short" => ("ON", "KUN"),
            "romaji" => ("ONYOMI", "KUNYOMI"),
            _ => ("ON READINGS", "KUN READINGS"),
        }
    }

    async fn ask(&self, kind: &str, query: &str) -> Result<Value, Fault> {
        let body = json!({"query": query, "no_english": !self.0.flag("useEnglishFallback"), "language": self.language()});
        let reply = kit::read(|| Request::post(format!("{SITE}/api/search/{kind}"), body.clone())).await?;
        kit::judge(reply, "Jotoba")
    }

    fn meanings(&self, word: &Value) -> String {
        let blocks: Vec<String> = senses(word).iter().map(|sense| {
            let language = text(sense, "language");
            let names = parts(sense, self.0.text("detailsPosDisplayType")).join(" ・ ");
            let only = self.language() != "English" && language == self.language() && !self.0.flag("useEnglishFallback");
            let title = if only { "## Definitions".to_owned() } else { format!("### {}", escaped(if names.is_empty() { language } else { &names })) };
            let glosses: Vec<String> = strings(&sense["glosses"]).iter().map(|gloss| format!("- {}", escaped(gloss))).collect();
            format!("{title}\n\n{}", glosses.join("\n"))
        }).collect();
        blocks.join("\n\n")
    }

    fn word(&self, word: &Value, mark: bool) -> String {
        let (kanji, kana) = (text(&word["reading"], "kanji"), text(&word["reading"], "kana"));
        let name = if kanji.is_empty() || kanji == kana { escaped(kana) } else { format!("{}【{}】", escaped(kanji), escaped(kana)) };
        let common = if mark && word["common"] == true { "🟢 " } else { "" };
        [format!("# {common}{name}"), accent(word), self.meanings(word)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n")
    }

    fn row_of_word(&self, place: usize, word: &Value, view: &mut View) -> Value {
        let (kanji, kana) = (text(&word["reading"], "kanji"), text(&word["reading"], "kana"));
        let mut ids = vec![view.action("View Details", "push", json!({"kind": "word", "word": word}))];
        ids.push(view.action("Open Search Results on Jotoba.de", "open", page(term(word))));
        ids.push(kit::refresh(view));
        let mut accessories = vec![];
        if !self.beside() {
            let english = self.0.flag("useEnglishFallback") && self.language() != "English";
            let brief: Vec<String> = array(&word["senses"]).iter().filter(|sense| !english || text(sense, "language") == "English").map(|sense| {
                let (names, glosses) = (parts(sense, self.0.text("posDisplayType")).join("・"), strings(&sense["glosses"]).join("; "));
                if names.is_empty() { glosses } else { format!("【{names}】{glosses}") }
            }).collect();
            accessories.push(note(ui::clean_line(&brief.join(" "), 160)));
        }
        let icon = if word["common"] == true { kit::icon("dot", "green") } else { Value::Null };
        let mut row = Row { id: &format!("word-{place}"), title: term(word), subtitle: if kanji.is_empty() { "" } else { kana }, icon, accessories, actions: ids }.build();
        if self.beside() {
            kit::aside(&mut row, &self.word(word, false), vec![]);
        }
        row
    }

    fn row_of_kanji(&self, place: usize, kanji: &Value, view: &mut View) -> Value {
        let literal = text(kanji, "literal");
        let (on, kun) = (readings(&kanji["onyomi"]), readings(&kanji["kunyomi"]));
        let titles = self.titles();
        let mut ids = vec![view.action("See More", "push", json!({"kind": "kanji", "kanji": kanji}))];
        ids.push(view.action("Open Search Results on Jotoba.de", "open", page(literal)));
        ids.push(kit::refresh(view));
        let subtitle: Vec<String> = [(titles.0, &on), (titles.1, &kun)].iter().filter(|(_, all)| !all.is_empty()).map(|(title, all)| format!("{title}: {}", all.join(", "))).collect();
        let facts = [("stroke_count", "🖌 "), ("jlpt", "JLPT N"), ("grade", "🎓 ")];
        let facts: Vec<String> = facts.iter().filter_map(|(key, label)| Some(format!("{label}{}", kanji[*key].as_u64().filter(|n| *n > 0)?))).collect();
        let subtitle = if self.beside() { String::new() } else { subtitle.join("  ") };
        let mut row = Row { id: &format!("kanji-{place}"), title: literal, subtitle: &subtitle, accessories: vec![note(facts.join("・"))], actions: ids, ..Row::default() }.build();
        if self.beside() {
            let picture = format!("# {}\n\n![Stroke order]({SITE}/resource/kanji/frames/{})", escaped(literal), encode_component(literal));
            kit::aside(&mut row, &picture, vec![Fact::Tags(titles.0, on), Fact::Tags(titles.1, kun)]);
        }
        row
    }

    fn kanji(&self, kanji: &Value) -> String {
        let mut out = format!("# {}\n", escaped(text(kanji, "literal")));
        for (key, before, after) in [("stroke_count", "", " strokes"), ("jlpt", "JLPT N", ""), ("grade", "Grade ", "")] {
            if let Some(number) = kanji[key].as_u64() {
                out += &format!("\n- {before}{number}{after}");
            }
        }
        for (title, all) in [(self.titles().0, readings(&kanji["onyomi"])), (self.titles().1, readings(&kanji["kunyomi"]))] {
            if !all.is_empty() {
                out += &format!("\n\n## {title}\n\n{}", escaped(&all.join(", ")));
            }
        }
        out
    }
}

fn page(term: &str) -> String {
    format!("{SITE}/search/{}", encode_component(term))
}

impl App for Jotoba {
    fn home(&self, payload: &Value) -> Value {
        let term = text(&payload["argumentValues"], "term").trim();
        json!({"kind": "search", "server": true, "query": if term.is_empty() { text(payload, "searchText") } else { term }})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "word" => {
                // The word itself is known already, so it is shown without the sentences too.
                let found = self.ask("sentences", term(&screen["word"])).await;
                screen["problem"] = found.as_ref().err().map(|fault| json!(fault.message)).unwrap_or_default();
                screen["sentences"] = found.map(|found| found["sentences"].clone()).unwrap_or_default();
            }
            "search" => {
                let query = text(screen, "query").trim().to_owned();
                let found = if query.is_empty() { json!({}) } else { self.ask("words", &query).await? };
                screen["words"] = json!(array(&found["words"]).iter().filter(|word| !term(word).is_empty()).take(kit::ROWS).collect::<Vec<_>>());
                screen["kanji"] = json!(array(&found["kanji"]).iter().filter(|kanji| !text(kanji, "literal").is_empty()).take(kit::ROWS).collect::<Vec<_>>());
            }
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "word" => {
                let word = &screen["word"];
                let mut markdown = self.word(word, true);
                let lines: Vec<String> = array(&screen["sentences"]).iter().map(|s| format!("- {} → {}", escaped(text(s, "content")), escaped(text(s, "translation")))).collect();
                if !lines.is_empty() {
                    markdown += &format!("\n\n## Example Sentences\n\n{}", lines.join("\n"));
                }
                if let Some(problem) = screen["problem"].as_str() {
                    markdown += &format!("\n\n---\n\nThe example sentences could not be loaded. {}", escaped(problem));
                }
                let ids = vec![view.action("Open Search Results on Jotoba.de", "open", page(term(word))), kit::refresh(view)];
                Page::new(format!("Jotoba ・{}", term(word)), kit::detail(&markdown, vec![], ids))
            }
            "kanji" => {
                let literal = text(&screen["kanji"], "literal");
                let ids = vec![view.action("Open Search Results on Jotoba.de", "open", page(literal))];
                Page::new(format!("Jotoba ・{literal}"), kit::detail(&self.kanji(&screen["kanji"]), vec![], ids))
            }
            _ => self.results(screen, view),
        }
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

impl Jotoba {
    fn results(&self, screen: &Value, view: &mut View) -> Page {
        let query = text(screen, "query").trim();
        let mut words: Vec<&Value> = array(&screen["words"]).iter().collect();
        if self.0.flag("commonWordsFirst") {
            words.sort_by_key(|word| word["common"] != true);
        }
        let kanji = array(&screen["kanji"]);
        let mut children = vec![];
        if !words.is_empty() {
            let rows = words.iter().enumerate().map(|(place, word)| self.row_of_word(place, word, view)).collect();
            children.push(ui::section(&format!("Words – {}", words.len()), rows));
        }
        if !kanji.is_empty() {
            let rows = kanji.iter().enumerate().map(|(place, kanji)| self.row_of_kanji(place, kanji, view)).collect();
            children.push(ui::section(&format!("Kanji – {}", kanji.len()), rows));
        }
        let filled = !children.is_empty();
        if query.is_empty() {
            children = vec![ui::empty("List.EmptyView", "Search Jotoba", "Type a word or a kanji to start.", &[])];
        } else if !filled {
            let ids = [kit::refresh(view), view.action("Open Search Results on Jotoba.de", "open", page(query))];
            children = vec![ui::empty("List.EmptyView", "Nothing Found", "Jotoba knows no word or kanji for this.", &ids)];
        }
        let props = json!({"searchBarPlaceholder": "Search Jotoba", "isShowingDetail": filled && self.beside()});
        Page::new("Jotoba", kit::list(children, kit::searchable(screen, props)))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Jotoba(Setup::new(command, op, payload, state)), ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_of_speech_in_four_styles() {
        let styles = |part: Value| ["long", "short", "klong", "kshort"].map(|style| part_of_speech(&part, style));
        assert_eq!(styles(json!({"Adjective": "Ku"})), ["Ku adjective", "Ku adj.", "く adjective", "く adj."]);
        assert_eq!(styles(json!({"Adjective": "Nari"}))[2], "Formal な adjective");
        assert_eq!(styles(json!({"Verb": {"Godan": "Tsu"}})), ["Godan verb ending in tsu", "Godan tsu v.", "五段 verb ending in つ", "五段 つ v."]);
        assert_eq!(styles(json!({"Verb": {"Irregular": "NounOrAuxSuru"}})), ["Noun taking suru", "Suru n.", "Noun taking する", "する n."]);
        assert_eq!(styles(json!({"Noun": "Normal"}))[3], "N.");
        assert_eq!(styles(json!("Adverb"))[1], "Adverb");
        assert_eq!(styles(json!("Expr"))[0], "Expression");
        for odd in [json!({}), json!(null), json!({"Verb": {}}), json!({"New": 5}), json!([1])] {
            assert_eq!(part_of_speech(&odd, "long"), "", "{odd}");
        }
        assert_eq!(part_of_speech(&json!({"Verb": {"Godan": "Future"}}), "long"), "Godan verb");
    }

    #[test]
    fn meanings_of_other_languages_are_joined() {
        let word = json!({"senses": [
            {"language": "Russian", "glosses": ["кот"], "pos": []},
            {"language": "English", "glosses": ["cat"], "pos": [{"Noun": "Normal"}]},
            {"language": "Russian", "glosses": ["кошка"]},
        ]});
        let all = senses(&word);
        assert_eq!((all.len(), &all[0]["glosses"], &all[1]["glosses"]), (2, &json!(["cat"]), &json!(["кот", "кошка"])));
    }

    #[test]
    fn readings_and_accents() {
        assert_eq!(readings(&json!(["た.べる", "-ぐい", 5])), ["た・べる", "〜ぐい"]);
        assert_eq!(accent(&json!({"pitch": [{"part": "ね", "high": true}, {"part": "こ", "high": false}]})), "↗ね↘こ");
        assert_eq!(term(&json!({"reading": {"kana": "ねこ"}})), "ねこ");
    }
}
