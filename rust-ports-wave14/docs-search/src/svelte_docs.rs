//! Svelte: searches the index of svelte.dev, and puts together `sv` commands from a form.
use crate::{
    docs::{self, Listing, Step},
    html,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const SITE: &str = "https://svelte.dev";
const INDEX_LIMIT: usize = 16 * 1024 * 1024;

// --- Documentation search --------------------------------------------------------------------

/// Search entries: Svelte and SvelteKit first, then the other parts in the order of the site.
fn entries(index: &Value) -> Vec<Value> {
    let mut seen = HashSet::new();
    let mut found: Vec<Value> = docs::list(&index["blocks"])
        .iter()
        .filter_map(|block| {
            let mut crumbs = docs::list(&block["breadcrumbs"]).iter().filter_map(Value::as_str).peekable();
            crumbs.next_if_eq(&"Docs");
            let area = crumbs.next()?;
            let path: Vec<String> = crumbs.map(html::decode).collect();
            let title = if path.is_empty() { area.to_owned() } else { path.join(" \u{203a} ") };
            let (href, text) = (ui::text(block, "href"), ui::clean_line(ui::text(block, "content"), 500));
            if !href.starts_with('/') || !seen.insert(format!("{title}\n{href}\n{text}")) {
                return None;
            }
            Some(json!({"title": title, "section": area, "text": text, "url": format!("{SITE}{href}")}))
        })
        .collect();
    let place = |entry: &Value| match ui::text(entry, "section") {
        "Svelte" => 0,
        "SvelteKit" => 1,
        _ => 2,
    };
    docs::group(&mut found);
    found.sort_by_key(place);
    found
}

async fn index() -> Result<Vec<Value>, String> {
    let found = entries(&docs::get_json(&format!("{SITE}/content.json"), INDEX_LIMIT).await?);
    if found.is_empty() {
        return Err("The search index of svelte.dev has changed, so no pages were found".into());
    }
    Ok(found)
}

async fn search(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let force = match docs::step(ctx, op, payload, state).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(force) => force,
        Step::Verb(verb, _) if verb == "area" => {
            state["area"] = docs::chosen(payload).into();
            state["shown"] = docs::PAGE.into();
            false
        }
        Step::Verb(..) => return Ok(sdk::unchanged()),
    };
    let mut view = ui::View::default();
    let mut listing = Listing {
        title: "Svelte Docs",
        placeholder: "Search Svelte and SvelteKit",
        nothing: "No pages in this part",
        ..Listing::default()
    };
    let loaded = match docs::cached(ctx, "svelte-pages", force, index()).await {
        Ok(loaded) => loaded,
        Err(reason) => return Ok(docs::show_failure(view, state, listing, &reason, "https://svelte.dev/docs")),
    };
    listing.warning = loaded.warning;
    let areas = docs::sections(docs::list(&loaded.data));
    let area = areas.iter().find(|a| *a == ui::text(state, "area")).cloned().unwrap_or_else(|| "all".into());
    let options = std::iter::once(("all", "All")).chain(areas.iter().map(|a| (a.as_str(), a.as_str())));
    listing.dropdown = Some(view.dropdown("Part of the site", &area, "area", options));
    let chosen: Vec<Value> = docs::list(&loaded.data)
        .iter()
        .filter(|entry| area == "all" || entry["section"] == area.as_str())
        .cloned()
        .collect();
    let mut number = 0;
    Ok(docs::show_list(view, state, listing, &chosen, |view, entry| {
        number += 1;
        let url = ui::text(entry, "url");
        let actions = view.link_actions("Open in Browser", "Copy URL", url);
        let about = ui::bounded(ui::text(entry, "text"), 160);
        ui::list_item(&format!("{number} {url}"), ui::text(entry, "title"), &about, Some(ui::text(entry, "section")), actions)
    }))
}

// --- Command builder -------------------------------------------------------------------------

const MANAGERS: [(&str, &str); 5] = [("npm", "npx"), ("pnpm", "pnpm dlx"), ("yarn", "yarn dlx"), ("bun", "bunx"), ("deno", "deno run")];
const TEMPLATES: [(&str, &str); 3] = [("minimal", "Minimal"), ("demo", "Demo app"), ("library", "Component library")];
const TYPES: [(&str, &str); 3] = [("ts", "TypeScript"), ("jsdoc", "JSDoc comments"), ("none", "No type checking")];
const ADDONS: [(&str, &str); 14] = [
    ("ai-tools", "AI tools"),
    ("better-auth", "Better Auth"),
    ("devtools", "DevTools"),
    ("drizzle", "Drizzle"),
    ("enhanced-img", "Enhanced images"),
    ("eslint", "ESLint"),
    ("mdsvex", "mdsvex"),
    ("paraglide", "Paraglide"),
    ("playwright", "Playwright"),
    ("prettier", "Prettier"),
    ("storybook", "Storybook"),
    ("sveltekit-adapter", "SvelteKit adapter"),
    ("tailwindcss", "Tailwind CSS"),
    ("vitest", "Vitest"),
];
const FIELDS: [&str; 8] = ["commandType", "projectPath", "template", "types", "packageManager", "skipInstall", "skipAddons", "addons"];

