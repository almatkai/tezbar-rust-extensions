//! Quick Web: addresses with named gaps such as `${team}`, and lists of values to fill them with.
use crate::kit::{self, entered, entered_line, Panel, Step, View};
use serde::{
    de::{MapAccess, Visitor},
    ser::SerializeMap,
    Deserialize, Deserializer, Serialize, Serializer,
};
use serde_json::{json, Value};
use std::{fmt, marker::PhantomData};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "configs";
const HINT: &str = "https://example.com/${project}?tab=${tab}";

// ---- What is saved ----

/// An object of JSON that keeps the order of its entries.
#[derive(Clone, Debug, PartialEq)]
struct Named<T>(Vec<(String, T)>);

impl<T> Default for Named<T> {
    fn default() -> Self {
        Named(vec![])
    }
}

impl<T> Named<T> {
    fn get(&self, name: &str) -> Option<&T> {
        self.0.iter().find(|(known, _)| known == name).map(|(_, value)| value)
    }

    fn at(&mut self, name: &str) -> Result<&mut (String, T), String> {
        self.0.iter_mut().find(|(known, _)| known == name).ok_or_else(|| format!("\"{name}\" no longer exists"))
    }

    fn remove(&mut self, name: &str) {
        self.0.retain(|(known, _)| known != name);
    }
}

impl<T: Serialize> Serialize for Named<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (name, value) in &self.0 {
            map.serialize_entry(name, value)?;
        }
        map.end()
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Named<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Entries<T> {
            type Value = Named<T>;

            fn expecting(&self, out: &mut fmt::Formatter) -> fmt::Result {
                out.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Named<T>, A::Error> {
                let mut all = Named::default();
                while let Some((name, value)) = map.next_entry::<String, T>()? {
                    all.remove(&name);
                    all.0.push((name, value));
                }
                Ok(all)
            }
        }
        deserializer.deserialize_map(Entries(PhantomData))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Site {
    #[serde(rename = "urlPattern")]
    pattern: String,
    #[serde(default)]
    args: Vec<String>,
}

/// The same form as the exported text of the original.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Configs {
    #[serde(default, rename = "urlConfigs")]
    sites: Named<Site>,
    #[serde(default, rename = "argConfigs")]
    args: Named<Vec<String>>,
}

impl Configs {
    fn export(&self) -> Result<String, String> {
        let mut out = vec![];
        let style = serde_json::ser::PrettyFormatter::with_indent(b"\t");
        self.serialize(&mut serde_json::Serializer::with_formatter(&mut out, style)).map_err(|_| "The configs could not be written")?;
        String::from_utf8(out).map_err(|_| "The configs could not be written".into())
    }

    fn import(text: &str) -> Result<Self, String> {
        if text.trim().is_empty() {
            return Err("Paste the exported configs".into());
        }
        let raw: Value = serde_json::from_str(text).map_err(|_| "That is not valid JSON")?;
        if !raw["urlConfigs"].is_object() && !raw["argConfigs"].is_object() {
            return Err("There are no Quick Web configs in that text".into());
        }
        // Read from the text again, because `Value` does not keep the order.
        serde_json::from_str(text).map_err(|_| "Some of these configs are not complete. Nothing was changed.".into())
    }
}

/// The store holds the configs as text, because `Value` does not keep the order.
fn unpack(kept: &Value) -> Result<Configs, String> {
    match kept["text"].as_str() {
        Some(text) => serde_json::from_str(text).map_err(|_| "The saved configs are damaged. Use Import Config with a copy of them.".into()),
        None => Ok(Configs::default()),
    }
}

fn pack(configs: &Configs) -> Result<Value, String> {
    let text = serde_json::to_string(configs).map_err(|_| "The configs could not be written")?;
    Ok(json!({"text": text}))
}

async fn load(ctx: &ExtensionContext) -> Result<Configs, String> {
    unpack(&sdk::read_store(ctx, STORE).await?)
}

async fn update(ctx: &ExtensionContext, change: impl FnOnce(&mut Configs) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    let saved = sdk::update_store(ctx, STORE, move |kept| {
        let mut configs = unpack(kept)?;
        change(&mut configs)?;
        *kept = pack(&configs)?;
        Ok(())
    });
    saved.await.map(|_| ())
}

// ---- Addresses ----

/// The gap at the start of the text: what is between `${` and the next `}`.
fn gap(text: &str) -> Option<(&str, &str)> {
    let (name, rest) = text.strip_prefix("${")?.split_once('}')?;
    (!name.is_empty() && !name.contains('\n')).then_some((name, rest))
}

