//! Bootstrap Icons: search the icon set and copy an icon in the form a page needs.
//! Names and drawings come from the sprite in the `bootstrap-icons` npm package at run time.
use crate::shared::{self, Budget, Catalog, Draw, Step, Window};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const TITLE: &str = "Bootstrap Icons";
const SPRITE: &str = "https://cdn.jsdelivr.net/npm/bootstrap-icons@1/bootstrap-icons.svg";
const MOST_PICKS: usize = 60;

static ICONS: Catalog = Catalog::new("icons");

/// Splits the sprite into `[name, view box, shapes]`.
fn parse_sprite(sprite: &str) -> Vec<Value> {
    let symbol = |part: &str| {
        let (head, rest) = part.split_once('>')?;
        let (shapes, _) = rest.split_once("</symbol>")?;
        let attributes = shared::attributes(head);
        let find = |name: &str| attributes.iter().find(|(key, _)| *key == name).map(|(_, value)| *value);
        let name = find("id").filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))?;
        Some(json!([name, find("viewBox").unwrap_or("0 0 16 16"), shapes.trim()]))
    };
    sprite.split("<symbol ").skip(1).filter_map(symbol).collect()
}

async fn fetch() -> Result<Value, String> {
    let sprite = web::Request::get(SPRITE).send().await?.success()?.text();
    let icons = parse_sprite(&sprite);
    if icons.is_empty() {
        return Err("The icon list has changed and could not be read".into());
    }
    Ok(Value::Array(icons))
}

fn part(icon: &Value, at: usize) -> &str {
    icon[at].as_str().unwrap_or_default()
}

fn embedded(icon: &Value) -> String {
    let (name, bounds, shapes) = (part(icon, 0), part(icon, 1), part(icon, 2));
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\" fill=\"currentColor\" \
         class=\"bi bi-{name}\" viewBox=\"{bounds}\">{shapes}</svg>"
    )
}

/// Ways to copy an icon: preference value, action title, and the text. The embedded SVG is long,
/// so its action only carries the name.
fn forms(name: &str) -> [(&'static str, &'static str, String); 5] {
    [
        ("iconName", "Copy Name", name.into()),
        ("embeddedSvg", "Copy SVG", String::new()),
        (
            "sprite",
            "Copy Sprite Markup",
            format!(
                "<svg class=\"bi\" width=\"32\" height=\"32\" fill=\"currentColor\"><use xlink:href=\"bootstrap-icons.svg#{name}\"/></svg>"
            ),
        ),
        (
            "externalImage",
            "Copy Image Tag",
            format!("<img src=\"/assets/icons/{name}.svg\" alt=\"{name}\" width=\"32\" height=\"32\">"),
        ),
        ("iconFont", "Copy Icon Font Tag", format!("<i class=\"bi bi-{name}\"></i>")),
    ]
}

fn matching<'a>(icons: &'a [Value], query: &str) -> Vec<&'a Value> {
    let query = query.replace(['-', '_'], " ");
    let mut found: Vec<_> =
        icons.iter().filter(|icon| shared::has_words(&part(icon, 0).replace('-', " "), &query)).collect();
    if !query.trim().is_empty() {
        found.sort_by_key(|icon| shared::closeness(&part(icon, 0).replace('-', " "), &query));
    }
    found
}

/// Real icon names in an AI answer, in its order. Whatever else it says is ignored.
fn picks(answer: &str, icons: &[Value]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for word in answer.split(|c: char| !c.is_ascii_alphanumeric() && c != '-') {
        let word = word.trim_matches('-').to_lowercase();
        let word = word.strip_prefix("bi-").unwrap_or(&word);
        let real = !word.is_empty() && icons.iter().any(|icon| part(icon, 0) == word);
        if real && !found.iter().any(|known| known == word) {
            found.push(word.into());
        }
    }
    found.truncate(MOST_PICKS);
    found
}

