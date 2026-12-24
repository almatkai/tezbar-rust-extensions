//! Vocabulary Builder: one notebook of words and translations per language, kept on this computer.
use crate::shared::{self, array, list, ACT, MORE, RUN, SEARCH};
use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveDateTime, TimeZone};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "vocabulary";
const COLORS: [&str; 7] = ["Red", "Blue", "Green", "Yellow", "Orange", "Purple", "Magenta"];
const TIME: &str = "%Y-%m-%d %H:%M:%S";
const FORMAT_HINT: &str = "Write \"word - translation\" or \"word - translation #es\"";

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// A language by its abbreviation or its name.
fn named<'a>(data: &'a Value, text: &str) -> Option<&'a Value> {
    let languages = list(&data["languages"]);
    let by = |key: &str| languages.iter().find(|l| !ui::text(l, key).is_empty() && same(ui::text(l, key), text));
    by("abbreviation").or_else(|| by("name"))
}

fn by_id<'a>(data: &'a Value, key: &str, id: &str) -> Option<&'a Value> {
    list(&data[key]).iter().find(|item| ui::text(item, "id") == id)
}

/// The language a command shows: the last one chosen in it, or the first.
fn chosen<'a>(data: &'a Value, command: &str) -> Option<&'a Value> {
    by_id(data, "languages", ui::text(&data["selected"], command)).or_else(|| data["languages"].get(0))
}

/// Entries of one language, newest first.
fn notebook<'a>(data: &'a Value, language: &str) -> Vec<&'a Value> {
    let mut entries: Vec<_> = list(&data["entries"]).iter().filter(|e| ui::text(e, "languageId") == language).collect();
    entries.sort_by_key(|e| std::cmp::Reverse(e["timestamp"].as_i64().unwrap_or(0)));
    entries
}

#[derive(Debug, PartialEq)]
struct Submission {
    word: String,
    translation: String,
    language: Option<String>,
}

/// Reads "word - translation #lang". A hyphen inside a word needs no space on either side of it.
fn submission(input: &str) -> Option<Submission> {
    let (word, rest) = input.char_indices().filter(|(_, c)| *c == '-').find_map(|(at, _)| {
        let (before, after) = (&input[..at], &input[at + 1..]);
        let spaced = before.ends_with(char::is_whitespace) || after.starts_with(char::is_whitespace);
        let (before, after) = (before.trim(), after.trim());
        (spaced && !before.is_empty() && !after.is_empty()).then_some((before, after))
    })?;
    let tag = rest.rsplit_once(char::is_whitespace).and_then(|(text, last)| {
        let tag = last.strip_prefix('#')?;
        let valid = !tag.is_empty() && tag.chars().all(|c| c.is_alphanumeric() || c == '_');
        (valid && !text.trim().is_empty()).then(|| (text.trim(), tag.to_owned()))
    });
    let (translation, language) = tag.map_or((rest, None), |(text, tag)| (text, Some(tag)));
    Some(Submission { word: word.into(), translation: translation.into(), language })
}

enum Added {
    New,
    Duplicate,
}

fn add_entry(data: &mut Value, word: &str, translation: &str, language: &str, time: i64) -> Result<Added, String> {
    let (word, translation) = (ui::clean_line(word, 1000), ui::clean_line(translation, 4000));
    if word.is_empty() || translation.is_empty() {
        return Err("Enter both a word and a translation".into());
    }
    if by_id(data, "languages", language).is_none() {
        return Err("That language no longer exists".into());
    }
    if notebook(data, language).iter().any(|e| same(ui::text(e, "word"), &word)) {
        return Ok(Added::Duplicate);
    }
    array(data, "entries").push(json!({
        "id": shared::new_id(), "word": word, "translation": translation, "timestamp": time, "languageId": language,
    }));
    Ok(Added::New)
}

fn add_or_explain(data: &mut Value, word: &str, translation: &str, language: &str) -> Result<(), String> {
    match add_entry(data, word, translation, language, shared::now())? {
        Added::New => Ok(()),
        Added::Duplicate => Err(format!("\"{}\" is already in this notebook", ui::clean_line(word, 100))),
    }
}

