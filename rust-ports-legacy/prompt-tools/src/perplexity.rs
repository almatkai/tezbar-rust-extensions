use crate::network::{fixed_url, post, Auth};
use crate::*;

pub const COMMANDS: &[&str] = &[
    "aiChat",
    "summarize",
    "grammar",
    "shorter",
    "longer",
    "improve",
    "ask",
    "coding",
    "casual",
    "friendly",
    "professional",
    "synonyms",
    "custom",
    "translate",
    "taskBreakdown",
];

fn title(command: &str) -> &'static str {
    match command {
        "aiChat" => "Perplexity Chat",
        "ask" => "Ask Perplexity",
        "summarize" => "Summarize Text",
        "grammar" => "Fix Spelling and Grammar",
        "shorter" => "Make Shorter",
        "longer" => "Make Longer",
        "improve" => "Improve Writing",
        "coding" => "Coding Assistant",
        "casual" => "Change Tone to Casual",
        "friendly" => "Change Tone to Friendly",
        "professional" => "Change Tone to Professional",
        "synonyms" => "Find Synonyms",
        "custom" => "Custom Action",
        "translate" => "Translate Text",
        _ => "Task Generator",
    }
}

fn choose<'a>(custom: &'a str, fallback: &'a str) -> &'a str {
    if custom.trim().is_empty() {
        fallback
    } else {
        custom
    }
}

fn instruction(command: &str, prefs: &Value) -> Result<String, String> {
    let (key, default) = match command {
        "aiChat" => ("", "Answer the current message in context."),
        "ask" => (
            "ask_sys_prompt",
            "Answer the question clearly and cite your sources.",
        ),
        "coding" => (
            "coding_sys_prompt",
            "Provide practical programming help and explain the code.",
        ),
        "summarize" => ("prompt_summarize", "Summarize the key points concisely."),
        "grammar" => (
            "prompt_grammar",
            "Correct spelling, grammar and punctuation. Return only the corrected text.",
        ),
        "shorter" => (
            "prompt_shorter",
            "Shorten the text while preserving voice and meaning.",
        ),
        "longer" => (
            "prompt_longer",
            "Expand the text without introducing unsupported details.",
        ),
        "improve" => (
            "prompt_improve",
            "Improve clarity and remove repetition while preserving meaning and tone.",
        ),
        "casual" => ("prompt_casual", "Rewrite in a casual, everyday tone."),
        "friendly" => ("prompt_friendly", "Rewrite in a warm and friendly tone."),
        "professional" => (
            "prompt_professional",
            "Rewrite in a concise and professional tone.",
        ),
        "synonyms" => (
            "prompt_synonyms",
            "List distinct synonyms for the supplied word.",
        ),
        "custom" => ("prompt_custom", ""),
        "translate" => (
            "prompt_translate",
            "Translate English to German or German to English. Preserve tone.",
        ),
        _ => (
            "prompt_task",
            "Turn this project into a checklist of actionable tasks.",
        ),
    };
    Ok(checked_text(choose(text(prefs, key), default), 8_000, "Instructions")?.to_owned())
}

fn model(command: &str, prefs: &Value) -> Result<(&'static str, String), String> {
    let model_key = match command {
        "aiChat" => "chat",
        "taskBreakdown" => "task",
        value => value,
    };
    let own = text(prefs, &format!("model_{model_key}"));
    let selected = if own.is_empty() || own == "global" {
        choose(text(prefs, "model"), "fast")
    } else {
        own
    };
    let selected = match selected {
        "sonar" | "sonar-pro" => "fast",
        "sonar-reasoning" | "sonar-reasoning-pro" => "low",
        "sonar-deep-research" => "high",
        value => value,
    };
    let kind = match selected {
        "fast" | "low" | "medium" | "high" | "xhigh" => "preset",
        value
            if value.contains('/')
                && value.len() <= 128
                && value
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || b"/-._".contains(&ch)) =>
        {
            "model"
        }
        _ => return Err("Choose a supported Perplexity preset or provider/model ID".into()),
    };
    Ok((kind, selected.into()))
}

