//! MLDocs: finds functions and classes of Python libraries for data science by name.
//!
//! The names come from the public list of the MLDocs project. Its newer edition lost TensorFlow, so
//! that command reads the older edition, which still has it.
use crate::kit::{self, Listing, Next, Panel, Shelf, Source};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Mutex};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const FIVE_DAYS: u64 = 5 * 24;
const NEW: Source = Source {
    url: "https://raw.githubusercontent.com/sadanand-singh/mldocs-data/main/data/ml.json",
    file: "ml.json",
    hours: FIVE_DAYS,
    limit: 24 * 1024 * 1024,
};
const OLD: Source = Source { url: "https://raw.githubusercontent.com/lsgrep/mldocs/master/data/ml.json", file: "ml-tensorflow.json", ..NEW };
const MOST: usize = 50;
const SHORT: [(&str, &str); 6] =
    [("sns.", "seaborn."), ("plt.", "matplotlib.pyplot."), ("pt.", "matplotlib."), ("pd.", "pandas."), ("np.", "numpy."), ("sm.", "statsmodels.")];

static NAMES: Shelf<Vec<Entry>> = Mutex::new(BTreeMap::new());

#[derive(Debug)]
struct Entry {
    name: String,
    lower: String,
    address: String,
}

struct Library {
    title: &'static str,
    prefixes: &'static [(&'static str, &'static str)],
    source: Source,
}

fn library(command: &str) -> Option<Library> {
    let (title, prefixes): (_, &[(&str, &str)]) = match command {
        "tf" => ("TensorFlow", &[("tf.", "TensorFlow"), ("tfa.", "TensorFlow Addons"), ("tfio.", "TensorFlow IO"), ("tfds.", "TensorFlow Datasets")]),
        "torch" => ("PyTorch", &[("torch.", "PyTorch")]),
        "pandas" => ("Pandas", &[("pandas.", "Pandas")]),
        "sklearn" => ("scikit-learn", &[("sklearn.", "scikit-learn")]),
        "numpy" => ("NumPy", &[("numpy.", "NumPy")]),
        "matplotlib" => ("Matplotlib", &[("matplotlib.", "Matplotlib"), ("mpl_toolkits.", "Matplotlib")]),
        "seaborn" => ("Seaborn", &[("seaborn.", "Seaborn")]),
        "statsmodels" => ("statsmodels", &[("statsmodels.", "statsmodels")]),
        _ => return None,
    };
    Some(Library { title, prefixes, source: if command == "tf" { OLD } else { NEW } })
}

fn parse(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let all: Value = serde_json::from_slice(bytes).map_err(|_| "The list of functions cannot be read")?;
    let entry = |(name, about): (&String, &Value)| {
        let address = web::safe_link(ui::text(about, "url"))?;
        name.contains('.').then(|| Entry { name: name.clone(), lower: name.to_lowercase(), address })
    };
    let found: Vec<Entry> = all.as_object().into_iter().flatten().filter_map(entry).collect();
    if found.is_empty() { Err("The list of functions is empty".into()) } else { Ok(found) }
}

/// The number of typing mistakes between two words, or `None` when there are more than `most`.
fn mistakes(a: &str, b: &str, most: usize) -> Option<usize> {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > most || a.len() > 60 {
        return None;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let change = corner + usize::from(x != y);
            corner = row[j + 1];
            row[j + 1] = change.min(row[j] + 1).min(corner + 1);
        }
    }
    row.last().copied().filter(|count| *count <= most)
}

/// How well a name fits; smaller is better.
fn fit(name: &str, query: &str, words: &[&str]) -> Option<usize> {
    let last = name.rsplit('.').next().unwrap_or(name);
    if name == query || last == query {
        return Some(0);
    }
    if name.strip_suffix(query).is_some_and(|rest| rest.ends_with('.')) {
        return Some(1);
    }
    if last.starts_with(query) {
        return Some(2);
    }
    if name.starts_with(query) {
        return Some(3);
    }
    if last.contains(query) {
        return Some(4);
    }
    if name.contains(query) {
        return Some(5);
    }
    if words.iter().all(|word| name.contains(word)) {
        return Some(6);
    }
    // Only the last part may be mistyped; the parts before it still have to be in the name.
    let (before, wanted) = query.rsplit_once(['.', ' ']).unwrap_or(("", query));
    if !before.split(['.', ' ']).all(|part| name.contains(part)) {
        return None;
    }
    let most = match wanted.chars().count() {
        0..=3 => return None,
        4..=6 => 1,
        _ => 2,
    };
    mistakes(wanted, last, most).map(|count| 6 + count)
}

/// `np.dot` means `numpy.dot`.
fn written_out(search: &str) -> String {
    let search = search.trim().to_lowercase();
    let known = SHORT.iter().find_map(|(short, long)| Some(format!("{long}{}", search.strip_prefix(short)?)));
    known.unwrap_or(search)
}