fn save_language(data: &mut Value, id: &str, values: &Value) -> Result<(), String> {
    let name = ui::clean_line(ui::text(values, "name"), 200);
    let abbreviation = ui::clean_line(ui::text(values, "abbreviation"), 40);
    if name.is_empty() {
        return Err("Enter the name of the language".into());
    }
    let color = COLORS.iter().find(|c| **c == ui::text(values, "color")).unwrap_or(&COLORS[0]);
    let languages = array(data, "languages");
    if !abbreviation.is_empty()
        && languages.iter().any(|l| ui::text(l, "id") != id && same(ui::text(l, "abbreviation"), &abbreviation))
    {
        return Err(format!("Another language already uses the abbreviation \"{abbreviation}\""));
    }
    let mut language = json!({"name": name, "abbreviation": abbreviation, "color": color});
    if id.is_empty() {
        language["id"] = json!(shared::new_id());
        languages.push(language);
        return Ok(());
    }
    let old = languages.iter_mut().find(|l| ui::text(l, "id") == id).ok_or("That language no longer exists")?;
    language["id"] = json!(id);
    *old = language;
    Ok(())
}

fn save_word(data: &mut Value, id: &str, values: &Value) -> Result<(), String> {
    let word = ui::clean_line(ui::text(values, "word"), 1000);
    let translation = ui::clean_line(ui::text(values, "translation"), 4000);
    if word.is_empty() || translation.is_empty() {
        return Err("Enter both a word and a translation".into());
    }
    let language = by_id(data, "entries", id).ok_or("That word no longer exists")?["languageId"].clone();
    let taken = notebook(data, language.as_str().unwrap_or_default())
        .iter()
        .any(|e| ui::text(e, "id") != id && same(ui::text(e, "word"), &word));
    if taken {
        return Err(format!("\"{word}\" is already in this notebook"));
    }
    if let Some(entry) = array(data, "entries").iter_mut().find(|e| ui::text(e, "id") == id) {
        entry["word"] = json!(word);
        entry["translation"] = json!(translation);
    }
    Ok(())
}

fn parse_time(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    if let Ok(time) = DateTime::parse_from_rfc3339(raw) {
        return Some(time.timestamp_millis());
    }
    let naive = NaiveDateTime::parse_from_str(raw, TIME)
        .or_else(|_| NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %I:%M:%S %p"))
        .or_else(|_| NaiveDate::parse_from_str(raw, "%Y-%m-%d").map(|day| day.and_time(chrono::NaiveTime::MIN)))
        .ok()?;
    Local.from_local_datetime(&naive).earliest().map(|time| time.timestamp_millis())
}

/// Lines of the export format: "time | word - translation".
fn import(data: &mut Value, language: &str, text: &str) -> Result<[usize; 3], String> {
    let [mut added, mut known, mut broken] = [0; 3];
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let parts = line.split_once(" | ").and_then(|(time, rest)| {
            let (word, translation) = rest.split_once(" - ")?;
            let filled = !word.trim().is_empty() && !translation.trim().is_empty();
            filled.then_some((parse_time(time)?, word, translation))
        });
        match parts {
            None => broken += 1,
            Some((time, word, translation)) => match add_entry(data, word, translation, language, time)? {
                Added::New => added += 1,
                Added::Duplicate => known += 1,
            },
        }
    }
    Ok([added, known, broken])
}

fn export(entries: &[&Value]) -> String {
    let lines = entries.iter().map(|e| {
        let time = DateTime::from_timestamp_millis(e["timestamp"].as_i64().unwrap_or(0)).unwrap_or_default();
        let time = time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        format!("{time} | {} - {}\n", ui::text(e, "word"), ui::text(e, "translation"))
    });
    lines.collect()
}

/// A language name as the start of a file name.
fn file_stem(name: &str) -> String {
    let safe: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    let safe = safe.split('-').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-");
    format!("{}-vocab", if safe.is_empty() { "notebook" } else { &safe }.chars().take(60).collect::<String>())
}