async fn ask(ctx: &ExtensionContext, state: &mut Value, query: &str) -> Result<(), String> {
    let icons = ICONS.load(ctx, 7 * 24, false, fetch()).await?;
    let prompt = format!(
        "Name up to 30 icons from the Bootstrap Icons library that suit this description: {query:?}. \
         Put the best ones first. Answer with only a JSON array of the exact icon names, \
         for example [\"house\", \"gear-fill\"]."
    );
    let answer = ctx.host("host.ai.ask", json!({"prompt": prompt, "options": {"stream": false}})).await?;
    let text = answer.as_str().map(str::to_owned).unwrap_or_else(|| answer.to_string());
    let found = picks(&text, shared::list(&icons.data));
    if found.is_empty() {
        return Err("The AI did not name any icon from this set. Try other words.".into());
    }
    shared::set(state, "picks", found);
    shared::set(state, "start", 0);
    Ok(())
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value, draw: Draw) -> Value {
    let loaded = match ICONS.load(ctx, 7 * 24, draw.force, fetch()).await {
        Ok(loaded) => loaded,
        Err(reason) => return shared::trouble(state, TITLE, &reason),
    };
    let icons = shared::list(&loaded.data);
    let query = ui::text(shared::top(state), "q").to_owned();
    let picked = shared::strings(&shared::top(state)["picks"]);
    let found: Vec<&Value> = if picked.is_empty() {
        matching(icons, &query)
    } else {
        picked.iter().filter_map(|name| icons.iter().find(|icon| part(icon, 0) == *name)).collect()
    };
    let noun = if picked.is_empty() { "icons" } else { "icons suggested by AI" };
    let preferred = ui::text(&payload["preferences"], "preferredCopyMethod");
    let window = Window::of(state, found.len());
    let (mut view, mut budget) = (ui::View::default(), Budget::new());
    let mut tiles = Vec::new();
    for icon in &found[window.start..window.end] {
        let name = part(icon, 0);
        let mut forms = forms(name);
        forms.sort_by_key(|(id, ..)| *id != preferred);
        let actions = forms.into_iter().map(|(id, title, text)| match id {
            "embeddedSvg" => view.action(title, "embedded", name),
            _ => view.action(title, "copy", text),
        });
        let actions = actions.collect();
        let picture = budget.take(shared::picture(&embedded(icon)));
        tiles.push(shared::tile(name, name, "", picture.unwrap_or_else(shared::placeholder), actions));
    }
    let mut props = shared::searchable(state, "Search by name");
    props["columns"] = json!(7);
    if !query.is_empty() {
        props["actionIds"] = json!([view.action("Suggest Icons with AI", "ask", query.as_str())]);
    }
    window.apply(&mut view, &mut props);
    let children = if tiles.is_empty() {
        vec![ui::empty("Grid.EmptyView", "No icons found", "Try another word, or let AI suggest icons", &[])]
    } else {
        vec![shared::shelf(&window.title(noun), tiles)]
    };
    draw.reply(shared::finish(view, state, TITLE, ui::node("Grid", props, children)), loaded.stale.as_deref())
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let draw = match shared::step(ctx, op, payload, state, json!({})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Act(verb, data) => {
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "embedded" => {
                    let icons = ICONS.load(ctx, 7 * 24, false, fetch()).await?;
                    let icon = shared::list(&icons.data).iter().find(|icon| part(icon, 0) == text);
                    return shared::copy(ctx, &embedded(icon.ok_or("This icon is no longer in the set")?)).await;
                }
                "ask" => ask(ctx, state, text).await?,
                _ => {}
            }
            Draw::default()
        }
        Step::Draw(draw) => draw,
    };
    if op == "extension:search-text-changed" {
        shared::set(state, "picks", Value::Null);
    }
    Ok(show(ctx, payload, state, draw).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<svg xmlns="x"><symbol class="bi bi-house" viewBox="0 0 16 16" id="house"><path d="M1"/></symbol>
        <symbol viewBox="0 0 16 16" id="house-fill"><path d="M2"/></symbol><symbol id="bad name"><path/></symbol>
        <symbol id="gear-house"><path d="M3"/></symbol><symbol id="cut"><path"#;

    #[test]
    fn the_sprite_is_split_into_icons() {
        let icons = parse_sprite(SAMPLE);
        let names: Vec<_> = icons.iter().map(|icon| part(icon, 0)).collect();
        assert_eq!(names, ["house", "house-fill", "gear-house"]);
        let svg = embedded(&icons[0]);
        assert!(svg.contains("class=\"bi bi-house\" viewBox=\"0 0 16 16\"><path d=\"M1\"/></svg>"), "{svg}");
        assert!(parse_sprite("").is_empty() && parse_sprite("<html>").is_empty());
    }

    #[test]
    fn the_closest_names_come_first() {
        let icons = parse_sprite(SAMPLE);
        let names = |q: &str| matching(&icons, q).iter().map(|icon| part(icon, 0).to_owned()).collect::<Vec<_>>();
        assert_eq!(names("house"), ["house", "house-fill", "gear-house"]);
        assert_eq!(names("Fill house"), ["house-fill"]);
        assert_eq!(names("house-fill"), ["house-fill"]);
        assert!(names("дом").is_empty());
    }

    #[test]
    fn only_real_names_are_taken_from_an_answer() {
        let icons = parse_sprite(SAMPLE);
        assert_eq!(picks("Sure! [\"bi-gear-house\", \"house\", \"unicorn\", \"house\"]", &icons), ["gear-house", "house"]);
        assert!(picks("", &icons).is_empty() && picks("нет", &icons).is_empty());
    }
}
