//! OpenRouter Model Search: the public model catalog with prices, limits and capabilities.
use crate::kit::{self, Catalog, Loaded};
use chrono::DateTime;
use serde_json::{json, Value};
use std::{collections::HashSet, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const MODELS_URL: &str = "https://openrouter.ai/api/v1/models";
const EVERYONE: &str = "__all__";
/// Provider logos come from this public icon package, which has a light and a dark set.
const LOGOS: &str = "@lobehub/icons-static-png";
const PAGE: u64 = 100;
/// A row has about 25 parts and the app allows 20,000 in one view.
const MOST: u64 = 600;
/// The parts of a model that the view shows; the full catalog is several times larger.
const KEPT: [&str; 11] = [
    "id",
    "name",
    "created",
    "description",
    "context_length",
    "architecture",
    "top_provider",
    "pricing",
    "hugging_face_id",
    "supported_parameters",
    "expiration_date",
];

static MODELS: Catalog<Vec<Value>> = Catalog::new("models", kit::DAY, parse_models);
static LOGO_NAMES: Catalog<Logos> = Catalog::new("logos", 30 * kit::DAY, parse_logos);

fn parse_models(value: &Value) -> Result<Vec<Value>, String> {
    let mut models: Vec<Value> = kit::list(value)
        .iter()
        .filter(|m| !ui::text(m, "id").is_empty())
        .map(|m| KEPT.iter().filter(|k| !m[**k].is_null()).map(|k| (*k, m[*k].clone())).collect())
        .collect();
    if models.is_empty() {
        return Err("OpenRouter returned a model list that could not be read".into());
    }
    models.sort_by_key(|m| std::cmp::Reverse(m["created"].as_i64().unwrap_or_default()));
    Ok(models)
}

async fn models(ctx: &ExtensionContext, force: bool) -> Result<Loaded<Vec<Value>>, String> {
    MODELS
        .load(ctx, "1", force, |_| async {
            let reply = web::Request::get(MODELS_URL).limit(16 * 1024 * 1024).timeout(20).json().await?;
            parse_models(&reply["data"]).map(Value::Array)
        })
        .await
}

// ---------------------------------------------------------------- Providers and logos

struct Logos {
    version: String,
    names: HashSet<String>,
}

fn parse_logos(value: &Value) -> Result<Logos, String> {
    let names: HashSet<_> = kit::strings(&value["names"]).into_iter().collect();
    let version = ui::text(value, "version");
    if names.is_empty() || !kit::safe_name(version) {
        return Err("The logo list could not be read".into());
    }
    Ok(Logos { version: version.into(), names })
}

/// Logos are decoration, so a slow or failing list only means rows without them.
async fn logos(ctx: &ExtensionContext) -> Option<Loaded<Logos>> {
    let load = LOGO_NAMES.load(ctx, "1", false, |_| async {
        let version = kit::npm_version(LOGOS, "latest").await?;
        let url = format!("https://data.jsdelivr.com/v1/packages/npm/{LOGOS}@{version}?structure=flat");
        let listing = web::Request::get(url).json().await?;
        let names: Vec<_> = kit::list(&listing["files"])
            .iter()
            .filter_map(|f| ui::text(f, "name").strip_prefix("/dark/")?.strip_suffix(".png"))
            .filter(|name| kit::safe_name(name))
            .collect();
        Ok(json!({"version": version, "names": names}))
    });
    tokio::time::timeout(Duration::from_secs(8), load).await.ok()?.ok()
}

/// `~openai/gpt-latest` is an alias in the same family as `openai/...`.
fn provider(id: &str) -> &str {
    id.trim_start_matches('~').split('/').next().unwrap_or_default()
}

fn letters(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn logo(logos: &Logos, model: &Value) -> Option<Value> {
    let maker = letters(provider(ui::text(model, "id")));
    let tokenizer = letters(ui::text(&model["architecture"], "tokenizer"));
    let family = ["ai", "llama"].iter().find_map(|end| maker.strip_suffix(end)).unwrap_or(&maker);
    let product = if maker == "anthropic" { "claude" } else { "" };
    let name = [product, &maker, family, &tokenizer]
        .into_iter()
        .filter(|term| !term.is_empty())
        .flat_map(|term| [format!("{term}-color"), term.to_owned()])
        .find(|name| logos.names.contains(name))?;
    let file = |theme: &str| kit::npm_file(LOGOS, &logos.version, &format!("{theme}/{name}.png"));
    Some(kit::themed(file("light"), file("dark")))
}

/// Providers with the spelling their models use, such as `openai` and "OpenAI".
fn providers(models: &[Value]) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    for model in models {
        let id = provider(ui::text(model, "id")).to_lowercase();
        if id.is_empty() || found.iter().any(|(known, _)| *known == id) {
            continue;
        }
        let maker = ui::text(model, "name").split_once(':').map_or("", |(maker, _)| maker.trim());
        // "Mistral: ..." belongs to `mistralai`. An unrelated prefix is not a provider name.
        let (short, full) = (letters(maker), letters(&id));
        let related = !short.is_empty() && (full.contains(&short) || short.contains(&full));
        let mut name = if related {
            maker.to_owned()
        } else {
            let mut rest = id.chars();
            rest.next().into_iter().flat_map(char::to_uppercase).chain(rest).collect()
        };
        if found.iter().any(|(_, taken)| *taken == name) {
            name = format!("{name} ({id})");
        }
        found.push((id, name));
    }
    found.sort();
    found
}

// ---------------------------------------------------------------- Model details

fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|n| n.is_finite())
}