/// How many entries were added today and since Monday.
fn recent_counts(entries: &[&Value], today: NaiveDate) -> (usize, usize) {
    let monday = today - Days::new(today.weekday().num_days_from_monday().into());
    let since = |day: NaiveDate| {
        let added = |e: &&&Value| {
            let time = Local.timestamp_millis_opt(e["timestamp"].as_i64().unwrap_or(0)).single();
            time.is_some_and(|time| time.date_naive() >= day)
        };
        entries.iter().filter(added).count()
    };
    (since(today), since(monday))
}

fn no_languages(mut view: View, state: &mut Value) -> Value {
    let add = view.action("Add New Language", "language-form", "");
    let empty = ui::empty("List.EmptyView", "No languages yet", "Add a language to start a notebook for it.", &[add]);
    shared::finish(view, state, "Languages", shared::search_list("", "Search", vec![empty]))
}

fn words_view(data: &Value, state: &mut Value) -> Value {
    let mut view = View::default();
    let Some(language) = chosen(data, "search-words") else { return no_languages(view, state) };
    let query = ui::text(state, "query").trim().to_owned();
    let entries = notebook(data, ui::text(language, "id"));
    let shown: Vec<_> = entries
        .iter()
        .filter(|e| shared::contains(&format!("{} - {}", ui::text(e, "word"), ui::text(e, "translation")), &query))
        .collect();
    let limit = shared::limit(state);
    let tag = match ui::text(language, "abbreviation") {
        "" => ui::text(language, "name"),
        abbreviation => abbreviation,
    };
    let mut rows = vec![];
    for entry in shown.iter().take(limit) {
        let (id, word) = (ui::text(entry, "id"), ui::text(entry, "word"));
        let actions = vec![
            view.action("Copy Word", "copy", word),
            view.action("Edit Word", "word-form", id),
            view.action("Delete Word", "delete-word", id),
        ];
        shared::shortcut(&mut view, &actions[1], false, "e");
        shared::shortcut(&mut view, &actions[2], false, "d");
        let title = format!("{word} - {}", ui::text(entry, "translation"));
        let added = shared::local_time(entry["timestamp"].as_i64().unwrap_or(0), TIME);
        rows.push(ui::list_item(id, &title, &added, Some(tag), actions));
    }
    let mut sections = vec![];
    if !query.is_empty() {
        let ready = submission(&query).is_some();
        let add = view.action("Add Word", "add-word", query.as_str());
        let hint = if ready { "" } else { FORMAT_HINT };
        let row = ui::list_item("add", &format!("Add \"{}\"", ui::clean_line(&query, 200)), hint, None, vec![add]);
        sections.push(ui::section("New word", vec![row]));
        // Enter adds a complete entry; while searching it acts on the first match.
        if !rows.is_empty() {
            let place = usize::from(ready);
            sections.insert(place, ui::section(&format!("{} found", shared::count(shown.len(), "word")), rows));
        }
    } else if rows.is_empty() {
        sections.push(ui::empty("List.EmptyView", "This notebook is empty", FORMAT_HINT, &[]));
    } else {
        sections.push(ui::section(&shared::count(entries.len(), "word"), rows));
    }
    let options = list(&data["languages"]).iter().map(|l| (ui::text(l, "id"), ui::text(l, "name")));
    let menu = view.dropdown("Language", ui::text(language, "id"), "language", options);
    let mut root = shared::search_list(&query, "Search, or write \"word - translation\" to add it", sections);
    root["props"]["searchBarAccessory"] = menu;
    root["props"]["pagination"] = json!({"hasMore": shown.len() > limit, "pageSize": shared::PAGE});
    shared::finish(view, state, "Words", root)
}

fn languages_view(data: &Value, state: &mut Value) -> Value {
    let mut view = View::default();
    let languages = list(&data["languages"]);
    if languages.is_empty() {
        return no_languages(view, state);
    }
    let rows = languages.iter().map(|language| {
        let id = ui::text(language, "id");
        let actions = vec![
            view.action("Edit Language", "language-form", id),
            view.action("Add New Language", "language-form", ""),
            view.action("Delete Language", "delete-language", id),
        ];
        shared::shortcut(&mut view, &actions[0], false, "e");
        shared::shortcut(&mut view, &actions[1], false, "n");
        shared::shortcut(&mut view, &actions[2], false, "d");
        let words = shared::count(notebook(data, id).len(), "word");
        ui::list_item(id, ui::text(language, "name"), &words, Some(ui::text(language, "abbreviation")), actions)
    });
    let rows = rows.collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search languages"}), rows);
    shared::finish(view, state, "Languages", root)
}