fn gaps(pattern: &str) -> Vec<&str> {
    let mut found = vec![];
    for (at, _) in pattern.match_indices("${") {
        if let Some((name, _)) = gap(&pattern[at..]).filter(|(name, _)| !found.contains(name)) {
            found.push(name);
        }
    }
    found
}

/// Why a pattern and the chosen args do not fit together.
fn check(site: &Site) -> Result<(), String> {
    if site.pattern.is_empty() {
        return Err("Enter a URL pattern".into());
    }
    let gaps = gaps(&site.pattern);
    if let Some(name) = gaps.iter().find(|name| !site.args.iter().any(|arg| arg.trim() == name.trim())) {
        return Err(format!("The pattern uses ${{{name}}}, but that arg is not chosen. Create it with Edit Arg Config if it is missing."));
    }
    if gaps.len() != site.args.len() {
        return Err(format!("The pattern has {}, but {} chosen", kit::count(gaps.len(), "arg"), if site.args.len() == 1 { "1 is".into() } else { format!("{} are", site.args.len()) }));
    }
    Ok(())
}

/// Fills the gaps. The first `$$` stands for the typed text, encoded twice as in the original.
fn build(site: &Site, values: &[String], typed: &str) -> String {
    let (mut out, mut rest, mut open) = (String::new(), site.pattern.as_str(), true);
    while let Some(first) = rest.chars().next() {
        let filled = gap(rest).and_then(|(name, after)| {
            let index = site.args.iter().position(|arg| arg.trim() == name.trim())?;
            Some((values.get(index)?, after))
        });
        if let Some((value, after)) = filled {
            out.push_str(value);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("$$").filter(|_| open) {
            out.push_str(&kit::encode(&kit::encode(typed)));
            (rest, open) = (after, false);
        } else {
            out.push(first);
            rest = &rest[first.len_utf8()..];
        }
    }
    out
}

// ---- Screens ----

fn rows_view(state: &mut Value, view: View, title: &str, hint: &str, rows: Vec<Value>) -> Value {
    let root = ui::node("List", json!({"searchBarPlaceholder": hint}), rows);
    kit::finish(state, view, title, root)
}

/// The names that fit the search text.
fn wanted<'a>(state: &Value, names: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let query = kit::query(state);
    names.filter(|name| kit::matches(&query, &[name])).take(kit::MAX_ROWS).collect()
}

fn sites_view(state: &mut Value, configs: &Configs, edit: bool) -> Value {
    let mut view = View::default();
    let title = if edit { "Edit URL Config" } else { "URLs" };
    if configs.sites.0.is_empty() {
        let add = view.act("Add URL Config", "push", json!({"screen": "site", "name": ""}));
        return kit::notice(state, view, "No URLs Yet", "Add a URL pattern, for example https://example.com/${project}.", &[add]);
    }
    let mut rows = vec![];
    for name in wanted(state, configs.sites.0.iter().map(|(name, _)| name.as_str())) {
        let site = configs.sites.get(name).cloned().unwrap_or_default();
        let actions = if edit {
            vec![view.act("Edit URL Config", "push", json!({"screen": "site", "name": name})), view.danger("Delete URL Config", "delete-site", name)]
        } else if site.args.is_empty() {
            vec![view.act("Open in Browser", "go", json!({"name": name, "values": []}))]
        } else {
            vec![view.act("Next", "push", json!({"screen": "fill", "name": name, "values": [], "q": ""}))]
        };
        rows.push(kit::row(&format!("site-{name}"), &kit::line(name), "", "🌐", &[], &actions));
    }
    rows_view(state, view, title, "Search URLs", rows)
}

/// The values for the next gap of an address.
fn fill_view(state: &mut Value, configs: &Configs) -> Value {
    let screen = kit::top(state);
    let (name, chosen) = (ui::text(&screen, "name"), kit::list(&screen["values"]));
    let mut view = View::default();
    let Some(site) = configs.sites.get(name) else {
        return kit::notice(state, view, "This URL No Longer Exists", "", &[]);
    };
    let arg = site.args.get(chosen.len()).map(String::as_str).unwrap_or_default();
    let values = configs.args.get(arg).map(Vec::as_slice).unwrap_or_default();
    if values.is_empty() {
        let (mut actions, mut reason) = (vec![], "does not exist. Create it with Edit Arg Config.");
        if configs.args.get(arg).is_some() {
            actions.push(view.act("Add Values", "push", json!({"screen": "values", "arg": arg, "q": ""})));
            reason = "has no values yet.";
        }
        return kit::notice(state, view, "Nothing to Choose From", &format!("The arg \"{arg}\" {reason}"), &actions);
    }
    let last = chosen.len() + 1 >= site.args.len();
    let mut rows = vec![];
    for value in wanted(state, values.iter().map(String::as_str)) {
        let mut picked = chosen.to_vec();
        picked.push(json!(value));
        let action = if last {
            view.act("Open in Browser", "go", json!({"name": name, "values": picked}))
        } else {
            view.act("Next Arg", "push", json!({"screen": "fill", "name": name, "values": picked, "q": ""}))
        };
        rows.push(kit::row(&format!("value-{value}"), &kit::line(value), "", "🔹", &[], &[action]));
    }
    rows_view(state, view, name, arg, rows)
}

