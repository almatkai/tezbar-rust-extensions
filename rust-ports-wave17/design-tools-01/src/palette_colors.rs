//! Color Palette Manager: palettes of up to 15 HEX colours, typed, pasted or made by Tezbar AI.
mod export;

use crate::kit::{self, text, After, App, Fault, View};
use chrono::Utc;
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "palettes";
const NAME: usize = 30;
const DESCRIPTION: usize = 150;
const MOST: usize = 15;
/// How many colours the AI makes when nobody says a number.
const USUAL: usize = 10;

struct Palettes {
    command: String,
}

fn is_colour(raw: &str) -> bool {
    raw.strip_prefix('#').is_some_and(|hex| matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The saved palettes, newest first, and the keywords that all of them share.
fn shape(saved: &Value) -> (Vec<Value>, Vec<String>) {
    let whole = |p: &&Value| p["id"].is_string() && p["name"].is_string() && kit::strings(&p["colors"]).iter().any(|c| is_colour(c));
    (kit::array(&saved["palettes"]).iter().filter(whole).cloned().collect(), kit::strings(&saved["keywords"]))
}

async fn edit<T: Send + 'static>(ctx: &ExtensionContext, work: impl FnOnce(&mut Vec<Value>, &mut Vec<String>) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    kit::change(ctx, STORE, move |saved| {
        let (mut palettes, mut keywords) = shape(saved);
        let answer = work(&mut palettes, &mut keywords)?;
        *saved = json!({"palettes": palettes, "keywords": keywords});
        Ok(answer)
    })
    .await
}

/// Cuts at the end of a word, so that a long answer of the AI fits into a field.
fn clamp(raw: &str, most: usize) -> String {
    let line = ui::clean_line(raw.trim().trim_matches(['"', '\'', '`', '*']), 2000);
    if line.chars().count() <= most {
        return line;
    }
    let cut: String = line.chars().take(most + 1).collect();
    let whole = cut.rsplit_once(' ').map(|(start, _)| start.trim_end().to_owned()).filter(|start| !start.is_empty());
    whole.unwrap_or_else(|| line.chars().take(most).collect())
}

/// The JSON list in an answer, which some models wrap into other text.
fn answered_colours(raw: &str) -> Vec<String> {
    let inside = raw.find('[').and_then(|start| raw.get(start..=raw.rfind(']')?));
    let list: Value = inside.and_then(|text| serde_json::from_str(text).ok()).unwrap_or_default();
    kit::strings(&list).iter().map(|c| c.trim().to_uppercase()).filter(|c| is_colour(c)).take(MOST).collect()
}

fn wanted_count(raw: &str) -> usize {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() { USUAL } else { digits.parse().unwrap_or(MOST).clamp(1, MOST) }
}

fn keyword_ok(word: &str) -> bool {
    let plain = word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    plain && (2..=20).contains(&word.len()) && !word.starts_with('-') && !word.ends_with('-')
}

struct Pasted {
    colours: Vec<String>,
    wrong: Vec<String>,
    doubles: usize,
}

/// Splits a pasted list. New lines separate colours too, whatever the separator is.
fn pasted(raw: &str, separator: &str) -> Pasted {
    let mut found = Pasted { colours: vec![], wrong: vec![], doubles: 0 };
    let mut seen = HashSet::new();
    let parts = raw.lines().flat_map(|line| line.split(separator)).map(str::trim).filter(|part| !part.is_empty());
    for part in parts {
        if !is_colour(part) {
            found.wrong.push(ui::clean_line(part, 40));
        } else if seen.insert(part.to_lowercase()) {
            found.colours.push(part.to_owned());
        } else {
            found.doubles += 1;
        }
    }
    found
}

/// The colour fields of the form in their order.
fn colour_fields(values: &Value) -> Vec<String> {
    (1..=MOST).map(|n| text(values, &format!("color{n}")).trim().to_owned()).collect()
}

fn blank(colours: &[String]) -> Value {
    let mut values = json!({});
    for (n, colour) in colours.iter().take(MOST).enumerate() {
        values[format!("color{}", n + 1)] = json!(colour);
    }
    values
}