fn blank() -> Value {
    json!({
        "commandType": "create", "projectPath": "my-app", "template": "minimal", "types": "ts",
        "packageManager": "npm", "skipInstall": false, "skipAddons": false, "addons": [],
    })
}

/// The folder as one word for any common terminal, or `None` when that is not certain.
fn folder(raw: &str) -> Option<String> {
    let name = raw.trim();
    let is_plain = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '@');
    let is_safe = !name.is_empty() && name.len() <= 400 && !name.starts_with('-') && name.chars().all(|c| is_plain(c) || c == ' ');
    is_safe.then(|| if name.contains(' ') { format!("\"{name}\"") } else { name.to_owned() })
}

fn one_of<'a>(choices: &[(&'a str, &'a str)], value: &str) -> &'a str {
    choices.iter().find(|(id, _)| *id == value).or(choices.first()).map_or("", |(id, _)| id)
}

fn command(form: &Value) -> Result<String, String> {
    let manager = one_of(&MANAGERS, ui::text(form, "packageManager"));
    let runner = MANAGERS.iter().find(|(id, _)| *id == manager).map_or("npx", |(_, runner)| runner);
    let mut parts = vec![runner.to_owned(), if manager == "deno" { "npm:sv" } else { "sv" }.to_owned()];
    let addons: Vec<&str> = ADDONS
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| docs::list(&form["addons"]).iter().any(|chosen| chosen == id))
        .collect();
    if form["commandType"] == "add" {
        parts.push("add".into());
        parts.extend(addons.iter().map(|id| id.to_string()));
        return Ok(parts.join(" "));
    }
    let path = folder(ui::text(form, "projectPath"))
        .ok_or("Enter a project name with letters, numbers, spaces and - _ . / @ only")?;
    parts.extend(["create".into(), path, "--template".into(), one_of(&TEMPLATES, ui::text(form, "template")).into()]);
    match one_of(&TYPES, ui::text(form, "types")) {
        "none" => parts.push("--no-types".into()),
        types => parts.push(format!("--types {types}")),
    }
    let skip = form["skipInstall"] == true;
    if manager != "npm" {
        parts.push(format!("{} {manager}", if skip { "--package-manager" } else { "--install" }));
    }
    if skip {
        parts.push("--no-install".into());
    }
    if !addons.is_empty() {
        parts.push(format!("--add {}", addons.join(" ")));
    } else if form["skipAddons"] == true {
        parts.push("--no-add-ons".into());
    }
    Ok(parts.join(" "))
}

/// Takes over a value only when it has the type the field had before.
fn set(form: &mut Value, key: &str, value: &Value) {
    let same = |a: &Value, b: &Value| std::mem::discriminant(a) == std::mem::discriminant(b);
    if FIELDS.contains(&key) && (same(&form[key], value) || (form[key].is_boolean() && value.is_boolean())) {
        form[key] = value.clone();
    }
}

fn builder(state: &mut Value) -> Value {
    let form = state["form"].clone();
    let mut view = ui::View::default();
    let actions = [
        view.submit("Copy Command", "copy", Value::Null),
        view.submit("Paste Command", "paste", Value::Null),
        view.action("Open CLI Docs", "open", "https://svelte.dev/docs/cli/overview"),
    ];
    // `defaultValue` leaves what the user is typing alone when the preview is drawn again.
    let mut field = |kind: &str, id: &str, title: &str, options: &[(&str, &str)]| {
        let change = view.callback("set", id);
        let item = format!("Form.{kind}.Item");
        let options = options.iter().map(|(value, title)| ui::node(&item, json!({"value": value, "title": title}), vec![])).collect();
        let label = if kind == "Checkbox" { "label" } else { "title" };
        ui::node(&format!("Form.{kind}"), json!({"id": id, label: title, "defaultValue": form[id], "actionId": change}), options)
    };
    let create = form["commandType"] != "add";
    let mut fields = vec![field("Dropdown", "commandType", "Command", &[("create", "Create a project"), ("add", "Add to a project")])];
    let managers = MANAGERS.map(|(id, _)| (id, id));
    if create {
        fields.push(field("TextField", "projectPath", "Project Name", &[]));
        fields.push(field("Dropdown", "template", "Template", &TEMPLATES));
        fields.push(field("Dropdown", "types", "Types", &TYPES));
    }
    fields.push(field("Dropdown", "packageManager", "Package Manager", &managers));
    fields.push(field("TagPicker", "addons", "Add-ons", &ADDONS));
    if create {
        fields.push(field("Checkbox", "skipInstall", "Do not install dependencies", &[]));
        // Choosing add-ons already answers the question this option skips.
        if docs::list(&form["addons"]).is_empty() {
            fields.push(field("Checkbox", "skipAddons", "Do not ask about add-ons", &[]));
        }
    }
    let preview = command(&form).unwrap_or_else(|reason| reason);
    fields.insert(0, ui::node("Form.Description", json!({"title": "Command", "text": preview}), vec![]));
    fields.insert(1, ui::node("Form.Separator", json!({}), vec![]));
    let root = ui::node("Form", json!({"actionIds": actions}), fields);
    let mut reply = view.finish(state, "Compose CLI Command", root);
    reply["refreshMs"] = Value::Null;
    reply
}

