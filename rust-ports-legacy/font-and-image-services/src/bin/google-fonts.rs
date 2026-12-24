use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_font_and_image_service_ports::*;

const TITLE: &str = "Google Fonts";
const PAGE_SIZE: usize = 45;
const PREVIEWS: &str = "https://raw.githubusercontent.com/raycast/extensions/dccfc8877dd0e658295cb4b6d29b4a0a1b79baf8/extensions/google-fonts/assets/google-fonts";

#[derive(Deserialize)]
struct Font {
    family: String,
    category: String,
    variants: Vec<String>,
}

struct GoogleFonts(Vec<Font>);

fn variant_parts(value: &str) -> (bool, u16) {
    let italic = value.ends_with("italic");
    let weight = value.trim_end_matches("italic").parse().unwrap_or(400);
    (italic, weight)
}

fn variant_label(value: &str) -> String {
    let (italic, weight) = variant_parts(value);
    let name = match weight {
        100 => "Thin",
        200 => "Extra Light",
        300 => "Light",
        400 => "Regular",
        500 => "Medium",
        600 => "Semi Bold",
        700 => "Bold",
        800 => "Extra Bold",
        900 => "Black",
        950 => "Extra Black",
        _ => "Weight",
    };
    if italic {
        format!("{name} Italic ({weight})")
    } else {
        format!("{name} ({weight})")
    }
}

fn family_param(family: &str) -> String {
    sdk::encode_form_query(family).replace('*', "%2A")
}