/// A filled form for a palette. Its `id` is only set when the palette itself is edited.
fn form_for(palette: &Value) -> Value {
    let colours = kit::strings(&palette["colors"]);
    let mut values = blank(&colours);
    for name in ["name", "description", "mode", "keywords"] {
        values[name] = palette[name].clone();
    }
    json!({"kind": "save", "id": palette["id"], "count": colours.len().clamp(1, MOST), "values": values})
}

fn list_screen() -> Value {
    json!({"kind": "list", "server": true, "query": ""})
}

impl Palettes {
    fn common_fields(&self, screen: &Value) -> Vec<Value> {
        let keywords: Vec<Value> = kit::array(&screen["keywords"]).iter().map(|k| json!([k, k])).collect();
        vec![
            kit::field("TextField", "name", "Name*", screen, "", json!({"placeholder": "For example Sunset Warm"})),
            kit::field("TextField", "description", "Description", screen, "", json!({"placeholder": "Optional"})),
            kit::field("Dropdown", "mode", "Mode*", screen, "light", json!({"options": [["light", "Light Color Palette"], ["dark", "Dark Color Palette"]]})),
            kit::field("TagPicker", "keywords", "Keywords", screen, json!([]), json!({"options": keywords})),
            kit::field("TextField", "newKeywords", "Update Keywords", screen, "", json!({"placeholder": "warm, summer, !remove-this"})),
        ]
    }

    fn form(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let mut ids = vec![view.submit("Save Palette", "save", Value::Null)];
        let mut fields = vec![];
        let importing = screen["kind"] == "import";
        if importing {
            fields.push(kit::field("TextArea", "pasted", "Colors*", screen, "", json!({"placeholder": "#FF5733;#00FF00;#1E90FF"})));
            fields.push(kit::field("TextField", "separator", "Separator*", screen, ";", json!({"placeholder": ";"})));
        }
        fields.extend(self.common_fields(screen));
        fields.push(kit::describe("", "Type keywords with commas between them, then use “Add Keywords”. A “!” in front removes a keyword from the list."));
        ids.push(view.submit("Add Keywords", "keywords", Value::Null));
        if !importing {
            let count = screen["count"].as_u64().unwrap_or(1);
            for n in 1..=count {
                let title = format!("{n}. Color{}", if n == 1 { "*" } else { "" });
                fields.push(kit::field("TextField", &format!("color{n}"), &title, screen, "", json!({"placeholder": "#FF5733 or #F57"})));
            }
            ids.push(view.submit("Preview Palette", "preview", Value::Null));
            kit::key(view, &["cmd", "shift"], "p");
            if count < MOST as u64 {
                ids.push(view.submit("Add New Empty Color Field", "add-color", Value::Null));
                kit::key(view, &["cmd"], "n");
            }
            if count > 1 {
                // The app tells which field had the focus only when the action runs.
                ids.push(view.submit("Remove Color", "drop-color", Value::Null));
                kit::key(view, &["ctrl"], "x");
            }
        }
        ids.push(view.submit("Clear Form", "clear", Value::Null));
        kit::key(view, &["ctrl"], "r");
        let title = if importing { "Import Color Palette" } else if screen["id"].is_string() { "Edit Color Palette" } else { "Save Color Palette" };
        (title.into(), ui::node("Form", json!({"actionIds": ids}), fields))
    }

    fn list(&self, screen: &Value, view: &mut View) -> Value {
        let query = text(screen, "query");
        let all = kit::array(&screen["palettes"]);
        let fits = |p: &&Value| kit::matches(query, &[text(p, "name"), text(p, "description"), &kit::strings(&p["keywords"]).join(" ")]);
        let mut rows: Vec<Value> = all.iter().filter(fits).map(|palette| self.row(palette, view)).collect();
        let mut props = self.frame(screen, view);
        props["isShowingDetail"] = json!(!rows.is_empty());
        if rows.is_empty() {
            let ids = [view.action("Create Palette", "push", json!({"kind": "save", "count": 1}))];
            let (title, message) = if all.is_empty() { ("No Color Palettes Yet", "Create your first palette.") } else { ("No Matches", "Try another name or keyword.") };
            rows.push(ui::empty("List.EmptyView", title, message, &ids));
        }
        ui::node("List", props, rows)
    }

