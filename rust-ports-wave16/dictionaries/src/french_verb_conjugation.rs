//! French Verb Conjugation: every mood and tense of about 7,000 verbs. The endings are downloaded
//! once from the npm package "conjugation-fr"; the forms are put together here.
use crate::shared::{self, list, ACT, RUN};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const DATA: &str = "https://cdn.jsdelivr.net/npm/conjugation-fr@0.3.4";
const SUBJECTS: [&str; 6] = ["je", "tu", "il", "nous", "vous", "ils"];
const REFLEXIVE: [&str; 6] = ["me", "te", "se", "nous", "vous", "se"];
const AFTER_IMPERATIVE: [&str; 6] = ["", "toi", "", "nous", "vous", ""];
/// Verbs that take "être" without being reflexive. The data lists "évanouir" the same way as
/// "aller", but only "s'évanouir" exists.
const WITH_ETRE: [&str; 25] = [
    "advenir", "aller", "arriver", "décéder", "devenir", "échoir", "entrer", "intervenir", "mourir", "naître",
    "partir", "parvenir", "pourrir", "provenir", "redevenir", "renaître", "rentrer", "reparaître", "repartir",
    "rester", "retomber", "revenir", "survenir", "venir", "obvenir",
];
/// Words with a silent h, as in "j'habite". Before other words with h nothing is shortened.
const SILENT_H: [&str; 29] = [
    "habil", "habit", "halluc", "hamec", "harmon", "hebe", "hebr", "hellen", "herb", "herit", "hesit", "hibern",
    "hivern", "histor", "homo", "honor", "hormon", "horrif", "horrip", "hospit", "huil", "humani", "humec",
    "humid", "humil", "hybrid", "hydr", "hypn", "hypo",
];

struct Tense {
    title: &'static str,
    english: &'static str,
    mood: &'static str,
    tense: &'static str,
    compound: bool,
}

const fn tense(title: &'static str, english: &'static str, mood: &'static str, tense: &'static str, compound: bool) -> Tense {
    Tense { title, english, mood, tense, compound }
}

/// A compound tense names the tense of its auxiliary verb.
const TENSES: [Tense; 16] = [
    tense("Indicatif · Présent", "indicative present", "indicative", "present", false),
    tense("Indicatif · Passé composé", "indicative perfect", "indicative", "present", true),
    tense("Indicatif · Imparfait", "indicative imperfect", "indicative", "imperfect", false),
    tense("Indicatif · Plus-que-parfait", "indicative pluperfect", "indicative", "imperfect", true),
    tense("Indicatif · Futur simple", "indicative future", "indicative", "future", false),
    tense("Indicatif · Futur antérieur", "indicative future perfect", "indicative", "future", true),
    tense("Indicatif · Passé simple", "indicative simple past", "indicative", "simple-past", false),
    tense("Indicatif · Passé antérieur", "indicative past anterior", "indicative", "simple-past", true),
    tense("Conditionnel · Présent", "conditional present", "conditional", "present", false),
    tense("Conditionnel · Passé", "conditional past", "conditional", "present", true),
    tense("Subjonctif · Présent", "subjunctive present", "subjunctive", "present", false),
    tense("Subjonctif · Passé", "subjunctive past", "subjunctive", "present", true),
    tense("Subjonctif · Imparfait", "subjunctive imperfect", "subjunctive", "imperfect", false),
    tense("Subjonctif · Plus-que-parfait", "subjunctive pluperfect", "subjunctive", "imperfect", true),
    tense("Impératif · Présent", "imperative present", "imperative", "imperative-present", false),
    tense("Impératif · Passé", "imperative past", "imperative", "imperative-present", true),
];

/// Lower case without accents.
fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.to_lowercase().chars() {
        match c {
            'à' | 'â' | 'ä' => out.push('a'),
            'ç' => out.push('c'),
            'é' | 'è' | 'ê' | 'ë' => out.push('e'),
            'î' | 'ï' => out.push('i'),
            'ô' | 'ö' => out.push('o'),
            'ù' | 'û' | 'ü' => out.push('u'),
            'œ' => out.push_str("oe"),
            'æ' => out.push_str("ae"),
            '’' => out.push('\''),
            other => out.push(other),
        }
    }
    out
}

fn shortened(word: &str) -> bool {
    let word = fold(word);
    word.starts_with(['a', 'e', 'i', 'o', 'u']) || SILENT_H.iter().any(|start| word.starts_with(start))
}