fn statistics_view(data: &Value, state: &mut Value) -> Value {
    const SHOWN: usize = 500;
    let mut view = View::default();
    let Some(language) = chosen(data, "statistics-and-overview") else { return no_languages(view, state) };
    let entries = notebook(data, ui::text(language, "id"));
    let (today, week) = recent_counts(&entries, Local::now().date_naive());
    let mut markdown = format!(
        "# {}\n\n| Words | Added today | Added this week |\n| --- | --- | --- |\n| {} | {today} | {week} |\n",
        ui::escape_markdown(ui::text(language, "name")),
        entries.len()
    );
    for entry in entries.iter().take(SHOWN) {
        markdown.push_str(&format!(
            "\n- **{}**: {} ({})",
            ui::escape_markdown(ui::text(entry, "word")),
            ui::escape_markdown(ui::text(entry, "translation")),
            shared::local_time(entry["timestamp"].as_i64().unwrap_or(0), "%Y-%m-%d %H:%M"),
        ));
    }
    if entries.len() > SHOWN {
        markdown.push_str(&format!("\n\nThe newest {SHOWN} words are listed. Export writes all of them."));
    }
    let mut actions = vec![];
    for (index, other) in list(&data["languages"]).iter().enumerate().take(50) {
        if ui::text(other, "id") != ui::text(language, "id") {
            let id = view.action(&format!("Show {}", ui::text(other, "name")), "pick-language", ui::text(other, "id"));
            if index < 5 {
                shared::shortcut(&mut view, &id, false, &(index + 1).to_string());
            }
            actions.push(id);
        }
    }
    let import = view.action("Import from File", "import-form", Value::Null);
    shared::shortcut(&mut view, &import, false, "i");
    let export = view.action("Export", "export-form", Value::Null);
    shared::shortcut(&mut view, &export, true, "e");
    actions.extend([import, export]);
    shared::finish(view, state, "Statistics", shared::detail(&ui::bounded(&markdown, 1_000_000), &actions))
}

fn form_view(data: &Value, state: &mut Value) -> CoreResult {
    let mut view = View::default();
    let back = Some(view.callback("back", Value::Null));
    let id = ui::text(&state["form"], "id").to_owned();
    let (title, submit, fields) = match ui::text(&state["form"], "kind") {
        "language" => {
            let old = by_id(data, "languages", &id).cloned().unwrap_or_default();
            let (title, button) = if id.is_empty() { ("Add Language", "Add Language") } else { ("Edit Language", "Update Language") };
            let colors = COLORS.map(|c| ui::node("Form.Dropdown.Item", json!({"value": c, "title": c}), vec![]));
            let color = COLORS.iter().find(|c| **c == ui::text(&old, "color")).unwrap_or(&COLORS[0]);
            let mut menu = shared::field("Dropdown", "color", "Color", json!({"defaultValue": color}));
            menu["children"] = json!(colors);
            let fields = vec![
                shared::field("TextField", "name", "Language", json!({"placeholder": "Spanish", "required": true, "defaultValue": ui::text(&old, "name")})),
                shared::field("TextField", "abbreviation", "Abbreviation", json!({"placeholder": "es (optional)", "defaultValue": ui::text(&old, "abbreviation")})),
                menu,
                shared::description("", "The abbreviation is shown next to words and works in Quick Add."),
            ];
            (title, view.submit(button, "save-language", id), fields)
        }
        "word" => {
            let old = by_id(data, "entries", &id).ok_or("That word no longer exists")?;
            let fields = [("word", "Word"), ("translation", "Translation")]
                .map(|(key, title)| shared::field("TextField", key, title, json!({"required": true, "defaultValue": ui::text(old, key)})));
            ("Edit Word", view.submit("Save Changes", "save-word", id), fields.to_vec())
        }
        "import" => {
            let picker = json!({"allowMultipleSelection": false, "canChooseDirectories": false, "required": true});
            let fields = vec![
                shared::field("FilePicker", "files", "Text File", picker),
                shared::description("Format", "One word per line: 2026-01-31T10:00:00Z | word - translation"),
            ];
            ("Import", view.submit("Import", "import", Value::Null), fields)
        }
        _ => {
            let folder = shared::downloads()?.to_string_lossy().into_owned();
            let fields = vec![shared::field("TextField", "directory", "Folder", json!({"required": true, "defaultValue": folder}))];
            ("Export", view.submit("Export", "export", Value::Null), fields)
        }
    };
    Ok(shared::finish(view, state, title, shared::form(back, &[submit], fields)))
}