    fn row(&self, palette: &Value, view: &mut View) -> Value {
        let (id, name) = (text(palette, "id"), text(palette, "name"));
        let colours = kit::strings(&palette["colors"]);
        let mut actions = vec![view.action("Preview Palette", "push", json!({"kind": "preview", "palette": palette}))];
        actions.push(view.action("Edit Palette", "push", form_for(palette)));
        kit::key(view, &["cmd"], "e");
        actions.push(view.action("Duplicate Palette", "duplicate", json!(id)));
        kit::key(view, &["cmd"], "d");
        self.copies(palette, view, &mut actions);
        actions.push(view.action("Create Palette", "push", json!({"kind": "save", "count": 1})));
        kit::key(view, &["cmd"], "n");
        actions.push(view.action("Delete Palette", "delete", json!({"id": id, "name": name})));
        kit::key(view, &["ctrl"], "x");
        let mut row = kit::row(id, name, "", "", &[&colours.len().to_string()], actions);
        row["props"]["icon"] = json!({"source": "raycast-circle", "tintColor": colours.first()});
        let mode = if palette["mode"] == "dark" { "Dark" } else { "Light" };
        let mut lines = vec![kit::fact(kit::SIDE, "Mode", mode)];
        let keywords = kit::strings(&palette["keywords"]);
        if !keywords.is_empty() {
            let labels: Vec<(&str, &str)> = keywords.iter().map(|k| (k.as_str(), "")).collect();
            lines.push(kit::tags(kit::SIDE, "Keywords", &labels));
        }
        lines.extend(colours.iter().enumerate().map(|(n, c)| kit::tags(kit::SIDE, &format!("Color {}", n + 1), &[(c, c)])));
        kit::aside(&mut row, &ui::escape_markdown(text(palette, "description")), lines);
        row
    }

    fn copies(&self, palette: &Value, view: &mut View, actions: &mut Vec<String>) {
        for (title, copied) in export::all(palette, Utc::now()) {
            actions.push(kit::copy(view, title, &copied, "Palette Copied"));
        }
        actions.push(kit::copy(view, "Copy Link to Coolors.co", &export::coolors(palette), "Link Copied"));
        kit::key(view, &["cmd", "shift"], ",");
    }

    fn preview(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let palette = &screen["palette"];
        let items = kit::strings(&palette["colors"]).into_iter().enumerate().map(|(n, colour)| {
            let title = format!("Color {}", n + 1);
            let mut ids = vec![kit::copy(view, &format!("Copy {title}"), &colour, "Color Copied")];
            // An unsaved palette has no name to export.
            if palette["id"].is_string() {
                self.copies(palette, view, &mut ids);
            }
            ui::node("Grid.Item", json!({"id": n.to_string(), "title": title, "subtitle": colour, "content": {"color": colour}, "actionIds": ids}), vec![])
        });
        let mut items: Vec<Value> = items.collect();
        if items.is_empty() {
            items.push(ui::empty("Grid.EmptyView", "No Colors to Preview", "Go back and type at least one color such as #FF5733.", &[]));
        }
        let name = text(palette, "name");
        (if name.is_empty() { "Palette Preview" } else { name }.into(), ui::node("Grid", json!({"columns": 5}), items))
    }

    fn made(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let colours = kit::strings(&screen["colors"]);
        let picked: HashSet<u64> = kit::array(&screen["picked"]).iter().filter_map(Value::as_u64).collect();
        let items = colours.iter().zip(0u64..).map(|(colour, n)| {
            let on = picked.contains(&n);
            let mut ids = vec![view.action(&format!("{} Color {colour}", if on { "Deselect" } else { "Select" }), "pick", json!(n))];
            kit::key(view, &["cmd"], "s");
            if !picked.is_empty() {
                ids.push(view.action(&format!("Save {} as Palette", kit::plural(picked.len(), "Color")), "keep", Value::Null));
                kit::key(view, &["cmd", "shift"], "enter");
                ids.push(view.action("Clear Selection", "pick-none", Value::Null));
                kit::key(view, &["cmd", "shift"], "z");
            }
            if picked.len() < colours.len() {
                ids.push(view.action("Select All Colors", "pick-all", Value::Null));
                kit::key(view, &["cmd", "shift"], "a");
            }
            ids.push(kit::copy(view, "Copy Color", colour, "Color Copied"));
            ids.push(view.action("Create Other Colors", "again", Value::Null));
            let title = format!("{}{colour}", if on { "✓ " } else { "" });
            ui::node("Grid.Item", json!({"id": n.to_string(), "title": title, "content": {"color": colour}, "actionIds": ids}), vec![])
        });
        let items = items.collect();
        ("AI Colors".into(), ui::node("Grid", json!({"columns": 5}), items))
    }