async fn answer(command: &str, prefs: &Value, state: &mut Value, values: &Value) -> CoreResult {
    let key = required_text(
        text(prefs, "apikey"),
        8192,
        "Perplexity API key in extension preferences",
    )?;
    let input = required_text(text(values, "input"), 24_000, "Text to send")?;
    let instructions = if command == "custom" {
        required_text(text(values, "instructions"), 8_000, "Custom instructions")?.to_owned()
    } else {
        instruction(command, prefs)?
    };
    let mut turns: Vec<Value> = entries(&state["turns"]).cloned().collect();
    turns.push(json!({"type":"message","role":"user","content":input}));
    let (kind, selected) = model(command, prefs)?;
    let mut body = json!({"input":turns,"instructions":instructions,"stream":false});
    body[kind] = json!(selected);
    if kind == "model" && matches!(command, "ask" | "aiChat" | "coding") {
        body["tools"] = json!([{"type":"web_search"}]);
    }
    if selected.starts_with("anthropic/") {
        body["max_output_tokens"] = json!(8192);
    }
    let result = post(
        "Perplexity",
        fixed_url("https://api.perplexity.ai", "/v1/agent")?,
        Auth::Bearer(key),
        &body,
    )
    .await?;
    if matches!(
        text(&result, "status"),
        "failed" | "incomplete" | "cancelled"
    ) {
        return Err("Perplexity did not complete the response".into());
    }
    let assembled;
    let output = if let Some(output) = result["output_text"].as_str() {
        output
    } else {
        assembled = entries(&result["output"])
            .filter(|item| item["type"] == "message")
            .flat_map(|item| entries(&item["content"]))
            .filter(|part| part["type"] == "output_text")
            .map(|part| text(part, "text"))
            .collect::<Vec<_>>()
            .join("");
        &assembled
    };
    let output = required_text(output, 96_000, "Perplexity response")?;
    let mut sources: Vec<_> = entries(&result["output"])
        .filter(|item| item["type"] == "search_results")
        .flat_map(|item| entries(&item["results"]))
        .filter_map(|item| {
            let id = item["id"].as_u64()?;
            let url = web_url(text(item, "url"))?;
            (url.as_str().len() <= 2000).then(|| (id, url.to_string()))
        })
        .take(24)
        .collect();
    sources.sort();
    sources.dedup();
    if matches!(command, "aiChat" | "ask" | "coding") {
        turns.last_mut().unwrap()["content"] = json!(input.chars().take(3000).collect::<String>());
        turns.push(json!({"type":"message","role":"assistant","content":output.chars().take(3000).collect::<String>()}));
        if turns.len() > 12 {
            turns.drain(..turns.len() - 12);
        }
        state["turns"] = json!(turns);
    }
    state["input"] = json!(input);
    state["instructions"] = json!(instructions);
    state["answer"] = json!(output);
    state["sources"] = json!(sources);
    state["cost"] = result["usage"]["cost"]["total_cost"].clone();
    state["screen"] = json!("answer");
    Ok(Value::Null)
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    verb: &str,
    values: &Value,
    state: &mut Value,
    payload: &Value,
) -> CoreResult {
    let prefs = &payload["preferences"];
    if operation == RUN {
        state["input"] = json!(checked_text(
            text(&payload["argumentValues"], "query"),
            24_000,
            "Query"
        )?);
    }
    match verb {
        "use-selection" => {
            let selected = read_selection(ctx).await?;
            let selected = selected.as_str().unwrap_or_else(|| text(&selected, "text"));
            let selected = required_text(selected, 24_000, "Selected text")?;
            let default_question = match command {
                "ask" => text(prefs, "ask_default_question"),
                "coding" => text(prefs, "coding_default_question"),
                _ => "",
            };
            let input = if default_question.is_empty() {
                selected.to_owned()
            } else {
                format!("{default_question}\n\n{selected}")
            };
            state["input"] = json!(checked_text(
                &input,
                24_000,
                "Selected text with instructions"
            )?);
        }
        "send" => {
            answer(command, prefs, state, values).await?;
        }
        "follow-up" => {
            state["input"] = json!("");
            state["screen"] = json!("");
        }
        "edit" => {
            state["screen"] = json!("");
        }
        "new-chat" => {
            *state = json!({});
        }
        _ => {}
    }
    let title = title(command);
    let mut view = View::default();
    if state["screen"] == "answer" {
        let output = text(state, "answer");
        let mut actions = vec![view.action("Copy Response", "copy", json!(output))];
        if matches!(command, "aiChat" | "ask" | "coding") {
            actions.push(view.action("Ask a Follow-up", "follow-up", Value::Null));
            actions.push(view.action("Start Over", "new-chat", Value::Null));
        } else {
            actions.push(view.action("Edit Input", "edit", Value::Null));
        }
        let mut markdown = formatted_plain(output);
        for source in entries(&state["sources"]) {
            let id = source[0].as_u64().unwrap_or_default();
            let url = source[1].as_str().unwrap_or_default();
            actions.push(view.action(&format!("Open Source {id}"), "open", json!(url)));
            markdown.push_str(&formatted_plain(&format!("Source {id}: {url}")));
        }
        if let Some(cost) = state["cost"].as_f64() {
            markdown.push_str(&format!("\nEstimated API charge: ${cost:.6}"));
        }
        return Ok(view.detail(state, title, &markdown, &actions));
    }
    let selection = view.action("Use Selected Text", "use-selection", Value::Null);
    let mut fields = vec![field(
        "Form.TextArea",
        "input",
        "Text to Send",
        text(state, "input"),
        true,
    )];
    if command == "custom" {
        let default = choose(text(state, "instructions"), text(prefs, "prompt_custom"));
        fields.push(field(
            "Form.TextArea",
            "instructions",
            "Custom Instructions",
            default,
            true,
        ));
    }
    if text(prefs, "apikey").trim().is_empty() {
        fields.push(description(
            "Set your Perplexity API key in the extension’s password preference.",
        ));
    }
    fields.push(description("Review the text before submitting. Perplexity receives this text and recent turns in this session. The chosen preset may use web search."));
    Ok(view.form(
        state,
        title,
        fields,
        ("Send to Perplexity", "send"),
        vec![selection],
    ))
}