fn find<'a>(entries: &'a [Entry], library: &Library, search: &str) -> Vec<&'a Entry> {
    let query = written_out(search);
    if query.is_empty() {
        return vec![];
    }
    let words: Vec<&str> = query.split_whitespace().collect();
    let ours = entries.iter().filter(|entry| library.prefixes.iter().any(|(prefix, _)| entry.name.starts_with(prefix)));
    let mut found: Vec<(usize, &Entry)> = ours.filter_map(|entry| Some((fit(&entry.lower, &query, &words)?, entry))).collect();
    found.sort_by(|(a, x), (b, y)| (a, x.name.len(), &x.name).cmp(&(b, y.name.len(), &y.name)));
    found.into_iter().take(MOST).map(|(_, entry)| entry).collect()
}

async fn show(ctx: &ExtensionContext, command: &str, state: &mut Value, again: bool) -> CoreResult {
    let library = library(command).ok_or("Unknown command")?;
    let search = kit::search(state).to_owned();
    let mut view = View::default();
    let (mut rows, mut trouble, mut note) = (vec![], None, None);
    match kit::load(ctx, &NAMES, library.source, again, parse).await {
        Err(reason) => trouble = Some(reason),
        Ok((entries, remark)) => {
            note = remark;
            for entry in find(&entries, &library, &search) {
                let actions = kit::link_actions(&mut view, &entry.address);
                let from = library.prefixes.iter().find(|(prefix, _)| entry.name.starts_with(prefix)).map(|(_, name)| *name);
                rows.push(kit::with_icon(ui::list_item(&entry.name, &entry.name, "", from, actions), "raycast-code"));
            }
        }
    }
    let ways = vec![view.act("Open the List on GitHub", "open", if command == "tf" { "https://github.com/lsgrep/mldocs" } else { "https://github.com/sadanand-singh/mldocs-data" })];
    let heading = format!("{} Results", rows.len());
    let listing = Listing {
        title: library.title,
        hint: "Search functions and classes",
        rows: if rows.is_empty() { rows } else { vec![ui::section(&heading, rows)] },
        empty: match &trouble {
            Some(reason) => ("The List Cannot Be Loaded", reason),
            None if search.is_empty() => ("Type a Name", "For example a function, a class or a module."),
            None => ("Nothing Found", "No function or class has a name like this."),
        },
        ways,
        ..Default::default()
    };
    let reply = kit::finish(view, state, listing);
    Ok(note.into_iter().fold(reply, |reply, note| kit::with_notice(reply, &note, false)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match kit::begin(ctx, op, payload, state).await {
        Next::Done(result) => result,
        Next::Draw(again) => show(ctx, command, state, again).await,
        Next::Act(..) => show(ctx, command, state, false).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(command: &str, search: &str) -> Vec<String> {
        let list = ["numpy.dot", "numpy.ndarray.dot", "numpy.polynomial.dotted", "numpy.linalg.multi_dot", "numpy.reshape", "numpy.ma.reshape", "torch.dot", "tfds.load", "tf.data.Dataset"];
        let mut all: serde_json::Map<String, Value> = list.iter().map(|name| ((*name).to_owned(), json!({"url": "https://a.example/x"}))).collect();
        all.insert("numpy.bad".into(), json!({"url": "javascript:x"}));
        all.insert("numpy".into(), json!({"url": "https://a.example"}));
        let entries = parse(Value::Object(all).to_string().as_bytes()).unwrap();
        find(&entries, &library(command).unwrap(), search).iter().map(|entry| entry.name.clone()).collect()
    }

    #[test]
    fn exact_names_come_first() {
        assert_eq!(names("numpy", "dot"), ["numpy.dot", "numpy.ndarray.dot", "numpy.polynomial.dotted", "numpy.linalg.multi_dot"]);
        assert_eq!(names("numpy", "np.DOT")[0], "numpy.dot");
        assert_eq!(names("numpy", "ma reshape"), ["numpy.ma.reshape"]);
        assert_eq!(names("tf", "dataset"), ["tf.data.Dataset"]);
        assert_eq!(names("tf", "load"), ["tfds.load"]);
    }

    #[test]
    fn typing_mistakes_are_forgiven() {
        assert_eq!(names("numpy", "reshpe"), ["numpy.reshape", "numpy.ma.reshape"]);
        assert_eq!(names("numpy", "np.ma.reshpe"), ["numpy.ma.reshape"]);
        assert!(names("numpy", "xyz").is_empty() && names("numpy", "  ").is_empty() && names("numpy", "Привет").is_empty());
        assert!(names("numpy", &"👋".repeat(5000)).is_empty());
        assert_eq!((mistakes("kitten", "sitting", 3), mistakes("kitten", "sitting", 2), mistakes("", "a", 1)), (Some(3), None, Some(1)));
    }

    #[test]
    fn damaged_lists_are_refused() {
        for bad in ["", "[]", "{}", "{\"a.b\": 1}", "<html>"] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