    /// Asks Tezbar AI once per opened command; drawing the screen again costs nothing.
    async fn create(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if !screen["colors"].is_null() {
            return Ok(());
        }
        let (idea, mood) = (text(screen, "prompt").to_owned(), text(screen, "creativity").to_owned());
        if idea.trim().is_empty() {
            return Err(Fault::titled("Say What to Create", "Open the command again and describe the colors, for example “a foggy forest”."));
        }
        let level = match mood.as_str() {
            "low" => "Stay close to the obvious colors.",
            "high" => "Surprise with less expected colors.",
            "maximum" => "Be as unusual and bold as you can.",
            _ => "Balance expected and fresh colors.",
        };
        let count = screen["count"].as_u64().unwrap_or(USUAL as u64);
        let task = format!("Choose {count} colors that fit this idea: {idea}\n{level}\nAnswer with a JSON array of six-digit HEX strings and nothing else, like [\"#1B4332\",\"#D8F3DC\"]. Answer [] if the idea cannot be turned into colors.");
        let colours = answered_colours(&ask(ctx, &task).await?);
        if colours.is_empty() {
            return Err(Fault::titled("No Colors", "Tezbar AI did not answer with colors. Try again, or describe the idea in other words."));
        }
        // Texts are a convenience for the form; the colours are shown without them too.
        let about = ask(ctx, &format!("Describe a color palette for this idea in one sentence of at most {DESCRIPTION} characters: {idea}\nIts colors: {}\nAnswer with the plain sentence only.", colours.join(", "))).await;
        let about = clamp(&about.unwrap_or_default(), DESCRIPTION);
        let name = ask(ctx, &format!("Name a color palette for this idea in at most {NAME} characters: {idea}\nIts description: {about}\nAnswer with the plain name only.")).await;
        (screen["name"], screen["description"]) = (json!(clamp(&name.unwrap_or_default(), NAME)), json!(about));
        (screen["colors"], screen["picked"]) = (json!(colours), json!([]));
        Ok(())
    }

    /// Takes the keywords of the text field into the shared list and into the choice.
    async fn keywords(&self, ctx: &ExtensionContext, mut values: Value, screen: &mut Value) -> Result<After, Fault> {
        let raw = text(&values, "newKeywords").to_lowercase();
        let words: Vec<&str> = raw.split(',').map(str::trim).filter(|w| !w.is_empty()).collect();
        if words.is_empty() {
            return kit::wrong(screen, vec![("newKeywords", "Type at least one keyword".into())]).map(|()| After::Redraw);
        }
        if let Some(bad) = words.iter().find(|w| !keyword_ok(w.strip_prefix('!').unwrap_or(w))) {
            let said = format!("“{}” is not possible: use 2 to 20 letters, digits or “-” in the middle", ui::clean_line(bad, 40));
            return kit::wrong(screen, vec![("newKeywords", said)]).map(|()| After::Redraw);
        }
        let (gone, new): (Vec<&str>, Vec<&str>) = words.iter().partition(|w| w.starts_with('!'));
        let gone: Vec<String> = gone.iter().filter_map(|w| w.strip_prefix('!')).map(str::to_owned).collect();
        let new: Vec<String> = new.into_iter().map(str::to_owned).collect();
        let mut chosen = kit::strings(&values["keywords"]);
        chosen.retain(|k| !gone.contains(k));
        for word in &new {
            if !chosen.contains(word) {
                chosen.push(word.clone());
            }
        }
        let said = [("added", new.len()), ("removed", gone.len())].into_iter().filter(|(_, n)| *n > 0).map(|(what, n)| format!("{} {what}", kit::plural(n, "keyword")));
        let said = said.collect::<Vec<_>>().join(", ");
        let shared = edit(ctx, move |_, shared| {
            shared.retain(|k| !gone.contains(k));
            for word in new {
                if !shared.contains(&word) {
                    shared.push(word);
                }
            }
            shared.sort();
            Ok(shared.clone())
        })
        .await?;
        screen["keywords"] = json!(shared);
        (values["keywords"], values["newKeywords"]) = (json!(chosen), json!(""));
        kit::restart(screen, values);
        Ok(After::Said("Keywords Updated".into(), said))
    }