fn site_view(state: &mut Value, configs: &Configs) -> Value {
    let name = ui::text(&kit::top(state), "name").to_owned();
    let site = configs.sites.get(&name).cloned().unwrap_or_default();
    let number = kit::form_number(state);
    let mut view = View::default();
    let save = view.send("Save URL Config", "save-site", json!({"form": number, "old": name}));
    // An arg that was deleted can still be taken out of the pattern.
    let known = configs.args.0.iter().map(|(arg, _)| arg).chain(site.args.iter().filter(|arg| configs.args.get(arg).is_none()));
    let options: Vec<(String, String)> = known.map(|arg| (arg.clone(), kit::line(arg))).collect();
    let mut fields = vec![
        kit::field("TextField", &kit::slot(state, "name"), "Web Name", &name, "Pick a name for the page"),
        kit::field("TextArea", &kit::slot(state, "pattern"), "URL Pattern", &site.pattern, HINT),
        kit::tags(&kit::slot(state, "args"), "Args and Order", &site.args, &options),
        kit::remark("", "Write an arg as ${name}. $$ stands for the text you type when you start List URLs."),
    ];
    if options.is_empty() {
        fields.push(kit::remark("", "There are no args yet. Create them with Edit Arg Config."));
    }
    kit::finish(state, view, if name.is_empty() { "Add URL Config" } else { "Edit URL Config" }, kit::form(&[save], fields))
}

fn args_view(state: &mut Value, configs: &Configs) -> Value {
    let mut view = View::default();
    let add = view.act("Add New Arg", "push", json!({"screen": "arg", "name": ""}));
    let mut rows = vec![kit::row("add", "Add New Arg", "", "➕", &[], &[add])];
    for name in wanted(state, configs.args.0.iter().map(|(name, _)| name.as_str())) {
        let actions = [
            view.act("Edit Arg", "push", json!({"screen": "values", "arg": name, "q": ""})),
            view.act("Rename Arg", "push", json!({"screen": "arg", "name": name})),
            view.danger("Delete Arg", "delete-arg", name),
        ];
        let size = kit::count(configs.args.get(name).map_or(0, Vec::len), "value");
        rows.push(kit::row(&format!("arg-{name}"), &kit::line(name), "", "🔹", &[&size], &actions));
    }
    rows_view(state, view, "Edit Arg Config", "Search args", rows)
}

fn values_view(state: &mut Value, configs: &Configs) -> Value {
    let arg = ui::text(&kit::top(state), "arg").to_owned();
    let mut view = View::default();
    let add = view.act("Add Arg Value", "push", json!({"screen": "value", "arg": arg, "value": ""}));
    let mut rows = vec![kit::row("add", "Add New Arg Value", "", "➕", &[], &[add])];
    let values = configs.args.get(&arg).map(Vec::as_slice).unwrap_or_default();
    for value in wanted(state, values.iter().map(String::as_str)) {
        let actions = [
            view.act("Edit Arg Value", "push", json!({"screen": "value", "arg": arg, "value": value})),
            view.act("Copy Arg Value", "copy", value),
            view.danger("Delete Arg Value", "delete-value", json!({"arg": arg, "value": value})),
        ];
        rows.push(kit::row(&format!("value-{value}"), &kit::line(value), "", "🔹", &[], &actions));
    }
    rows_view(state, view, &arg, "Search values", rows)
}

/// A form with one field: the name of an arg, or one of its values.
fn name_view(state: &mut Value) -> Value {
    let screen = kit::top(state);
    let value = screen["screen"] == "value";
    let old = ui::text(&screen, if value { "value" } else { "name" });
    let number = kit::form_number(state);
    let mut view = View::default();
    let (verb, label) = if value { ("save-value", "Arg Value") } else { ("save-arg", "Arg Name") };
    let save = view.send("Save", verb, json!({"form": number, "old": old, "arg": screen["arg"]}));
    let mut fields = vec![kit::field("TextField", &kit::slot(state, "text"), label, old, "")];
    if !value && !old.is_empty() {
        fields.push(kit::remark("", &format!("URL patterns that use ${{{old}}} have to be changed too.")));
    }
    kit::finish(state, view, if old.is_empty() { "Add" } else { "Edit" }, kit::form(&[save], fields))
}