/// A price per unit as dollars for `units` of them. OpenRouter marks a variable price as -1.
fn price(value: &Value, units: f64) -> String {
    match number(value).unwrap_or_default() * units {
        cost if cost < 0.0 => "varies".into(),
        cost if cost == 0.0 || cost >= 0.01 => format!("${cost:.2}"),
        cost => format!("${}", format!("{cost:.6}").trim_end_matches('0')),
    }
}

fn grouped(value: &Value) -> String {
    let Some(number) = value.as_u64() else { return "not stated".into() };
    let digits = number.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn metadata(model: &Value) -> Value {
    let kind = "List.Item.Detail";
    let (shape, pricing) = (&model["architecture"], &model["pricing"]);
    let released = model["created"]
        .as_i64()
        .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
        .map_or_else(|| "Unknown".into(), |date| date.format("%B %-d, %Y").to_string());
    let context = if model["context_length"].is_null() {
        &model["top_provider"]["context_length"]
    } else {
        &model["context_length"]
    };
    let two = |title: &str, first: String, second: String| {
        kit::tags(kind, title, [(first.as_str(), Some("blue")), (second.as_str(), Some("green"))].into_iter())
    };
    let mut rows = vec![
        kit::label(kind, "Model ID", ui::text(model, "id")),
        kit::label(kind, "Released", &released),
        two(
            "Price per 1M tokens",
            format!("In {}", price(&pricing["prompt"], 1e6)),
            format!("Out {}", price(&pricing["completion"], 1e6)),
        ),
        two(
            "Token limits",
            format!("In {}", grouped(context)),
            format!("Out {}", grouped(&model["top_provider"]["max_completion_tokens"])),
        ),
    ];
    if number(&pricing["image"]).is_some_and(|cost| cost > 0.0) {
        rows.push(kit::label(kind, "Price per 1K image tokens", &price(&pricing["image"], 1e3)));
    }
    rows.push(kit::separator(kind));
    for (title, key) in [("Input", "input_modalities"), ("Output", "output_modalities")] {
        let names = kit::strings(&shape[key]);
        if !names.is_empty() {
            rows.push(kit::tags(kind, title, names.iter().take(10).map(|n| (n.as_str(), None))));
        }
    }
    let instruct = ui::text(shape, "instruct_type");
    if !instruct.is_empty() {
        rows.push(kit::label(kind, "Instruct type", instruct));
    }
    let tokenizer = Some(ui::text(shape, "tokenizer")).filter(|t| !t.is_empty()).unwrap_or("Unknown");
    rows.push(kit::label(kind, "Tokenizer", tokenizer));
    let moderated = match model["top_provider"]["is_moderated"].as_bool() {
        Some(true) => "Yes",
        Some(false) => "No",
        None => "Unknown",
    };
    rows.push(kit::label(kind, "Moderated", moderated));
    let retires = ui::text(model, "expiration_date");
    if !retires.is_empty() {
        rows.push(kit::label(kind, "Retires", retires));
    }
    if let Some((name, target)) = hugging_face(model) {
        rows.push(kit::link(kind, "Hugging Face", &name, &target));
    }
    let parameters = kit::strings(&model["supported_parameters"]);
    if !parameters.is_empty() {
        // One row of text instead of a tag each keeps the whole catalog within the view limit.
        rows.push(kit::label(kind, "Supported parameters", &parameters.join(", ")));
    }
    ui::node("List.Item.Detail.Metadata", json!({}), rows)
}

fn path(id: &str) -> String {
    id.split('/').map(sdk::encode_component).collect::<Vec<_>>().join("/")
}

fn hugging_face(model: &Value) -> Option<(String, String)> {
    let id = ui::text(model, "hugging_face_id");
    (!id.is_empty()).then(|| (id.to_owned(), format!("https://huggingface.co/{}", path(id))))
}

fn row(view: &mut ui::View, model: &Value, logo: Option<Value>) -> Value {
    let id = ui::text(model, "id");
    let name = Some(ui::text(model, "name")).filter(|n| !n.is_empty()).unwrap_or(id);
    let page = format!("https://openrouter.ai/{}", path(id));
    let chat = format!("https://openrouter.ai/chat?models={}", sdk::encode_component(id));
    let mut actions = vec![
        view.action("Open in Browser", "open", page.as_str()),
        view.action("Open in Chatroom", "open", chat),
        view.action("Copy Model ID", "copy", id),
        view.action("Copy Model URL", "copy", page.as_str()),
    ];
    if let Some((_, target)) = hugging_face(model) {
        actions.push(view.action("Open in Hugging Face", "open", target));
    }
    let markdown = format!(
        "## {}\n\n{}",
        ui::escape_markdown(name),
        // OpenRouter writes descriptions in Markdown, with links to related models.
        ui::bounded(ui::text(model, "description"), 1500)
    );
    let mut item = ui::list_item(id, name, "", None, actions);
    item["props"]["icon"] = logo.unwrap_or_else(|| json!("raycast-Stars"));
    item["children"] =
        json!([ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![metadata(model)])]);
    item
}