    async fn save(&self, ctx: &ExtensionContext, values: &Value, screen: &mut Value) -> Result<After, Fault> {
        let (name, about) = (ui::clean_line(text(values, "name"), 1000), ui::clean_line(text(values, "description"), 4000));
        let mut problems = vec![];
        let mut doubles = 0;
        let colours = if screen["kind"] == "import" {
            let separator = text(values, "separator").trim();
            let found = pasted(text(values, "pasted"), if separator.is_empty() { ";" } else { separator });
            doubles = found.doubles;
            if !found.wrong.is_empty() {
                let more = if found.wrong.len() > 3 { format!(", +{} more", found.wrong.len() - 3) } else { String::new() };
                problems.push(("pasted", format!("Not a HEX color: {}{more}", found.wrong.iter().take(3).cloned().collect::<Vec<_>>().join(", "))));
            } else if found.colours.is_empty() {
                problems.push(("pasted", "Paste at least one color".into()));
            } else if found.colours.len() > MOST {
                problems.push(("pasted", format!("A palette has at most {MOST} colors, and these are {}", found.colours.len())));
            }
            found.colours
        } else {
            let fields = colour_fields(values);
            if fields.iter().all(String::is_empty) {
                problems.push(("color1", "Type at least one color".into()));
            }
            for (field, colour) in FIELDS.iter().zip(&fields) {
                if !colour.is_empty() && !is_colour(colour) {
                    problems.push((field, format!("“{}” is not a HEX color such as #FF5733 or #F57", ui::clean_line(colour, 40))));
                }
            }
            fields.into_iter().filter(|c| !c.is_empty()).collect()
        };
        if name.is_empty() {
            problems.push(("name", "A palette needs a name".into()));
        } else if name.chars().count() > NAME {
            problems.push(("name", format!("The name can have at most {NAME} characters")));
        }
        if about.chars().count() > DESCRIPTION {
            problems.push(("description", format!("The description can have at most {DESCRIPTION} characters")));
        }
        if !text(values, "newKeywords").trim().is_empty() {
            problems.push(("newKeywords", "Use “Add Keywords” first, or empty this field".into()));
        }
        kit::wrong(screen, problems)?;
        let mode = if text(values, "mode") == "dark" { "dark" } else { "light" };
        let mut palette = json!({"name": name, "description": about, "mode": mode, "keywords": kit::strings(&values["keywords"]), "colors": colours});
        let id = screen["id"].as_str().map(str::to_owned);
        let edited = id.is_some();
        edit(ctx, move |palettes, _| {
            if let Some(id) = id {
                let old = palettes.iter_mut().find(|p| p["id"] == id.as_str()).ok_or("This palette does not exist any more")?;
                (palette["id"], palette["createdAt"]) = (old["id"].clone(), old["createdAt"].clone());
                *old = palette;
            } else {
                (palette["id"], palette["createdAt"]) = (json!(kit::fresh_id()), json!(Utc::now().to_rfc3339()));
                palettes.insert(0, palette);
            }
            Ok(())
        })
        .await?;
        let title = if edited { "Palette Updated" } else { "Palette Saved" };
        let said = if doubles > 0 { format!("{name}, without {}", kit::plural(doubles, "duplicate")) } else { name };
        // In the manager the list is the screen below; the other commands go on to one.
        let below = self.command == "manage-color-palettes";
        Ok(if below { After::Return(title.into(), said) } else { After::Swap(list_screen(), title.into(), said) })
    }
}