/// "je" and "me" lose their vowel before another one: "j'aime", "je m'habille".
fn join(short: &str, word: &str) -> String {
    match short.strip_suffix('e').filter(|_| shortened(word)) {
        Some(stem) => format!("{stem}'{word}"),
        None => format!("{short} {word}"),
    }
}

/// An ending or several of them, put after the stem.
fn endings(value: &Value, stem: &str) -> Vec<String> {
    let one = value.as_str().map(|ending| format!("{stem}{ending}"));
    one.into_iter().chain(list(value).iter().filter_map(Value::as_str).map(|ending| format!("{stem}{ending}"))).collect()
}

type Persons = [Vec<String>; 6];

/// The forms of one tense by person. The data leaves out persons that a verb does not have, and
/// writes them as a full list, a short list or a single entry.
fn persons(node: &Value, stem: &str, imperative: bool) -> Persons {
    let mut out = Persons::default();
    let single = [node.clone()];
    let entries = node.as_array().map_or(&single[..], Vec::as_slice);
    let order: &[usize] = match (node.is_array(), imperative, entries.len()) {
        (true, false, 6) => &[0, 1, 2, 3, 4, 5],
        (true, false, _) => &[2, 5],
        (true, true, 3) => &[1, 3, 4],
        (true, true, _) => &[1, 4],
        (false, false, _) => &[2],
        (false, true, _) => &[1],
    };
    for (index, entry) in entries.iter().enumerate() {
        let Some(entry) = entry.as_object() else { continue };
        if entry.is_empty() && entries.len() == 6 {
            // "il bat": the stem alone.
            out[index] = vec![stem.to_owned()];
        }
        for (key, value) in entry {
            let person = match key.as_str() {
                "i" => order.get(index).copied(),
                "im" => Some(2),
                other => SUBJECTS.iter().position(|subject| *subject == other),
            };
            if let Some(person) = person {
                out[person] = endings(value, stem);
            }
        }
    }
    out
}

struct Verb<'a> {
    infinitive: String,
    stem: &'a str,
    endings: &'a Value,
    auxiliaries: Vec<&'a str>,
    reflexive: bool,
}

struct Book<'a> {
    verbs: &'a Map<String, Value>,
    endings: &'a Value,
}

impl<'a> Book<'a> {
    fn verb(&self, infinitive: &str, reflexive: bool) -> Option<Verb<'a>> {
        let (name, entry) = self.verbs.get_key_value(infinitive)?;
        let (_, ending) = entry["t"].as_str()?.split_once(':')?;
        let aux = &entry["aux"];
        let known: Vec<_> = aux.as_str().into_iter().chain(list(aux).iter().filter_map(Value::as_str)).collect();
        let reflexive = reflexive || (known == ["être"] && !WITH_ETRE.contains(&infinitive));
        Some(Verb {
            infinitive: infinitive.to_owned(),
            stem: name.strip_suffix(ending)?,
            endings: self.endings.get(entry["t"].as_str()?)?,
            auxiliaries: if reflexive { vec!["être"] } else { known },
            reflexive,
        })
    }

    /// Finds a verb however it was typed: "S’évanouir", "etre", "se laver".
    fn find(&self, typed: &str) -> Option<Verb<'a>> {
        let typed = typed.trim().to_lowercase().replace('’', "'");
        let (name, reflexive) = match typed.strip_prefix("s'").or_else(|| typed.strip_prefix("se ")) {
            Some(name) => (name.trim(), true),
            None => (typed.as_str(), false),
        };
        if let Some(verb) = self.verb(name, reflexive) {
            return Some(verb);
        }
        let folded = fold(name);
        let name = self.verbs.keys().find(|known| !folded.is_empty() && fold(known) == folded)?;
        self.verb(name, reflexive)
    }

    /// Verbs that start like the typed text.
    fn similar(&self, typed: &str) -> Vec<&'a str> {
        let typed = fold(typed.trim());
        let typed = typed.strip_prefix("s'").or_else(|| typed.strip_prefix("se ")).unwrap_or(&typed);
        let same = |known: &str| fold(known).chars().zip(typed.chars()).take_while(|(a, b)| a == b).count();
        let mut found: Vec<_> = self.verbs.keys().map(|known| (same(known), known.as_str())).filter(|(same, _)| *same >= 3).collect();
        let length = typed.chars().count();
        found.sort_by_key(|(same, known)| (usize::MAX - same, known.chars().count().abs_diff(length)));
        found.into_iter().take(12).map(|(_, known)| known).collect()
    }

    fn simple(&self, verb: &Verb, tense: &Tense) -> Persons {
        persons(&verb.endings[tense.mood][tense.tense], verb.stem, tense.mood == "imperative")
    }

    fn forms(&self, verb: &Verb, tense: &Tense) -> Persons {
        if !tense.compound {
            return self.simple(verb, tense);
        }
        let mut out = Persons::default();
        let participles = verb.participles();
        // "Falloir" only exists for "il", in every tense.
        let basis = if tense.mood == "imperative" { tense } else { &TENSES[4] };
        let used = self.simple(verb, basis);
        for name in &verb.auxiliaries {
            let Some(auxiliary) = self.verb(name, false) else { continue };
            let auxiliary = self.simple(&auxiliary, tense);
            for (person, slot) in out.iter_mut().enumerate() {
                let many = usize::from(*name == "être" && person > 2);
                let Some(participle) = participles.get(many).or(participles.first()) else { continue };
                if !used[person].is_empty() {
                    slot.extend(auxiliary[person].iter().flat_map(|aux| participle.iter().map(move |own| format!("{aux} {own}"))));
                }
            }
        }
        out
    }
}