fn matches(model: &Value, chosen: &str, words: &[String]) -> bool {
    let id = ui::text(model, "id");
    if chosen != EVERYONE && !provider(id).eq_ignore_ascii_case(chosen) {
        return false;
    }
    let text = format!("{} {id}", ui::text(model, "name")).to_lowercase();
    words.iter().all(|word| text.contains(word.as_str()))
}

async fn show(ctx: &ExtensionContext, state: &mut Value, force: bool) -> Value {
    let mut view = ui::View::default();
    let refresh = view.action("Refresh Model Data", "refresh", Value::Null);
    let (loaded, logos) = tokio::join!(models(ctx, force), logos(ctx));
    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(reason) => {
            let again = view.action("Refresh", "refresh", Value::Null);
            let root = kit::trouble("Could not load OpenRouter's models", &reason, vec![again]);
            return kit::finish(view, state, "OpenRouter Models", root);
        }
    };
    let query = ui::text(state, "query").to_owned();
    let words: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
    let known = providers(&loaded.data);
    if !known.iter().any(|(id, _)| state["provider"] == **id) {
        state["provider"] = json!(EVERYONE);
    }
    let chosen = ui::text(state, "provider").to_owned();
    let found: Vec<_> = loaded.data.iter().filter(|m| matches(m, &chosen, &words)).collect();
    let limit = state["shown"].as_u64().unwrap_or(PAGE).clamp(PAGE, MOST);
    let rows: Vec<_> = found
        .iter()
        .take(usize::try_from(limit).unwrap_or(usize::MAX))
        .map(|model| {
            let logo = logos.as_ref().and_then(|l| logo(&l.data, model));
            row(&mut view, model, logo)
        })
        .collect();
    let shown = rows.len();
    let children = if rows.is_empty() {
        vec![ui::empty("List.EmptyView", "No models found", "Try another name or provider", &[])]
    } else {
        let title = if shown == found.len() {
            format!("{shown} models")
        } else {
            format!("{shown} of {} models", found.len())
        };
        vec![ui::section(&title, rows)]
    };
    let options = [(EVERYONE, "All providers")]
        .into_iter()
        .chain(known.iter().map(|(id, name)| (id.as_str(), name.as_str())));
    let props = json!({
        "searchBarPlaceholder": "Search models",
        "searchText": query,
        "filtering": false,
        "__hasServerSearch": true,
        "__hasMore": shown < found.len() && limit < MOST,
        "isShowingDetail": shown > 0,
        "searchBarAccessory": view.dropdown("Provider", &chosen, "provider", options),
        "actionIds": [refresh],
    });
    let reply = kit::finish(view, state, "OpenRouter Models", ui::node("List", props, children));
    match loaded.notice.as_ref().filter(|_| force) {
        Some(reason) => kit::with_toast(reply, "Showing saved models", reason, false),
        None => reply,
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let mut force = false;
    match op {
        kit::RUN | kit::SEARCH => {
            state["query"] = json!(kit::typed(payload));
            state["shown"] = json!(PAGE);
        }
        kit::MORE => state["shown"] = json!(state["shown"].as_u64().unwrap_or(PAGE) + PAGE),
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "provider" => {
                    state["provider"] = payload["formValues"]["value"].clone();
                    state["shown"] = json!(PAGE);
                }
                "refresh" => force = true,
                _ => {}
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(show(ctx, state, force).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_and_limits_are_readable() {
        assert_eq!(price(&json!("0.00004"), 1e6), "$40.00");
        assert_eq!(price(&json!("0.000000004"), 1e6), "$0.004");
        assert_eq!(price(&json!("0"), 1e6), "$0.00");
        assert_eq!(price(&json!("-1"), 1e6), "varies");
        assert_eq!(price(&json!("NaN"), 1e6), "$0.00");
        assert_eq!(price(&Value::Null, 1e6), "$0.00");
        assert_eq!(grouped(&json!(1_050_000)), "1,050,000");
        assert_eq!(grouped(&json!(999)), "999");
        assert_eq!(grouped(&Value::Null), "not stated");
    }

    #[test]
    fn providers_use_the_spelling_of_their_models() {
        let models = [
            json!({"id": "openai/gpt", "name": "OpenAI: GPT"}),
            json!({"id": "~openai/latest", "name": "Latest"}),
            json!({"id": "x-ai/grok", "name": "xAI: Grok"}),
            json!({"id": "gryphe/m", "name": "MythoMax 13B"}),
            json!({"id": "meta/a", "name": "Meta: A"}),
            json!({"id": "meta-llama/b", "name": "Meta: B"}),
            json!({"id": "", "name": ""}),
        ];
        let found = providers(&models);
        let shown: Vec<_> = found.iter().map(|(id, name)| (id.as_str(), name.as_str())).collect();
        let expected = [
            ("gryphe", "Gryphe"),
            ("meta", "Meta"),
            ("meta-llama", "Meta (meta-llama)"),
            ("openai", "OpenAI"),
            ("x-ai", "xAI"),
        ];
        assert_eq!(shown, expected);
    }

    #[test]
    fn logos_match_provider_family_or_tokenizer() {
        let names = ["claude-color", "anthropic", "meta-color", "meta", "openai", "qwen-color", "xai"];
        let logos = Logos { version: "2.0.0".into(), names: names.map(str::to_owned).into() };
        let name = |id: &str, tokenizer: &str| {
            let model = json!({"id": id, "architecture": {"tokenizer": tokenizer}});
            logo(&logos, &model).map(|v| {
                let dark = v["source"]["dark"].as_str().unwrap_or_default().to_owned();
                dark.rsplit('/').next().unwrap_or_default().to_owned()
            })
        };
        assert_eq!(name("anthropic/claude", "Claude").as_deref(), Some("claude-color.png"));
        assert_eq!(name("meta-llama/llama", "Llama3").as_deref(), Some("meta-color.png"));
        assert_eq!(name("~openai/latest", "GPT").as_deref(), Some("openai.png"));
        assert_eq!(name("x-ai/grok", "Grok").as_deref(), Some("xai.png"));
        assert_eq!(name("nex-agi/tune", "Qwen").as_deref(), Some("qwen-color.png"));
        assert_eq!(name("gryphe/x", "Other"), None);
    }

    #[test]
    fn incomplete_models_do_not_break_the_list() {
        assert!(parse_models(&json!([{"name": "no id"}, 3])).is_err());
        assert!(parse_models(&json!({"error": 1})).is_err());
        let models = parse_models(&json!([{"id": "a/b"}, {"id": "c/d", "created": 5}])).unwrap();
        assert_eq!(models[0]["id"], "c/d");
        let mut view = ui::View::default();
        assert_eq!(row(&mut view, &models[1], None)["props"]["title"], "a/b");
    }

    #[test]
    fn every_search_word_must_match() {
        let model = json!({"id": "openai/gpt-5", "name": "OpenAI: GPT-5"});
        let words = |q: &str| q.split_whitespace().map(str::to_lowercase).collect::<Vec<_>>();
        assert!(matches(&model, EVERYONE, &words("GPT open")));
        assert!(matches(&model, "OpenAI", &[]));
        assert!(!matches(&model, "google", &[]));
        assert!(!matches(&model, EVERYONE, &words("gpt модель")));
    }
}
