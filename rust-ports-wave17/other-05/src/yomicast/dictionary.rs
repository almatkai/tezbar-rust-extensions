//! The dictionary file: JMdict as a small SQLite database with an index for kanji, one for kana
//! and one for the English words. The JSON it is made from is read as a stream, because it is
//! more than a hundred megabytes long.
use super::kana;
use crate::kit::Fault;
use rusqlite::{params, Connection, OpenFlags};
use serde::{
    de::{DeserializeSeed, Error as _, IgnoredAny, MapAccess, SeqAccess, Visitor},
    Deserialize, Deserializer, Serialize,
};
use std::{
    collections::BTreeMap,
    fmt,
    io::{BufReader, Cursor, Read},
    path::Path,
};

const TABLES: &str = "
    PRAGMA journal_mode = OFF;
    PRAGMA synchronous = OFF;
    CREATE TABLE about (name TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
    CREATE TABLE entries (id INTEGER PRIMARY KEY, bonus INTEGER NOT NULL, data TEXT NOT NULL);
    CREATE TABLE kanji (text TEXT NOT NULL, entry INTEGER NOT NULL, PRIMARY KEY (text, entry)) WITHOUT ROWID;
    CREATE TABLE kana (text TEXT NOT NULL, entry INTEGER NOT NULL, PRIMARY KEY (text, entry)) WITHOUT ROWID;
    CREATE VIRTUAL TABLE english USING fts5(words, content = '', tokenize = 'unicode61');
";
/// A row of the English index is numbered `entry * 1_000_000 + running number * 100 + place of
/// the word in its meaning`, so the index needs no other columns.
const ENTRY: i64 = 1_000_000;
const MAX_JSON: u64 = 1024 * 1024 * 1024;
const FOUND: usize = 20;

#[derive(Deserialize)]
struct Form {
    #[serde(default)]
    common: bool,
    text: String,
}

#[derive(Deserialize)]
struct Gloss {
    #[serde(default)]
    text: String,
}

#[derive(Deserialize)]
struct Sentence {
    #[serde(default)]
    land: String,
    #[serde(default)]
    text: String,
}

#[derive(Deserialize)]
struct Example {
    #[serde(default)]
    sentences: Vec<Sentence>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSense {
    #[serde(default)]
    part_of_speech: Vec<String>,
    #[serde(default)]
    gloss: Vec<Gloss>,
    #[serde(default)]
    examples: Vec<Example>,
}

#[derive(Deserialize)]
struct Word {
    id: String,
    #[serde(default)]
    kanji: Vec<Form>,
    #[serde(default)]
    kana: Vec<Form>,
    #[serde(default)]
    sense: Vec<RawSense>,
}

#[derive(Serialize, Deserialize, Default, Debug, PartialEq)]
pub struct Sense {
    /// Short names of the kinds of word, such as "v1".
    pub kinds: Vec<String>,
    pub words: Vec<String>,
    /// A sentence in Japanese and in English.
    pub example: Option<(String, String)>,
}

/// What the list shows of an entry.
#[derive(Serialize, Deserialize, Default, Debug, PartialEq)]
pub struct Entry {
    pub kanji: Option<String>,
    pub kana: String,
    pub senses: Vec<Sense>,
}

struct Filler<'a> {
    db: &'a Connection,
    count: u64,
    version: String,
    date: String,
    tags: BTreeMap<String, String>,
    /// Told how many entries are done; answers whether to go on.
    go_on: &'a dyn Fn(u64) -> bool,
}

impl Filler<'_> {
    fn add(&mut self, word: Word) -> Result<(), String> {
        let id: i64 = word.id.parse().ok().filter(|id| (0..1_000_000_000).contains(id)).ok_or("an entry has no number")?;
        let run = |sql: &str, values: &[&dyn rusqlite::ToSql]| self.db.prepare_cached(sql).and_then(|mut statement| statement.execute(values)).map_err(|error| error.to_string());
        for form in &word.kanji {
            run("INSERT OR IGNORE INTO kanji VALUES (?1, ?2)", params![form.text, id])?;
        }
        for form in &word.kana {
            run("INSERT OR IGNORE INTO kana VALUES (?1, ?2)", params![kana::to_hiragana(&form.text), id])?;
        }
        let mut number = 0;
        for sense in &word.sense {
            for (place, gloss) in sense.gloss.iter().enumerate().filter(|(_, gloss)| !gloss.text.is_empty()) {
                let place = i64::try_from(place.min(99)).unwrap_or(99);
                run("INSERT INTO english (rowid, words) VALUES (?1, ?2)", params![id * ENTRY + (number % 10_000) * 100 + place, gloss.text])?;
                number += 1;
            }
        }
        let common = word.kanji.iter().chain(&word.kana).filter(|form| form.common).count();
        let bonus = i64::try_from(common).unwrap_or(0) + i64::from(!word.kanji.is_empty());
        let example = |sense: &RawSense| {
            let sentences = &sense.examples.first()?.sentences;
            let find = |land: &str| sentences.iter().find(|one| one.land == land).map(|one| one.text.clone()).unwrap_or_default();
            Some((find("jpn"), find("eng")))
        };
        let entry = Entry {
            kanji: word.kanji.first().map(|form| form.text.clone()),
            kana: word.kana.first().map(|form| form.text.clone()).unwrap_or_default(),
            senses: word.sense.iter().map(|sense| Sense { example: example(sense), kinds: sense.part_of_speech.clone(), words: sense.gloss.iter().map(|gloss| gloss.text.clone()).collect() }).collect(),
        };
        let data = serde_json::to_string(&entry).map_err(|error| error.to_string())?;
        run("INSERT OR REPLACE INTO entries VALUES (?1, ?2, ?3)", params![id, bonus, data])?;
        self.count += 1;
        if self.count.is_multiple_of(1000) && !(self.go_on)(self.count) {
            return Err("stopped".into());
        }
        Ok(())
    }
}