impl Verb<'_> {
    fn name(&self) -> String {
        if self.reflexive { join("se", &self.infinitive) } else { self.infinitive.clone() }
    }

    /// Masculine, masculine plural, feminine, feminine plural, or one form that never changes.
    fn participles(&self) -> Vec<Vec<String>> {
        let node = &self.endings["participle"]["past-participle"];
        let one = |entry: &Value| entry.as_object().and_then(|entry| entry.values().next()).map(|value| endings(value, self.stem));
        match node.as_array() {
            Some(entries) => entries.iter().filter_map(one).collect(),
            None => one(node).into_iter().collect(),
        }
    }

    /// A form with its pronoun, the way it is said: "que j'aime", "lave-toi".
    fn spoken(&self, tense: &Tense, person: usize, form: &str) -> String {
        if tense.mood == "imperative" {
            return if self.reflexive { format!("{form}-{}", AFTER_IMPERATIVE[person]) } else { form.to_owned() };
        }
        let said = if self.reflexive { format!("{} {}", SUBJECTS[person], join(REFLEXIVE[person], form)) } else { join(SUBJECTS[person], form) };
        if tense.mood == "subjunctive" { join("que", &said) } else { said }
    }
}

/// Every row: title of its group, search words, the spoken form and the bare form.
fn rows(book: &Book, verb: &Verb) -> Vec<(&'static str, String, String, String)> {
    let mut out = vec![];
    for tense in &TENSES {
        // "Lave-toi" has no past tense.
        if verb.reflexive && tense.compound && tense.mood == "imperative" {
            continue;
        }
        for (person, forms) in book.forms(verb, tense).iter().enumerate().filter(|(_, forms)| !forms.is_empty()) {
            let spoken: Vec<_> = forms.iter().map(|form| verb.spoken(tense, person, form)).collect();
            out.push((tense.title, tense.english.to_owned(), spoken.join(" / "), forms.join(" / ")));
        }
    }
    let participles = verb.participles();
    let past = |present: &str| {
        participles.first().map(|forms| {
            let own = if verb.reflexive { join("se", present) } else { present.to_owned() };
            forms.iter().map(|form| format!("{own} {form}")).collect::<Vec<_>>().join(" / ")
        })
    };
    let etre = verb.auxiliaries.first() == Some(&"être");
    let mut add = |title: &'static str, english: &str, form: Option<String>| {
        if let Some(form) = form.filter(|form| !form.is_empty()) {
            out.push((title, english.to_owned(), form.clone(), form));
        }
    };
    add("Infinitif", "infinitive present", Some(verb.name()));
    add("Infinitif", "infinitive past", past(if etre { "être" } else { "avoir" }));
    let present = endings(&verb.endings["participle"]["present-participle"]["i"], verb.stem);
    let present: Vec<_> = present.iter().map(|form| if verb.reflexive { join("se", form) } else { form.clone() }).collect();
    add("Participe", "present participle gerund", Some(present.join(" / ")));
    let kinds = ["past participle masculine", "past participle masculine plural", "past participle feminine", "past participle feminine plural"];
    for (forms, kind) in participles.iter().zip(kinds) {
        add("Participe", kind, Some(forms.join(" / ")));
    }
    add("Participe", "perfect participle", past(if etre { "étant" } else { "ayant" }));
    out
}