async fn show(ctx: &ExtensionContext, command: &str, state: &mut Value) -> CoreResult {
    let data = sdk::read_store(ctx, STORE).await?;
    if state["form"].is_object() {
        return form_view(&data, state);
    }
    Ok(match command {
        "manage-languages" => languages_view(&data, state),
        "statistics-and-overview" => statistics_view(&data, state),
        _ => words_view(&data, state),
    })
}

/// Shows the command's main screen with a notice about what was done.
async fn done(ctx: &ExtensionContext, command: &str, state: &mut Value, message: &str) -> CoreResult {
    state["form"] = Value::Null;
    Ok(shared::with_toast(show(ctx, command, state).await?, message, true))
}

async fn quick_add(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let arguments = &payload["argumentValues"];
    let (word, translation) = (ui::text(arguments, "word").to_owned(), ui::text(arguments, "translation").to_owned());
    let mut wanted = ui::text(arguments, "language").trim();
    if wanted.is_empty() {
        wanted = ui::text(&payload["preferences"], "defaultLanguage").trim();
    }
    if wanted.is_empty() {
        return Err("Enter a language, or set a default language in the settings of Quick Add".into());
    }
    let wanted = wanted.to_owned();
    let name = shared::change(ctx, STORE, move |data| {
        let Some(language) = named(data, &wanted).cloned() else {
            return Err(format!("There is no language \"{wanted}\". Add it with Manage Languages."));
        };
        add_or_explain(data, &word, &translation, ui::text(&language, "id"))?;
        Ok(ui::text(&language, "name").to_owned())
    })
    .await?;
    Ok(sdk::no_view(&format!("Word added to {name}")))
}

async fn add_word(ctx: &ExtensionContext, command: &str, state: &mut Value, text: &str) -> CoreResult {
    let entry = submission(text).ok_or(FORMAT_HINT)?;
    let message = format!("\"{}\" added", ui::clean_line(&entry.word, 100));
    let place = command.to_owned();
    shared::change(ctx, STORE, move |data| {
        let language = match &entry.language {
            Some(tag) => named(data, tag).ok_or_else(|| format!("There is no language \"{tag}\""))?,
            None => chosen(data, &place).ok_or("Add a language first")?,
        };
        let id = ui::text(language, "id").to_owned();
        add_or_explain(data, &entry.word, &entry.translation, &id)
    })
    .await?;
    state["query"] = json!("");
    done(ctx, command, state, &message).await
}

async fn select(ctx: &ExtensionContext, command: &str, state: &mut Value, id: &str) -> CoreResult {
    let (place, id) = (command.to_owned(), id.to_owned());
    shared::change(ctx, STORE, move |data| {
        if by_id(data, "languages", &id).is_some() {
            if !data["selected"].is_object() {
                data["selected"] = json!({});
            }
            data["selected"][&place] = json!(id);
        }
        Ok(())
    })
    .await?;
    state["limit"] = Value::Null;
    show(ctx, command, state).await
}