struct Words<'a, 'b>(&'a mut Filler<'b>);

impl<'de> DeserializeSeed<'de> for Words<'_, '_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<(), D::Error> {
        from.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for Words<'_, '_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of words")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut words: A) -> Result<(), A::Error> {
        while let Some(word) = words.next_element::<Word>()? {
            self.0.add(word).map_err(A::Error::custom)?;
        }
        Ok(())
    }
}

struct Root<'a, 'b>(&'a mut Filler<'b>);

impl<'de> Visitor<'de> for Root<'_, '_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a dictionary")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(name) = map.next_key::<String>()? {
            match name.as_str() {
                "version" => self.0.version = map.next_value()?,
                "dictDate" => self.0.date = map.next_value()?,
                "tags" => self.0.tags = map.next_value()?,
                "words" => map.next_value_seed(Words(&mut *self.0))?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

fn broken() -> Fault {
    Fault::titled("Dictionary Not Readable", "The downloaded dictionary could not be read. Try again later.")
}

/// Makes the database from the downloaded archive. `release` is kept to recognise it again.
/// Answers with the number of entries.
pub fn build(archive: Vec<u8>, release: &str, target: &Path, go_on: &dyn Fn(u64) -> bool) -> Result<u64, Fault> {
    let mut archive = zip::ZipArchive::new(Cursor::new(archive)).map_err(|_| broken())?;
    let name = archive.file_names().find(|name| name.ends_with(".json")).map(str::to_owned).ok_or_else(broken)?;
    let file = archive.by_name(&name).map_err(|_| broken())?;
    let folder = target.parent().ok_or("The data folder was not found")?;
    let unwritten = "The dictionary could not be written. Check that the disk has 300 MB free.";
    // Its own name until it is whole, so a cut never leaves half a dictionary behind.
    let path = tempfile::Builder::new().prefix("jmdict-").suffix(".new").tempfile_in(folder).map_err(|_| unwritten)?.into_temp_path();
    let mut db = Connection::open(&path).map_err(|_| unwritten)?;
    db.execute_batch(TABLES).map_err(|_| unwritten)?;
    let work = db.transaction().map_err(|_| unwritten)?;
    let mut filler = Filler { db: &work, count: 0, version: String::new(), date: String::new(), tags: BTreeMap::new(), go_on };
    let mut json = serde_json::Deserializer::from_reader(BufReader::with_capacity(256 * 1024, file.take(MAX_JSON)));
    json.deserialize_map(Root(&mut filler)).map_err(|_| broken())?;
    let count = filler.count;
    if count == 0 {
        return Err(broken());
    }
    let tags = serde_json::to_string(&filler.tags).map_err(|_| broken())?;
    for (name, value) in [("release", release), ("version", &filler.version), ("date", &filler.date), ("tags", &tags)] {
        work.execute("INSERT INTO about VALUES (?1, ?2)", params![name, value]).map_err(|_| unwritten)?;
    }
    work.execute("INSERT INTO english (english) VALUES ('optimize')", []).map_err(|_| unwritten)?;
    work.commit().map_err(|_| unwritten)?;
    drop(db);
    path.persist(target).map_err(|_| "The new dictionary could not replace the old one. Close other Yomicast windows and try again.")?;
    Ok(count)
}

pub struct Dictionary(Connection);

impl Dictionary {
    pub fn open(path: &Path) -> Result<Self, Fault> {
        let damaged = |_| Fault::titled("Dictionary Damaged", "The dictionary on this computer cannot be read. Update it again.");
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(damaged)?;
        db.query_row("SELECT count(*) FROM about", [], |row| row.get::<_, i64>(0)).map_err(damaged)?;
        Ok(Self(db))
    }

    pub fn about(&self, name: &str) -> String {
        self.0.query_row("SELECT value FROM about WHERE name = ?1", [name], |row| row.get(0)).unwrap_or_default()
    }

    fn entries(&self, sql: &str, values: &[&dyn rusqlite::ToSql]) -> Result<Vec<(i64, Entry)>, Fault> {
        let read = || {
            let mut statement = self.0.prepare(sql)?;
            let rows = statement.query_map(values, |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?;
            rows.collect::<Result<Vec<_>, _>>()
        };
        let rows = read().map_err(|_: rusqlite::Error| Fault::titled("Search Failed", "The dictionary could not be searched. Update it again."))?;
        Ok(rows.into_iter().filter_map(|(id, data)| Some((id, serde_json::from_str(&data).ok()?))).collect())
    }

    /// Entries whose kanji or kana begins like this, the shortest match first.
    fn beginning(&self, table: &str, text: &str) -> Result<Vec<(i64, Entry)>, Fault> {
        let sql = format!(
            "SELECT id, data FROM (SELECT entry, min(text) AS text FROM (SELECT text, entry FROM {table} WHERE text >= ?1 AND text < ?2 ORDER BY text LIMIT 60) GROUP BY entry ORDER BY text LIMIT {FOUND}) JOIN entries ON id = entry ORDER BY text"
        );
        self.entries(&sql, params![text, format!("{text}\u{10ffff}")])
    }

    /// Entries with these English words side by side. Common words and words with kanji come
    /// first, later words of a meaning come later.
    fn english(&self, text: &str) -> Result<Vec<(i64, Entry)>, Fault> {
        let sql = format!(
            "SELECT id, data FROM (SELECT rowid / {ENTRY} AS entry, rank + (rowid % 100) * 0.2 AS far FROM english WHERE english MATCH ?1) JOIN entries ON id = entry GROUP BY id ORDER BY min(far - bonus) LIMIT {FOUND}"
        );
        if !text.chars().any(char::is_alphanumeric) {
            return Ok(vec![]);
        }
        self.entries(&sql, params![format!("\"{}\"", text.replace('"', "\"\""))])
    }

    pub fn search(&self, query: &str) -> Result<Vec<(i64, Entry)>, Fault> {
        let text = kana::to_hiragana(query);
        if !kana::is_japanese(&text) {
            return self.english(query);
        }
        let found = self.beginning(if kana::is_kana(&text) { "kana" } else { "kanji" }, &text)?;
        // "one" can also be read as Latin letters for おね. What finds nothing as such is English.
        if found.is_empty() && query.is_ascii() { self.english(query) } else { Ok(found) }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::io::Write;

    pub fn archive(dictionary: &Value) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(vec![]));
        zip.start_file("jmdict.json", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(dictionary.to_string().as_bytes()).unwrap();
        zip.finish().unwrap().into_inner()
    }

    fn word(id: u32, kanji: &[&str], kana: &[&str], common: bool, glosses: &[&str]) -> Value {
        let forms = |texts: &[&str]| texts.iter().map(|text| json!({"text": text, "common": common, "tags": []})).collect::<Vec<_>>();
        let example = json!({"source": {}, "text": "x", "sentences": [{"land": "jpn", "text": "例"}, {"land": "eng", "text": "An example"}]});
        json!({"id": id.to_string(), "kanji": forms(kanji), "kana": forms(kana), "sense": [{"partOfSpeech": ["n"], "gloss": glosses.iter().map(|text| json!({"lang": "eng", "text": text})).collect::<Vec<_>>(), "examples": [example]}]})
    }

    #[test]
    fn a_dictionary_is_built_and_searched() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("jmdict.db");
        let words = json!([
            word(1, &["酒"], &["さけ", "ささ"], true, &["alcohol", "sake"]),
            word(2, &["鮭"], &["サケ"], false, &["salmon"]),
            word(3, &["酒屋"], &["さかや"], false, &["alcohol shop \"open\""]),
            word(4, &[], &["ケーキ"], true, &["cake"]),
            word(5, &["お酒"], &["おさけ"], false, &["alcohol"]),
        ]);
        let source = json!({"version": "3.6.2", "languages": ["eng"], "dictDate": "2026-12-21", "tags": {"n": "noun (common)"}, "words": words, "other": {"a": [1]}});
        assert_eq!(build(archive(&source), "r1", &path, &|_| true).unwrap(), 5);
        let dictionary = Dictionary::open(&path).unwrap();
        let ids = |query: &str| dictionary.search(query).unwrap().iter().map(|(id, _)| *id).collect::<Vec<_>>();
        assert_eq!((ids("さけ"), ids("sake"), ids("サケ"), ids("さか")), (vec![1, 2], vec![1, 2], vec![1, 2], vec![3]));
        assert_eq!((ids("酒"), ids("お酒"), ids("ke-ki"), ids("猫")), (vec![1, 3], vec![5], vec![4], vec![]));
        assert_eq!((ids("alcohol"), ids("ALCOHOL shop"), ids("cake")), (vec![1, 5, 3], vec![3], vec![4]));
        for odd in ["\"", "alcohol\"", "a* OR b", "👋", "%", "'; DROP TABLE about"] {
            dictionary.search(odd).unwrap();
        }
        assert_eq!((dictionary.about("release"), dictionary.about("date"), dictionary.about("none")), ("r1".into(), "2026-12-21".into(), String::new()));
        let first = &dictionary.search("酒").unwrap()[0].1;
        assert_eq!((first.kanji.as_deref(), first.kana.as_str(), &first.senses[0].example), (Some("酒"), "さけ", &Some(("例".into(), "An example".into()))));
    }

    #[test]
    fn a_failure_keeps_the_old_dictionary() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("jmdict.db");
        std::fs::write(&path, "old").unwrap();
        let many: Vec<Value> = (1..=1500).map(|id| word(id, &[], &["あ"], false, &["a"])).collect();
        for (bytes, go_on) in [(b"no zip".to_vec(), true), (archive(&json!({"words": []})), true), (archive(&json!([])), true), (archive(&json!({"words": [{"id": "x"}]})), true), (archive(&json!({"words": many})), false)] {
            assert!(build(bytes, "r", &path, &|_| go_on).is_err());
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
        assert!(Dictionary::open(&path).is_err());
    }
}