const FIELDS: [&str; MOST] = [
    "color1", "color2", "color3", "color4", "color5", "color6", "color7", "color8", "color9", "color10", "color11", "color12", "color13", "color14", "color15",
];

async fn ask(ctx: &ExtensionContext, prompt: &str) -> Result<String, Fault> {
    let reply = ctx.host("host.ai.ask", json!({"prompt": prompt, "options": {"stream": false}})).await;
    let answer = reply.ok().and_then(|reply| reply.as_str().map(|text| ui::bounded(text.trim(), 20_000)));
    answer.ok_or_else(|| Fault::titled("Tezbar AI Did Not Answer", "Check that an AI provider is set up in the AI settings, then try again."))
}

impl App for Palettes {
    fn home(&self, payload: &Value) -> Value {
        match self.command.as_str() {
            "manage-color-palettes" => list_screen(),
            "import-color-palette" => json!({"kind": "import"}),
            "create-colors-with-ai" => {
                let given = &payload["argumentValues"];
                json!({"kind": "ai", "prompt": ui::bounded(text(given, "prompt"), 2000), "count": wanted_count(text(given, "totalColors")), "creativity": text(given, "creativity")})
            }
            _ => json!({"kind": "save", "count": 1}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "ai" {
            return self.create(ctx, screen).await;
        }
        let saved = sdk::read_store(ctx, STORE).await.map_err(|error| Fault::titled("The Palettes Cannot Be Read", error))?;
        let (palettes, mut keywords) = shape(&saved);
        if screen["kind"] == "list" {
            screen["palettes"] = Value::Array(palettes);
        } else {
            // A palette can still have a keyword that was removed from the shared list.
            let own = kit::strings(&screen["values"]["keywords"]);
            keywords.extend(own.into_iter().filter(|k| !saved["keywords"].as_array().is_some_and(|all| all.contains(&json!(k)))));
            screen["keywords"] = json!(keywords);
        }
        Ok(())
    }

    fn frame(&self, screen: &Value, _: &mut View) -> Value {
        kit::searched(screen, "Search palettes by name, description or keyword")
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "list" => ("Color Palettes".into(), self.list(screen, view)),
            "preview" => self.preview(screen, view),
            "ai" => self.made(screen, view),
            _ => self.form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "save" => {
                let values = kit::typed(payload, screen);
                return self.save(ctx, &values, screen).await;
            }
            "keywords" => {
                let values = kit::typed(payload, screen);
                return self.keywords(ctx, values, screen).await;
            }
            "preview" => {
                let values = kit::typed(payload, screen);
                let colours: Vec<String> = colour_fields(&values).into_iter().filter(|c| is_colour(c)).collect();
                return Ok(After::Push(json!({"kind": "preview", "palette": {"name": text(&values, "name"), "colors": colours}})));
            }
            "add-color" => {
                kit::typed(payload, screen);
                screen["count"] = json!((screen["count"].as_u64().unwrap_or(1) + 1).min(MOST as u64));
            }
            "drop-color" => {
                let count = screen["count"].as_u64().unwrap_or(1);
                let focused = text(&payload["formValues"], "_focusedField").split('~').next().unwrap_or_default();
                let at = focused.strip_prefix("color").and_then(|n| n.parse().ok()).filter(|n| (1..=count).contains(n)).unwrap_or(count);
                let mut values = kit::typed(payload, screen);
                let mut colours = colour_fields(&values);
                let gone = if count > 1 { colours.remove(usize::try_from(at - 1).unwrap_or(0).min(MOST - 1)) } else { return Ok(After::Redraw) };
                colours.push(String::new());
                for (name, colour) in FIELDS.iter().zip(colours) {
                    values[*name] = json!(colour);
                }
                screen["count"] = json!(count - 1);
                kit::restart(screen, values);
                return Ok(After::Said(format!("Color {at} Removed"), gone));
            }
            "clear" => {
                screen["count"] = json!(1);
                kit::restart(screen, json!({}));
            }
            "duplicate" => {
                let id = data.as_str().unwrap_or_default().to_owned();
                let name = edit(ctx, move |palettes, _| {
                    let mut copy = palettes.iter().find(|p| p["id"] == id.as_str()).cloned().ok_or("This palette does not exist any more")?;
                    let name = format!("{} Copy", text(&copy, "name"));
                    (copy["id"], copy["name"], copy["createdAt"]) = (json!(kit::fresh_id()), json!(name), json!(Utc::now().to_rfc3339()));
                    palettes.push(copy);
                    Ok(name)
                })
                .await?;
                return Ok(After::Changed("Palette Duplicated".into(), name));
            }
            "delete" => {
                let (id, name) = (text(&data, "id").to_owned(), text(&data, "name").to_owned());
                if !kit::confirm(ctx, &format!("Delete the palette {name}?"), "This cannot be undone.", "Delete").await? {
                    return Ok(After::Redraw);
                }
                edit(ctx, move |palettes, _| {
                    palettes.retain(|p| p["id"] != id.as_str());
                    Ok(())
                })
                .await?;
                return Ok(After::Changed("Palette Deleted".into(), name));
            }
            "pick" => {
                let mut picked = kit::array(&screen["picked"]).to_vec();
                match picked.iter().position(|n| *n == data) {
                    Some(at) => drop(picked.remove(at)),
                    None => picked.push(data),
                }
                screen["picked"] = Value::Array(picked);
            }
            "pick-all" => screen["picked"] = (0..kit::array(&screen["colors"]).len()).collect::<Vec<_>>().into(),
            "pick-none" => screen["picked"] = json!([]),
            "keep" => {
                let picked = kit::array(&screen["picked"]);
                let colours: Vec<String> = kit::strings(&screen["colors"]).into_iter().enumerate().filter(|(n, _)| picked.contains(&json!(n))).map(|(_, c)| c).collect();
                let palette = json!({"name": screen["name"], "description": screen["description"], "mode": "light", "keywords": [], "colors": colours});
                return Ok(After::Push(form_for(&palette)));
            }
            "again" => {
                screen["colors"] = Value::Null;
                return Ok(After::Reload);
            }
            _ => {}
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Palettes { command: command.into() }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_and_counts_are_checked() {
        for good in ["#FFF", "#a1b2c3"] {
            assert!(is_colour(good), "{good}");
        }
        for bad in ["", "#", "FFF", "#FFFF", "#ггг", "#12345g", "#1234567"] {
            assert!(!is_colour(bad), "{bad}");
        }
        assert_eq!(["", "abc", "5", "0", "99", "7 colors", "99999999999999999999999"].map(wanted_count), [10, 10, 5, 1, 15, 7, 15]);
        for (word, ok) in [("warm", true), ("a", false), ("-a1", false), ("a1-", false), ("a-1", true), ("тёплый", false), (&"x".repeat(21), false)] {
            assert_eq!(keyword_ok(word), ok, "{word}");
        }
    }

    #[test]
    fn a_pasted_list_is_split() {
        let found = pasted("#FFF; #abc\n#ABC;;x;🎨\n", ";");
        assert_eq!((found.colours, found.wrong, found.doubles), (vec!["#FFF".to_owned(), "#abc".into()], vec!["x".to_owned(), "🎨".into()], 1));
        assert_eq!(pasted("#111 | #222", "|").colours.len(), 2);
        assert!(pasted("", ";").colours.is_empty());
    }

    #[test]
    fn answers_of_the_ai_are_read_loosely() {
        assert_eq!(answered_colours("```json\n[\"#aabbcc\", \"red\", 5, \" #123 \"]\n```"), ["#AABBCC", "#123"]);
        for bad in ["", "]", "][", "[", "I cannot", "{\"a\":1}"] {
            assert!(answered_colours(bad).is_empty(), "{bad}");
        }
        assert_eq!(clamp("\"Foggy Forest\"", 30), "Foggy Forest");
        assert_eq!(clamp("one two three", 8), "one two");
        assert_eq!(clamp("Ждущийтуманбезконца", 6), "Ждущий");
    }

    #[test]
    fn a_damaged_store_is_not_a_problem() {
        for bad in [json!(null), json!([1]), json!({"palettes": 1, "keywords": "a"}), json!({"palettes": [null, {"id": "1", "name": "x"}]})] {
            assert_eq!(shape(&bad), (vec![], vec![]), "{bad}");
        }
    }
}