async fn delete(ctx: &ExtensionContext, command: &str, state: &mut Value, key: &'static str, id: &str) -> CoreResult {
    let data = sdk::read_store(ctx, STORE).await?;
    let Some(item) = by_id(&data, key, id) else { return show(ctx, command, state).await };
    let (question, detail) = if key == "languages" {
        let words = shared::count(notebook(&data, id).len(), "word");
        (format!("Delete {}?", ui::text(item, "name")), format!("The language and its {words} are deleted for good."))
    } else {
        (format!("Delete \"{}\"?", ui::text(item, "word")), "The word is removed from its notebook for good.".into())
    };
    if !shared::confirm(ctx, &question, &detail, "Delete").await? {
        return Ok(sdk::unchanged());
    }
    let id = id.to_owned();
    shared::change(ctx, STORE, move |data| {
        array(data, key).retain(|item| ui::text(item, "id") != id);
        if key == "languages" {
            array(data, "entries").retain(|entry| ui::text(entry, "languageId") != id);
        }
        Ok(())
    })
    .await?;
    done(ctx, command, state, if key == "languages" { "Language deleted" } else { "Word deleted" }).await
}

async fn import_file(ctx: &ExtensionContext, command: &str, state: &mut Value, values: &Value) -> CoreResult {
    let path = shared::picked(&values["files"]).ok_or("Choose a file to import")?;
    let text = shared::read_text(path).await?;
    let place = command.to_owned();
    let [added, known, broken] = shared::change(ctx, STORE, move |data| {
        let id = ui::text(chosen(data, &place).ok_or("Add a language first")?, "id").to_owned();
        import(data, &id, &text)
    })
    .await?;
    let message = format!("{} added, {known} already known, {broken} not readable", shared::count(added, "word"));
    if added == 0 {
        return Err(format!("Nothing was imported: {message}"));
    }
    done(ctx, command, state, &message).await
}

async fn export_file(ctx: &ExtensionContext, command: &str, state: &mut Value, values: &Value) -> CoreResult {
    let folder = shared::expand_home(ui::text(values, "directory"))?;
    let data = sdk::read_store(ctx, STORE).await?;
    let language = chosen(&data, command).ok_or("Add a language first")?;
    let entries = notebook(&data, ui::text(language, "id"));
    let path = shared::write_new(folder, &file_stem(ui::text(language, "name")), "txt", export(&entries)).await?;
    // The file is written; not being able to show it is no failure.
    let _ = ctx.host("host.shell.reveal", json!({"path": path.to_string_lossy()})).await;
    done(ctx, command, state, &format!("Exported to {}", path.display())).await
}