async fn compose(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => *state = json!({"form": blank()}),
        "extension:invoke-action" => {
            let values = &payload["formValues"];
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(builder(state)) };
            match verb.as_str() {
                "open" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
                "set" => set(&mut state["form"], data.as_str().unwrap_or_default(), &values["value"]),
                "copy" | "paste" => {
                    for key in FIELDS {
                        set(&mut state["form"], key, &values[key]);
                    }
                    let command = command(&state["form"])?;
                    if verb == "copy" {
                        return ui::copy_text(ctx, &command, "Command copied").await;
                    }
                    let reply = ctx.host("host.clipboard.pasteText", json!({"text": command})).await?;
                    ui::checked(reply, "Tezbar could not paste into the other window")?;
                    return Ok(ui::hud("Command pasted"));
                }
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(builder(state))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "cli" { compose(ctx, op, payload, state).await } else { search(ctx, op, payload, state).await }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(changes: Value) -> Result<String, String> {
        let mut form = blank();
        for (key, value) in changes.as_object().unwrap() {
            set(&mut form, key, value);
        }
        command(&form)
    }

    #[test]
    fn commands_follow_the_form() {
        assert_eq!(with(json!({})).unwrap(), "npx sv create my-app --template minimal --types ts");
        assert_eq!(
            with(json!({"packageManager": "deno", "types": "none", "template": "library", "skipAddons": true})).unwrap(),
            "deno run npm:sv create my-app --template library --no-types --install deno --no-add-ons"
        );
        assert_eq!(
            with(json!({"packageManager": "pnpm", "skipInstall": true, "skipAddons": true, "addons": ["vitest", "eslint", "rm -rf"]})).unwrap(),
            "pnpm dlx sv create my-app --template minimal --types ts --package-manager pnpm --no-install --add eslint vitest"
        );
        assert_eq!(with(json!({"commandType": "add", "packageManager": "bun", "addons": ["drizzle"]})).unwrap(), "bunx sv add drizzle");
    }

    #[test]
    fn unsafe_project_names_give_no_command() {
        for bad in ["", "  ", "a; rm -rf /", "$(x)", "a\"b", "--help", "a&b", "a\nb", "`x`", "%PATH%"] {
            assert!(with(json!({"projectPath": bad})).is_err(), "{bad}");
        }
        assert!(with(json!({"projectPath": "my \u{43f}\u{440}\u{43e}\u{435}\u{43a}\u{442}"})).unwrap().contains("create \"my \u{43f}\u{440}\u{43e}\u{435}\u{43a}\u{442}\" --"));
    }

    #[test]
    fn index_blocks_become_entries_once() {
        let block = |crumbs: &[&str], href: &str| json!({"breadcrumbs": crumbs, "href": href, "content": "a\nb", "rank": 0});
        let found = entries(&json!({"blocks": [
            block(&["Tutorial", "Basics", "Welcome"], "/tutorial/x"),
            block(&["Docs", "SvelteKit", "Routing"], "/docs/kit/routing"),
            block(&["Docs", "Svelte", "Elements", "&lt;svelte:head&gt;"], "/docs/svelte/head"),
            block(&["Docs", "Svelte", "Elements", "&lt;svelte:head&gt;"], "/docs/svelte/head"),
            block(&["Examples"], "/playground/a"),
            block(&[], "/x"),
            {"href": 5},
        ]}));
        let titles: Vec<_> = found.iter().map(|e| (ui::text(e, "section"), ui::text(e, "title"))).collect();
        assert_eq!(
            titles,
            [("Svelte", "Elements \u{203a} <svelte:head>"), ("SvelteKit", "Routing"), ("Tutorial", "Basics \u{203a} Welcome"), ("Examples", "Examples")]
        );
        assert_eq!((&found[0]["text"], &found[0]["url"]), (&json!("a b"), &json!("https://svelte.dev/docs/svelte/head")));
    }
}