fn export_view(state: &mut Value, configs: &Configs) -> CoreResult {
    let text = configs.export()?;
    let mut view = View::default();
    let copy = view.act("Copy to Clipboard", "copy-all", Value::Null);
    let shown = kit::code_block(&kit::clip(&text, kit::MAX_TEXT));
    Ok(kit::finish(state, view, "Export Configs", kit::detail(&shown, vec![], &[copy])))
}

fn import_view(state: &mut Value) -> Value {
    let number = kit::form_number(state);
    let mut view = View::default();
    let action = view.send("Import Configs", "import", json!({"form": number}));
    let fields = vec![
        kit::remark("Attention", "The import replaces all your URLs and args. Save them with Export Configs first."),
        kit::field("TextArea", &kit::slot(state, "text"), "Configs", "", "Paste the exported JSON here"),
    ];
    kit::finish(state, view, "Import Configs", kit::form(&[action], fields))
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let screen = kit::top(state);
    if screen["screen"] == "import" {
        return Ok(import_view(state));
    }
    let configs = load(ctx).await?;
    Ok(match ui::text(&screen, "screen") {
        "edit" => sites_view(state, &configs, true),
        "fill" => fill_view(state, &configs),
        "site" => site_view(state, &configs),
        "args" => args_view(state, &configs),
        "values" => values_view(state, &configs),
        "arg" | "value" => name_view(state),
        "export" => export_view(state, &configs)?,
        _ => sites_view(state, &configs, false),
    })
}

/// Goes back after something was saved. The form of a command of its own stays, but empty.
async fn saved(ctx: &ExtensionContext, state: &mut Value, said: &str) -> CoreResult {
    kit::renew(state);
    kit::pop(state);
    Ok(kit::say(show(ctx, state).await?, said))
}