async fn act(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else { return show(ctx, command, state).await };
    let value = data.as_str().unwrap_or_default().to_owned();
    let form = payload["formValues"].clone();
    match verb.as_str() {
        "copy" => ui::copy_text(ctx, &value, "Word copied").await,
        "language" => select(ctx, command, state, ui::text(&form, "value")).await,
        "pick-language" => select(ctx, command, state, &value).await,
        "add-word" => add_word(ctx, command, state, &value).await,
        "delete-word" => delete(ctx, command, state, "entries", &value).await,
        "delete-language" => delete(ctx, command, state, "languages", &value).await,
        "save-language" => {
            let message = if value.is_empty() { "Language added" } else { "Language updated" };
            shared::change(ctx, STORE, move |data| save_language(data, &value, &form)).await?;
            done(ctx, command, state, message).await
        }
        "save-word" => {
            shared::change(ctx, STORE, move |data| save_word(data, &value, &form)).await?;
            done(ctx, command, state, "Word updated").await
        }
        "import" => import_file(ctx, command, state, &form).await,
        "export" => export_file(ctx, command, state, &form).await,
        "back" => {
            state["form"] = Value::Null;
            show(ctx, command, state).await
        }
        other => {
            if let Some(kind) = other.strip_suffix("-form") {
                state["form"] = json!({"kind": kind, "id": value});
            }
            show(ctx, command, state).await
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN if command == "quick-add" => quick_add(ctx, payload).await,
        RUN | SEARCH => {
            state["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 5000));
            state["limit"] = Value::Null;
            show(ctx, command, state).await
        }
        MORE => {
            state["limit"] = json!(shared::limit(state) + shared::PAGE);
            show(ctx, command, state).await
        }
        ACT => act(ctx, command, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> Value {
        json!({"languages": [{"id": "l1", "name": "Spanish", "abbreviation": "es"}, {"id": "l2", "name": "Русский", "abbreviation": ""}]})
    }

    #[test]
    fn entries_are_read_from_the_search_field() {
        let read = |text: &str| submission(text).map(|s| (s.word, s.translation, s.language));
        let entry = |a: &str, b: &str, c: Option<&str>| Some((a.to_owned(), b.to_owned(), c.map(str::to_owned)));
        assert_eq!(read("hola - hello"), entry("hola", "hello", None));
        assert_eq!(read("well-known - bekannt #de"), entry("well-known", "bekannt", Some("de")));
        assert_eq!(read("дом- house 😀"), entry("дом", "house 😀", None));
        assert_eq!(read("a -#x"), entry("a", "#x", None));
        for bad in ["", "-", "hola", "well-known", " - hello", "hola - "] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_word_is_stored_once_per_language() {
        let mut data = data();
        assert!(add_or_explain(&mut data, "Дом", "house", "l2").is_ok());
        assert!(add_or_explain(&mut data, "дом", "home", "l2").unwrap_err().contains("already"));
        assert!(add_or_explain(&mut data, "дом", "house", "l1").is_ok());
        assert!(add_or_explain(&mut data, "x", "y", "gone").is_err());
        assert!(add_or_explain(&mut data, " ", "y", "l1").is_err());
        assert_eq!(list(&data["entries"]).len(), 2);
    }

    #[test]
    fn abbreviations_are_unique_and_edits_keep_the_id() {
        let mut data = data();
        let taken = json!({"name": "Other", "abbreviation": "ES", "color": "Blue"});
        assert!(save_language(&mut data, "", &taken).is_err());
        assert!(save_language(&mut data, "l1", &taken).is_ok());
        assert_eq!(data["languages"][0], json!({"id": "l1", "name": "Other", "abbreviation": "ES", "color": "Blue"}));
        assert!(save_language(&mut data, "", &json!({"name": "No abbreviation"})).is_ok());
        assert!(save_language(&mut data, "", &json!({"name": " "})).is_err());
        assert_eq!(named(&data, "es").unwrap()["id"], "l1");
        assert_eq!(named(&data, "русский").unwrap()["id"], "l2");
        assert!(named(&data, "").is_none());
    }

    #[test]
    fn an_export_can_be_imported_again() {
        let mut first = data();
        add_entry(&mut first, "año", "year - 12 months", "l1", 1_700_000_000_123).unwrap();
        add_entry(&mut first, "luz", "light | lamp", "l1", 1_700_000_100_000).unwrap();
        let text = export(&notebook(&first, "l1"));
        assert!(text.starts_with("2023-11-14T22:15:00.000Z | luz - light | lamp\n"), "{text}");
        let mut second = data();
        let mixed = format!("{text}\nbroken line\nnot a date | a - b\n2024-01-02 | a - b\n2024-01-02 03:04:05 PM | c - d\n");
        assert_eq!(import(&mut second, "l1", &mixed).unwrap(), [4, 0, 2]);
        assert_eq!(import(&mut second, "l1", &text).unwrap(), [0, 2, 0]);
        let year = notebook(&second, "l1").into_iter().find(|e| e["word"] == "año").unwrap().clone();
        assert_eq!((&year["translation"], &year["timestamp"]), (&json!("year - 12 months"), &json!(1_700_000_000_123_i64)));
    }

    #[test]
    fn counts_start_at_midnight_and_on_monday() {
        let at = |day: &str| json!({"timestamp": parse_time(&format!("{day} 12:00:00")).unwrap()});
        let entries = [at("2026-12-24"), at("2026-12-21"), at("2026-12-20"), json!({})];
        let entries: Vec<_> = entries.iter().collect();
        assert_eq!(recent_counts(&entries, NaiveDate::from_ymd_opt(2026, 12, 24).unwrap()), (1, 2));
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(file_stem("Old Norse"), "old-norse-vocab");
        assert_eq!(file_stem("../Русский: x"), "русский-x-vocab");
        assert_eq!(file_stem("😀"), "notebook-vocab");
    }
}