fn stylesheet(font: &Font, selected: &[Value], link: bool) -> String {
    let variants: BTreeSet<_> = selected
        .iter()
        .filter_map(Value::as_str)
        .map(variant_parts)
        .collect();
    let italic = variants.iter().any(|(italic, _)| *italic);
    let weight = variants
        .iter()
        .map(|(is_italic, n)| {
            if italic {
                format!("{},{n}", u8::from(*is_italic))
            } else {
                n.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(";");
    let axes = if variants.is_empty() {
        String::new()
    } else if italic {
        format!(":ital,wght@{weight}")
    } else {
        format!(":wght@{weight}")
    };
    let url = format!(
        "https://fonts.googleapis.com/css2?family={}{axes}",
        family_param(&font.family)
    );
    if link {
        format!("<link rel=\"preconnect\" href=\"https://fonts.googleapis.com\">\n<link rel=\"preconnect\" href=\"https://fonts.gstatic.com\" crossorigin>\n<link href=\"{url}&amp;display=swap\" rel=\"stylesheet\">")
    } else {
        format!("<style>\n@import url('{url}&display=swap');\n</style>")
    }
}

impl GoogleFonts {
    fn render(&self, state: &mut Value) -> Value {
        next_generation(state);
        let mut actions = Vec::new();
        let mut rows = Vec::new();
        if let Some(index) = state["font"].as_u64() {
            let font = &self.0[index as usize];
            let query = text(state, "variantQuery").to_lowercase();
            for variant in &font.variants {
                let label = variant_label(variant);
                if !label.to_lowercase().contains(&query) && !variant.contains(&query) {
                    continue;
                }
                let selected = state["selected"]
                    .as_array()
                    .is_some_and(|list| list.contains(&json!(variant)));
                let ids = [
                    (
                        "toggle",
                        if selected {
                            "Deselect Variant"
                        } else {
                            "Select Variant"
                        },
                    ),
                    ("import", "Copy CSS @import"),
                    ("link", "Copy HTML Link"),
                    ("download", "Download Family"),
                    ("back", "Back to Font Families"),
                ]
                .map(|(op, title)| {
                    let id = item_action(state, variant, op);
                    actions.push(action(&id, title));
                    id
                });
                rows.push(row(
                    "List",
                    variant,
                    &label,
                    if selected { "Selected" } else { "" },
                    &ids,
                ));
            }
            actions.push(action("families", "Back to Font Families"));
            return view(
                "List",
                &format!("Font Variants · {}", font.family),
                "Search variants",
                text(state, "variantQuery"),
                "No matching variants",
                rows,
                actions,
                json!({"backActionId":"families"}),
            );
        }
        let mut categories = BTreeMap::new();
        for font in &self.0 {
            *categories.entry(&font.category).or_insert(0) += 1;
        }
        let category = text(state, "category");
        let query = text(state, "query").to_lowercase();
        let page = state["page"].as_u64().unwrap_or_default() as usize;
        let mut matches = self
            .0
            .iter()
            .enumerate()
            .filter(|(_, font)| {
                (category.is_empty() || category == font.category)
                    && font.family.to_lowercase().contains(&query)
            })
            .skip(page * PAGE_SIZE)
            .peekable();
        for (index, font) in matches.by_ref().take(PAGE_SIZE) {
            let key = index.to_string();
            let mut ids = Vec::new();
            for (op, label) in [
                ("variants", "Font Variants"),
                ("view", "View Family"),
                ("download", "Download Family"),
            ] {
                let id = item_action(state, &key, op);
                actions.push(action(&id, label));
                ids.push(id);
            }
            let mut item = row("Grid", &key, &font.family, &font.category, &ids);
            let name = sdk::encode_component(&font.family.replace(char::is_whitespace, ""));
            item["props"]["content"] = json!({"source":format!("{PREVIEWS}/{name}.png")});
            rows.push(item);
        }
        for (visible, op, label) in [
            (page > 0, "previous", "Previous Page"),
            (matches.peek().is_some(), "next", "Next Page"),
        ] {
            if visible {
                let id = item_action(state, "page", op);
                actions.push(action(&id, label));
                rows.push(row("Grid", op, label, "", &[id]));
            }
        }
        let filters = std::iter::once(("".into(), format!("All Categories ({})", self.0.len())))
            .chain(
                categories
                    .into_iter()
                    .map(|(category, n)| (category.clone(), format!("{category} ({n})"))),
            );
        view(
            "Grid",
            TITLE,
            "Search font families",
            text(state, "query"),
            "No matching families",
            rows,
            actions,
            json!({"searchBarAccessory":dropdown("category",category,filters)}),
        )
    }

    async fn invoke(
        &self,
        ctx: &ExtensionContext,
        payload: &Value,
        state: &mut Value,
    ) -> CoreResult {
        let id = text(payload, "actionId");
        if id == "category" {
            let choice = text(&payload["formValues"], "value");
            if !choice.is_empty() && !self.0.iter().any(|font| font.category == choice) {
                return Err("Unknown font category.".into());
            }
            state["category"] = json!(choice);
            state["page"] = json!(0);
            state["font"] = Value::Null;
            return Ok(self.render(state));
        }
        if id == "families" && state["font"].is_number() {
            state["font"] = Value::Null;
            return Ok(self.render(state));
        }
        let (key, verb) = parse_item_action(state, id)?;
        if let Some(index) = state["font"].as_u64() {
            let font = &self.0[index as usize];
            if !font.variants.iter().any(|v| v == key) {
                return Err("Unknown font variant.".into());
            }
            return match verb {
                "toggle" => {
                    let list = state["selected"].as_array_mut().expect("variant selection");
                    if let Some(index) = list.iter().position(|v| v == key) {
                        list.remove(index);
                    } else {
                        list.push(json!(key));
                    }
                    Ok(self.render(state))
                }
                "import" | "link" => {
                    let code = stylesheet(
                        font,
                        state["selected"].as_array().expect("variant selection"),
                        verb == "link",
                    );
                    effect(sdk::copy(ctx, &code).await?)?;
                    state["font"] = Value::Null;
                    state["query"] = json!("");
                    state["page"] = json!(0);
                    Ok(self.render(state))
                }
                "download" => open_family(ctx, font, true).await,
                "back" => {
                    state["font"] = Value::Null;
                    Ok(self.render(state))
                }
                _ => Err("Unknown font action.".into()),
            };
        }
        if key == "page" {
            let page = state["page"].as_u64().unwrap_or_default();
            state["page"] = json!(match verb {
                "next" => (page + 1).min(self.0.len().div_ceil(PAGE_SIZE) as u64),
                "previous" => page.saturating_sub(1),
                _ => return Err("Unknown page action.".into()),
            });
            return Ok(self.render(state));
        }
        let index = key.parse::<usize>().map_err(|_| "Unknown font family.")?;
        let font = self.0.get(index).ok_or("Unknown font family.")?;
        match verb {
            "variants" => {
                state["font"] = json!(index);
                state["variantQuery"] = json!("");
                state["selected"] = json!([]);
                Ok(self.render(state))
            }
            "view" | "download" => open_family(ctx, font, verb == "download").await,
            _ => Err("Unknown font action.".into()),
        }
    }
}

async fn open_family(ctx: &ExtensionContext, font: &Font, download: bool) -> CoreResult {
    let family = family_param(&font.family);
    let path = if download {
        format!("download?family={family}")
    } else {
        format!("specimen/{family}")
    };
    effect(sdk::open(ctx, &format!("https://fonts.google.com/{path}")).await?)
}

impl Extension for GoogleFonts {
    fn id(&self) -> &'static str {
        "com.tezbar.native.google-fonts"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        &["search-fonts"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _: &'a str,
        method: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match method {
                "extension:run-command" => {
                    *state = json!({"query":query(payload)?,"page":0,"category":"","generation":generation(state)});
                    Ok(self.render(state))
                }
                "extension:search-text-changed" => {
                    let field = if state["font"].is_number() {
                        "variantQuery"
                    } else {
                        "query"
                    };
                    state[field] = json!(query(payload)?);
                    if field == "query" {
                        state["page"] = json!(0);
                    }
                    Ok(self.render(state))
                }
                "extension:invoke-action" => self.invoke(ctx, payload, state).await,
                "extension:dispose-session" | "extension:refresh-session" => Ok(sdk::unchanged()),
                _ => Err("Unknown Google Fonts operation.".into()),
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    let fonts = serde_json::from_str(include_str!("../../google-fonts/fonts.json"))
        .map_err(|_| "Could not read the embedded font catalog.")?;
    tezbar_visible_replies::serve(GoogleFonts(fonts)).await
}