fn verb_view(state: &mut Value, book: &Book, verb: &Verb) -> Value {
    let mut view = View::default();
    let mut sections: Vec<(&str, Vec<Value>)> = vec![];
    for (index, (title, english, spoken, form)) in rows(book, verb).into_iter().enumerate() {
        let copy = view.action("Copy with Pronoun", "copy", spoken.as_str());
        let bare = view.action("Copy Form", "copy", form.as_str());
        shared::shortcut(&mut view, &bare, true, "c");
        let word = verb.name();
        let page = format!("https://fr.wiktionary.org/wiki/{}", sdk::encode_component(&verb.infinitive));
        let open = view.action(&format!("Open \"{word}\" in Wiktionnaire"), "open", page);
        shared::shortcut(&mut view, &open, false, "o");
        let note = if title.starts_with("Partic") || title.starts_with("Infin") { english.as_str() } else { "" };
        let mut row = ui::list_item(&format!("f-{index}"), &spoken, note, None, vec![copy, bare, open]);
        row["props"]["keywords"] = json!(english.split(' ').chain([fold(&spoken).as_str()]).collect::<Vec<_>>());
        match sections.last_mut().filter(|(last, _)| *last == title) {
            Some((_, rows)) => rows.push(row),
            None => sections.push((title, vec![row])),
        }
    }
    let sections = sections.into_iter().map(|(title, rows)| ui::section(title, rows)).collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": format!("Search the forms of \"{}\"", verb.name())}), sections);
    shared::finish(view, state, &verb.name(), root)
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let typed = ui::text(state, "verb").to_owned();
    let urls = ["verbs-fr", "conjugation-fr"].map(|name| (format!("{name}-0.3.4.json"), format!("{DATA}/{name}.json")));
    let data = tokio::try_join!(shared::cached(ctx, &urls[0].0, &urls[0].1), shared::cached(ctx, &urls[1].0, &urls[1].1));
    let mut view = View::default();
    let body = match &data {
        Ok((verbs, endings)) => {
            let verbs = verbs.as_object().ok_or("The list of verbs could not be read")?;
            let book = Book { verbs, endings };
            if let Some(verb) = book.find(&typed) {
                return Ok(verb_view(state, &book, &verb));
            }
            let row = |view: &mut View, verb: &str| {
                let action = view.action("Conjugate", "verb", verb);
                ui::list_item(verb, verb, "", None, vec![action])
            };
            let similar: Vec<_> = book.similar(&typed).into_iter().map(|verb| row(&mut view, verb)).collect();
            if similar.is_empty() {
                shared::empty("Verb not found", "Enter the infinitive of a French verb, such as \"aller\".", &[])
            } else {
                ui::section(&format!("\"{typed}\" is not in the list. Did you mean:"), similar)
            }
        }
        Err(error) => shared::trouble(&mut view, "The list of verbs could not be downloaded", error),
    };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search verbs"}), vec![body]);
    Ok(shared::finish(view, state, "French Verb Conjugation", root))
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN => {
            let verb = ui::clean_line(ui::text(&payload["argumentValues"], "verb"), 100);
            *state = json!({"verb": verb});
        }
        ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(done) = shared::basic(ctx, &verb, &data).await {
                return done;
            }
            if verb == "verb" {
                state["verb"] = data;
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    show(ctx, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aimer() -> Value {
        let six = |forms: [&str; 6]| json!(forms.map(|form| json!({"i": form})));
        json!({
            "indicative": {
                "present": six(["e", "es", "e", "ons", "ez", "ent"]),
                "future": six(["erai", "eras", "era", "erons", "erez", "eront"]),
            },
            "subjunctive": {"present": six(["e", "es", "e", "ions", "iez", "ent"])},
            "imperative": {"imperative-present": [{"i": "e"}, {"i": "ons"}, {"i": "ez"}]},
            "participle": {"present-participle": {"i": "ant"}, "past-participle": [{"i": "é"}, {"i": "és"}, {"i": "ée"}, {"i": "ées"}]},
        })
    }

    fn data() -> (Value, Value) {
        let six = |forms: [&str; 6]| json!(forms.map(|form| json!({"i": form})));
        let verbs = json!({
            "aimer": {"t": "aim:er", "aux": "avoir"},
            "hurler": {"t": "aim:er", "aux": "avoir"},
            "habiter": {"t": "aim:er", "aux": "avoir"},
            "arriver": {"t": "aim:er", "aux": "être"},
            "évader": {"t": "aim:er", "aux": "être"},
            "passer": {"t": "aim:er", "aux": ["avoir", "être"]},
            "falloir": {"t": "fa:lloir", "aux": "avoir"},
            "battre": {"t": "bat:tre", "aux": "avoir"},
            "avoir": {"t": ":avoir", "aux": "avoir"},
            "être": {"t": ":être", "aux": "avoir"},
        });
        let endings = json!({
            "aim:er": aimer(),
            "fa:lloir": {"indicative": {"present": {"il": "ut"}, "future": {"il": "udra"}}, "participle": {"past-participle": {"il": "llu"}}},
            "bat:tre": {"indicative": {"present": [{"i": "s"}, {"i": "s"}, {}, {"i": "tons"}, {"i": ["tez", "x"]}, {"i": "tent"}]}},
            ":avoir": {"indicative": {"present": six(["ai", "as", "a", "avons", "avez", "ont"])}, "subjunctive": {"present": six(["aie", "aies", "ait", "ayons", "ayez", "aient"])}},
            ":être": {"indicative": {"present": six(["suis", "es", "est", "sommes", "êtes", "sont"])}},
        });
        (verbs, endings)
    }

    fn spoken(typed: &str, group: &str) -> Vec<String> {
        let (verbs, endings) = data();
        let book = Book { verbs: verbs.as_object().unwrap(), endings: &endings };
        let verb = book.find(typed).unwrap();
        rows(&book, &verb).into_iter().filter(|row| row.0 == group).map(|row| row.2).collect()
    }

    #[test]
    fn simple_tenses_have_their_pronouns() {
        assert_eq!(spoken("aimer", "Indicatif · Présent"), ["j'aime", "tu aimes", "il aime", "nous aimons", "vous aimez", "ils aiment"]);
        assert_eq!(spoken("AIMER", "Subjonctif · Présent")[..3], ["que j'aime", "que tu aimes", "qu'il aime"]);
        assert_eq!(spoken("aimer", "Impératif · Présent"), ["aime", "aimons", "aimez"]);
        assert_eq!(spoken("hurler", "Indicatif · Présent")[0], "je hurle");
        assert_eq!(spoken("habiter", "Indicatif · Présent")[0], "j'habite");
        assert_eq!(spoken("battre", "Indicatif · Présent")[2..5], ["il bat", "nous battons", "vous battez / vous batx"]);
    }

    #[test]
    fn compound_tenses_use_the_right_auxiliary() {
        assert_eq!(spoken("aimer", "Indicatif · Passé composé")[..2], ["j'ai aimé", "tu as aimé"]);
        assert_eq!(spoken("arriver", "Indicatif · Passé composé")[2..4], ["il est arrivé", "nous sommes arrivés"]);
        assert_eq!(spoken("passer", "Indicatif · Passé composé")[0], "j'ai passé / je suis passé");
        assert_eq!(spoken("aimer", "Subjonctif · Passé")[5], "qu'ils aient aimé");
        assert_eq!(spoken("falloir", "Indicatif · Passé composé"), ["il a fallu"]);
    }

    #[test]
    fn reflexive_verbs_are_reflexive_however_they_are_typed() {
        for typed in ["évader", "s'évader", "S’evader", " evader "] {
            assert_eq!(spoken(typed, "Indicatif · Passé composé")[..2], ["je me suis évadé", "tu t'es évadé"], "{typed}");
        }
        assert_eq!(spoken("se hurler", "Indicatif · Présent")[2], "il se hurle");
        assert_eq!(spoken("s'aimer", "Impératif · Présent"), ["aime-toi", "aimons-nous", "aimez-vous"]);
        assert_eq!(spoken("s'aimer", "Infinitif"), ["s'aimer", "s'être aimé"]);
        assert_eq!(spoken("aimer", "Participe"), ["aimant", "aimé", "aimés", "aimée", "aimées", "ayant aimé"]);
    }

    #[test]
    fn unknown_words_lead_to_similar_verbs() {
        let (verbs, endings) = data();
        let book = Book { verbs: verbs.as_object().unwrap(), endings: &endings };
        for word in ["", "дом", "😀", "s'", "aimr", &"a".repeat(5000)] {
            assert!(book.find(word).is_none(), "{word}");
        }
        assert_eq!(book.similar("aimr"), ["aimer"]);
        assert!(book.similar("ai").is_empty());
    }

    #[test]
    fn short_lists_name_their_persons() {
        let found = persons(&json!([{"im": "iéra"}, {"ils": "iéront"}]), "s", false);
        assert_eq!((&found[2], &found[5]), (&vec!["siéra".to_owned()], &vec!["siéront".to_owned()]));
        let found = persons(&json!([{"i": "ais"}, {"i": "aissez"}]), "p", true);
        assert_eq!((&found[1], &found[4]), (&vec!["pais".to_owned()], &vec!["paissez".to_owned()]));
        assert_eq!(persons(&json!({}), "x", false), Persons::default());
        assert_eq!(persons(&Value::Null, "x", false), Persons::default());
    }
}