fn taken(name: &str) -> String {
    format!("\"{name}\" already exists")
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = match command {
        "add_url" => json!({"screen": "site", "name": ""}),
        "edit_url_list" => json!({"screen": "edit", "q": ""}),
        "edit_arg_list" => json!({"screen": "args", "q": ""}),
        "export_configs" => json!({"screen": "export"}),
        "import_configs" => json!({"screen": "import"}),
        _ => json!({"screen": "sites", "q": ""}),
    };
    let (verb, data) = match kit::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => return show(ctx, state).await,
        Step::Verb(verb, data) => (verb, data),
    };
    let name = data.as_str().unwrap_or_default().to_owned();
    let (old, arg) = (ui::text(&data, "old").to_owned(), ui::text(&data, "arg").to_owned());
    match verb.as_str() {
        "go" => {
            let configs = load(ctx).await?;
            let site = configs.sites.get(ui::text(&data, "name")).ok_or("This URL no longer exists")?;
            let values: Vec<String> = kit::list(&data["values"]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
            let typed = ui::text(&payload["argumentValues"], "customizedInput");
            let address = build(site, &values, typed);
            ui::open_url(ctx, &address).await.map_err(|_| format!("\"{}\" is not a web address. Change the URL pattern.", kit::clip(&kit::line(&address), 100)))
        }
        "copy-all" => ui::copy_text(ctx, &load(ctx).await?.export()?, "Copied").await,
        "save-site" => {
            let name = entered_line(payload, &kit::slot(state, "name"));
            let site = Site { pattern: entered(payload, &kit::slot(state, "pattern")), args: kit::picked(payload, &kit::slot(state, "args")) };
            if name.is_empty() {
                return Err("Enter a name for the page".into());
            }
            check(&site)?;
            update(ctx, move |configs| {
                if name != old && configs.sites.get(&name).is_some() {
                    return Err(taken(&name));
                }
                if old.is_empty() {
                    configs.sites.0.push((name, site));
                } else {
                    *configs.sites.at(&old)? = (name, site);
                }
                Ok(())
            })
            .await?;
            saved(ctx, state, "URL config saved").await
        }
        "save-arg" => {
            let name = entered_line(payload, &kit::slot(state, "text"));
            if name.is_empty() || name.contains(['{', '}']) {
                return Err("Enter a name without { and }".into());
            }
            update(ctx, move |configs| {
                if name != old && configs.args.get(&name).is_some() {
                    return Err(taken(&name));
                }
                if old.is_empty() {
                    configs.args.0.push((name, vec![]));
                } else {
                    configs.args.at(&old)?.0 = name;
                }
                Ok(())
            })
            .await?;
            saved(ctx, state, "Arg saved").await
        }
        "save-value" => {
            let value = entered_line(payload, &kit::slot(state, "text"));
            if value.is_empty() {
                return Err("Enter a value".into());
            }
            update(ctx, move |configs| {
                let values = &mut configs.args.at(&arg)?.1;
                if value != old && values.contains(&value) {
                    return Err(taken(&value));
                }
                match values.iter_mut().find(|known| **known == old && !old.is_empty()) {
                    Some(known) => *known = value,
                    None => values.push(value),
                }
                Ok(())
            })
            .await?;
            saved(ctx, state, "Value saved").await
        }
        "delete-site" | "delete-arg" | "delete-value" => {
            let shown = if verb == "delete-value" { ui::text(&data, "value") } else { &name };
            if !kit::confirm(ctx, &format!("Delete \"{}\"?", kit::line(shown)), "This cannot be undone.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            update(ctx, move |configs| {
                match verb.as_str() {
                    "delete-site" => configs.sites.remove(&name),
                    "delete-arg" => configs.args.remove(&name),
                    _ => configs.args.at(&arg)?.1.retain(|value| data["value"] != value.as_str()),
                }
                Ok(())
            })
            .await?;
            Ok(kit::say(show(ctx, state).await?, "Deleted"))
        }
        "import" => {
            let configs = Configs::import(&entered(payload, &kit::slot(state, "text")))?;
            let said = format!("Imported {} and {}", kit::count(configs.sites.0.len(), "URL"), kit::count(configs.args.0.len(), "arg"));
            if !kit::confirm(ctx, "Replace all configs?", "Your current URLs and args are removed.", "Replace").await? {
                return Ok(sdk::unchanged());
            }
            // Everything is replaced, so damaged configs are no obstacle here.
            let kept = pack(&configs)?;
            sdk::update_store(ctx, STORE, move |all| {
                *all = kept;
                Ok(())
            })
            .await?;
            saved(ctx, state, &said).await
        }
        _ => show(ctx, state).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(pattern: &str, args: &[&str]) -> Site {
        Site { pattern: pattern.into(), args: args.iter().map(|arg| (*arg).to_owned()).collect() }
    }

    #[test]
    fn gaps_and_args_must_fit() {
        assert_eq!(gaps("https://a.b/${x}/${имя}?q=${x}&${}"), ["x", "имя"]);
        assert!(check(&site("https://a.b/${x}?${y}", &["y", "x"])).is_ok() && check(&site("https://a.b", &[])).is_ok());
        assert!(check(&site("https://a.b/${x}", &[])).unwrap_err().contains("${x}"));
        assert_eq!(check(&site("https://a.b/${x}", &["x", "y"])).unwrap_err(), "The pattern has 1 arg, but 2 are chosen");
        assert!(check(&site("", &[])).is_err() && check(&site("https://a.b", &["x"])).is_err());
    }

    #[test]
    fn addresses_are_filled_in_one_pass() {
        let values = ["${b}".to_owned(), "дом 1".to_owned()];
        assert_eq!(build(&site("https://x.y/${a}/${b}/${a}?q=$$&r=$$", &["a", "b"]), &values, "a b"), "https://x.y/${b}/дом 1/${b}?q=a%2520b&r=$$");
        assert_eq!(build(&site("https://x.y/$ ${no} $", &[]), &[], ""), "https://x.y/$ ${no} $");
    }

    #[test]
    fn configs_keep_their_order() {
        let text = "{\"urlConfigs\":{\"z\":{\"urlPattern\":\"https://z\",\"args\":[\"b\"]},\"a\":{\"urlPattern\":\"https://a\"}},\"argConfigs\":{\"b\":[\"2\",\"1\"],\"a\":[]}}";
        let configs = Configs::import(text).unwrap();
        assert_eq!(configs.sites.0.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["z", "a"]);
        assert_eq!(Configs::import(&configs.export().unwrap()).unwrap(), configs);
        assert!(configs.export().unwrap().starts_with("{\n\t\"urlConfigs\": {\n\t\t\"z\""));
        for bad in ["", "nope", "[]", "{}", "{\"urlConfigs\":{\"a\":{}}}", "{\"argConfigs\":{\"a\":[1]}}"] {
            assert!(Configs::import(bad).is_err(), "{bad}");
        }
    }
}
