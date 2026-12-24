use crate::*;

pub const COMMANDS: &[&str] = &[
    "create-command",
    "search-commands",
    "chat",
    "import-commands",
    "discover-commands",
    "manage-models",
    "menubar-item",
];
const STORE: &str = "promptlab";
const HOST: &str = "Tezbar AI settings";

const PRESETS: &[(&str, &str, &str)] = &[
    (
        "Summarize Notes",
        "Writing",
        "Summarize these notes and identify open questions.\n\n{{input}}",
    ),
    (
        "Draft a Reply",
        "Communication",
        "Draft a concise reply to this message. Preserve the facts.\n\n{{input}}",
    ),
    (
        "Review a Plan",
        "Productivity",
        "List practical risks and unanswered questions in this plan.\n\n{{input}}",
    ),
];

fn command_record(value: &Value) -> CoreResult {
    let name = required_text(text(value, "name"), 100, "Command name")?;
    if name.chars().any(char::is_control) {
        return Err("Command name contains a control character".into());
    }
    let prompt = required_text(text(value, "prompt"), 12_000, "Prompt template")?;
    let category = checked_text(text(value, "category"), 100, "Category")?;
    let min_files = value["minNumFiles"]
        .as_u64()
        .or_else(|| value["minNumFiles"].as_str().and_then(|s| s.parse().ok()))
        .unwrap_or_default();
    let missing_context = min_files > 0
        || value["requiresFiles"] == true
        || value["setupConfig"]
            .as_array()
            .is_some_and(|fields| !fields.is_empty());
    Ok(
        json!({"name":name,"prompt":prompt,"category":category,"minNumFiles":if missing_context {1} else {0},
        "favorited":value["favorited"] == true}),
    )
}

fn imported(raw: &str) -> Result<Vec<Value>, String> {
    let raw = required_text(raw, 200_000, "Command JSON")?;
    let input: Value = serde_json::from_str(raw).map_err(|_| "Invalid PromptLab command JSON")?;
    let values: Vec<&Value> = match &input {
        Value::Object(map) if map.contains_key("prompt") => vec![&input],
        Value::Object(map) => map.values().collect(),
        Value::Array(list) => list.iter().collect(),
        _ => return Err("Expected a PromptLab command, array or export object".into()),
    };
    if values.is_empty() || values.len() > 100 {
        return Err("Import between 1 and 100 commands".into());
    }
    values
        .into_iter()
        .map(|value| {
            if let Some(string) = value.as_str() {
                let value = serde_json::from_str(string)
                    .map_err(|_| "Invalid serialized PromptLab command")?;
                command_record(&value)
            } else {
                command_record(value)
            }
        })
        .collect()
}

fn records<'a>(store: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    store[key]
        .as_object()
        .into_iter()
        .flat_map(|entries| entries.values())
}

fn current_model(store: &Value) -> &Value {
    &store["models"][text(store, "defaultModel")]
}

fn model_label(store: &Value) -> String {
    if current_model(store).is_null() {
        HOST.into()
    } else {
        format!("local Ollama · {}", text(current_model(store), "name"))
    }
}

fn default_chat_prompt(prefs: &Value) -> &str {
    let prompt = text(prefs, "basePrompt");
    if prompt.is_empty() {
        "Answer the user clearly and use the conversation context."
    } else {
        prompt
    }
}

fn template(prompt: &str, input: &str, selected: &str) -> Result<String, String> {
    let mut output = String::new();
    let mut remaining = prompt;
    while let Some((literal, after_open)) = remaining.split_once("{{") {
        output.push_str(literal);
        let (key, rest) = after_open
            .split_once("}}")
            .ok_or("Unclosed prompt placeholder")?;
        output.push_str(match key.trim() {
            "input" => input,
            "selectedText" | "selected-text" => selected,
            _ => return Err("This template uses an unsupported placeholder. Edit it to use {{input}} or {{selectedText}}.".into()),
        });
        if output.len() > 100_000 {
            return Err("Expanded prompt exceeds the size limit".into());
        }
        remaining = rest;
    }
    output.push_str(remaining);
    Ok(output)
}

async fn execute(
    ctx: &ExtensionContext,
    state: &mut Value,
    prefs: &Value,
    store: &Value,
    input: &str,
    chat: bool,
) -> CoreResult {
    let input = checked_text(input, 40_000, "Prompt input")?;
    let selected = text(state, "selection");
    let prompt = if chat {
        format!("{}\n\n{input}", default_chat_prompt(prefs))
    } else {
        let cmd = &state["template"];
        if cmd["minNumFiles"] != 0 {
            return Err(
                "This template requires file or setup context unavailable in this port".into(),
            );
        }
        template(text(cmd, "prompt"), input, selected)?
    };
    let prompt = format!(
        "{}\n{prompt}\n{}",
        text(prefs, "promptPrefix"),
        text(prefs, "promptSuffix")
    );
    let prompt = required_text(&prompt, 100_000, "Expanded prompt")?;
    if chat && input.is_empty() {
        return Err("Enter a chat message".into());
    }
    let mut turns: Vec<Value> = if chat && prefs["useConversationHistory"] != false {
        entries(&state["turns"]).cloned().collect()
    } else {
        vec![]
    };
    turns.push(json!({"role":"user","content":prompt}));
    let active = current_model(store);
    let result = if active.is_null() {
        let transcript = if turns.len() == 1 {
            prompt.into()
        } else {
            turns
                .iter()
                .map(|turn| format!("{}: {}", text(turn, "role"), text(turn, "content")))
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        host_ai(ctx, &transcript).await?
    } else {
        crate::network::ollama(
            text(active, "endpoint"),
            text(active, "model"),
            &json!(turns),
        )
        .await?
    };
    if chat {
        turns.last_mut().unwrap()["content"] = json!(input.chars().take(3000).collect::<String>());
        turns.push(
            json!({"role":"assistant","content":result.chars().take(3000).collect::<String>()}),
        );
        if turns.len() > 10 {
            turns.drain(..turns.len() - 10);
        }
        state["turns"] = json!(turns);
    }
    state["result"] = json!(result);
    state["screen"] = json!("answer");
    Ok(Value::Null)
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    verb: &str,
    data: &Value,
    state: &mut Value,
    payload: &Value,
) -> CoreResult {
    if operation == RUN {
        state["screen"] = json!(match command {
            "create-command" => "edit",
            "import-commands" => "import",
            "discover-commands" => "discover",
            "manage-models" => "models",
            "chat" => "chat",
            "menubar-item" => "menu",
            _ => "commands",
        });
        state["query"] = json!(checked_text(
            text(&payload["argumentValues"], "commandName"),
            100,
            "Command name"
        )?);
        state["input"] = json!(checked_text(
            text(&payload["argumentValues"], "initialQuery"),
            40_000,
            "Initial query"
        )?);
    }
    let prefs = &payload["preferences"];
    let values = &payload["formValues"];
    let mut store = sdk::read_store(ctx, STORE).await?;
    match verb {
        "go" => {
            state["screen"] = data.clone();
            state["query"] = json!("");
            state["template"] = Value::Null;
            state["original"] = Value::Null;
        }
        "edit" | "preview" => {
            let record = data
                .as_str()
                .and_then(|key| store["commands"].get(key))
                .cloned()
                .unwrap_or_else(|| data.clone());
            if !record.is_object() {
                return Err("This template is no longer available".into());
            }
            state["template"] = record;
            state["selection"] = json!("");
            state["input"] = json!("");
            state["screen"] = json!(verb);
            state["original"] = data.as_str().map_or(Value::Null, |name| json!(name));
        }
        "save" | "install" | "import" => {
            let records = match verb {
                "save" => vec![command_record(values)?],
                "install" => vec![command_record(data)?],
                _ => imported(text(values, "json"))?,
            };
            let saving = verb == "save";
            let overwrite = verb == "import" && values["overwrite"] == true;
            let original = text(state, "original").to_owned();
            store = sdk::update_store(ctx, STORE, move |store| {
                if store["commands"].is_null() {
                    store["commands"] = json!({});
                }
                let saved = store["commands"]
                    .as_object_mut()
                    .ok_or("Invalid command store")?;
                if saving {
                    let name = text(&records[0], "name");
                    if name != original && saved.contains_key(name) {
                        return Err("A command already uses that name".into());
                    }
                    if !original.is_empty() {
                        saved.remove(&original).ok_or("This template was removed")?;
                    }
                }
                for mut record in records {
                    let base = text(&record, "name").to_owned();
                    let mut name = base.clone();
                    for suffix in 2..=202 {
                        if overwrite || !saved.contains_key(&name) {
                            break;
                        }
                        name = format!("{base} {suffix}");
                    }
                    if !overwrite && saved.contains_key(&name) {
                        return Err("Too many commands with this name".into());
                    }
                    if saved.len() >= 200 && !saved.contains_key(&name) {
                        return Err("PromptLab can store up to 200 commands".into());
                    }
                    record["name"] = json!(name);
                    saved.insert(name, record);
                }
                Ok(())
            })
            .await?;
            state["query"] = json!("");
            state["screen"] = json!("commands");
        }
        "favorite" | "delete" => {
            let name = data.as_str().ok_or("Invalid template name")?.to_owned();
            let deleting = verb == "delete";
            store = sdk::update_store(ctx, STORE, move |store| {
                let saved = store["commands"]
                    .as_object_mut()
                    .ok_or("Command store is empty")?;
                if deleting {
                    saved
                        .remove(&name)
                        .ok_or("This template was already removed")?;
                } else {
                    let record = saved.get_mut(&name).ok_or("This template was removed")?;
                    record["favorited"] = json!(record["favorited"] != true);
                }
                Ok(())
            })
            .await?;
        }
        "save-model" => {
            let name = required_text(text(values, "name"), 100, "Model display name")?.to_owned();
            let endpoint = checked_text(text(values, "endpoint"), 1024, "Ollama endpoint")?;
            crate::network::ollama_url(endpoint)?;
            let model = required_text(text(values, "model"), 200, "Ollama model")?;
            let record = json!({"name":name,"endpoint":endpoint,"model":model});
            store = sdk::update_store(ctx, STORE, move |store| {
                if store["models"].is_null() {
                    store["models"] = json!({});
                }
                let models = store["models"]
                    .as_object_mut()
                    .ok_or("Invalid model store")?;
                if models.len() >= 30 && !models.contains_key(&name) {
                    return Err("PromptLab can store up to 30 models".into());
                }
                models.insert(name.clone(), record);
                if text(store, "defaultModel").is_empty() {
                    store["defaultModel"] = json!(name);
                }
                Ok(())
            })
            .await?;
            state["screen"] = json!("models");
        }
        "choose-model" | "delete-model" => {
            let name = data.as_str().unwrap_or_default().to_owned();
            let choosing = verb == "choose-model";
            store = sdk::update_store(ctx, STORE, move |store| {
                if choosing {
                    if !name.is_empty() && store["models"].get(&name).is_none() {
                        return Err("Model no longer exists".into());
                    }
                    store["defaultModel"] = json!(name);
                } else {
                    store["models"]
                        .as_object_mut()
                        .and_then(|models| models.remove(&name))
                        .ok_or("Model no longer exists")?;
                    if store["defaultModel"] == name {
                        store["defaultModel"] = json!("");
                    }
                }
                Ok(())
            })
            .await?;
        }
        "selection" => {
            let selected = read_selection(ctx).await?;
            let selected = selected.as_str().unwrap_or_else(|| text(&selected, "text"));
            let selected = required_text(selected, 40_000, "Selected text")?;
            state["selection"] = json!(selected);
            state["input"] = json!(selected);
        }
        "run-template" | "send-chat" => {
            let confirmed = text(values, "selectedText");
            state["selection"] = json!(checked_text(confirmed, 40_000, "Selected text")?);
            execute(
                ctx,
                state,
                prefs,
                &store,
                text(values, "input"),
                verb == "send-chat",
            )
            .await?;
            state["fromChat"] = json!(verb == "send-chat");
        }
        "new-chat" => {
            state["turns"] = json!([]);
            state["input"] = json!("");
            state["screen"] = json!("chat");
        }
        "continue" => {
            state["input"] = json!("");
            state["screen"] = json!("chat");
        }
        _ => {}
    }
    render(state, prefs, &store)
}

fn render(state: &mut Value, prefs: &Value, store: &Value) -> CoreResult {
    let mut view = View::default();
    let screen = text(state, "screen");
    let result = match screen {
        "menu" => {
            let mut rows = Vec::new();
            for (key, title, target) in [
                ("showNewChatShortcut", "New Chat", "chat"),
                (
                    "showAllCommandsShortcut",
                    "My PromptLab Commands",
                    "commands",
                ),
                (
                    "showPromptLabStoreShortcut",
                    "Starter Templates",
                    "discover",
                ),
                ("showNewCommandShortcut", "New PromptLab Command", "edit"),
            ] {
                let enabled = prefs[key]
                    .as_bool()
                    .unwrap_or(key != "showPromptLabStoreShortcut");
                if enabled {
                    let action = view.action(title, "go", json!(target));
                    rows.push(menu_item(title, &action));
                }
            }
            if prefs["displayFavorites"] != false {
                for record in records(store, "commands")
                    .filter(|entry| entry["favorited"] == true)
                    .take(20)
                {
                    let name = text(record, "name");
                    let action = view.action(name, "preview", json!(name));
                    rows.push(menu_item(name, &action));
                }
            }
            view.finish(
                state,
                "PromptLab Menu Item",
                node("MenuBarExtra", json!({"title":"PromptLab"}), rows),
            )
        }
        "edit" => {
            let template = &state["template"];
            let fields = vec![
                field(
                    "Form.TextField",
                    "name",
                    "Name",
                    text(template, "name"),
                    true,
                ),
                field(
                    "Form.TextField",
                    "category",
                    "Category",
                    text(template, "category"),
                    false,
                ),
                field(
                    "Form.TextArea",
                    "prompt",
                    "Prompt Template",
                    text(template, "prompt"),
                    true,
                ),
                checkbox("favorited", "Favorite", template["favorited"] == true),
                description(
                    "Use {{input}} and {{selectedText}} for values reviewed in the run form.",
                ),
            ];
            let back = view.action("My Commands", "go", json!("commands"));
            view.form(
                state,
                "New PromptLab Command",
                fields,
                ("Save Command", "save"),
                vec![back],
            )
        }
        "import" => {
            let fields = vec![
                field("Form.TextArea", "json", "PromptLab Export JSON", "", true),
                checkbox("overwrite", "Replace commands with matching names", true),
                description("Import saves templates locally. Review a template before you run it."),
            ];
            view.form(
                state,
                "Import PromptLab Commands",
                fields,
                ("Import Commands", "import"),
                vec![],
            )
        }
        "preview" | "chat" => {
            let chat = screen == "chat";
            let title = if chat {
                "PromptLab Chat".to_owned()
            } else {
                text(&state["template"], "name").to_owned()
            };
            let mut fields = vec![field(
                "Form.TextArea",
                "input",
                if chat { "Message" } else { "Input" },
                text(state, "input"),
                chat,
            )];
            if !chat {
                fields.push(description(text(&state["template"], "prompt")));
                if text(&state["template"], "prompt").contains("selected") {
                    fields.push(field(
                        "Form.TextArea",
                        "selectedText",
                        "Selected Text",
                        text(state, "selection"),
                        false,
                    ));
                }
            }
            fields.push(description(&format!(
                "Submitting sends the reviewed prompt to {}.",
                model_label(store)
            )));
            let selection = view.action("Use Selected Text", "selection", Value::Null);
            let extra = if chat {
                view.action("Start New Chat", "new-chat", Value::Null)
            } else {
                view.action("My Commands", "go", json!("commands"))
            };
            view.form(
                state,
                &title,
                fields,
                if chat {
                    ("Send Message", "send-chat")
                } else {
                    ("Run Template", "run-template")
                },
                vec![selection, extra],
            )
        }
        "answer" => {
            let response = text(state, "result");
            let copy = view.action("Copy Response", "copy", json!(response));
            let next = if state["fromChat"] == true {
                view.action("Follow Up", "continue", Value::Null)
            } else {
                view.action("My Commands", "go", json!("commands"))
            };
            let markdown = formatted_plain(response);
            view.detail(state, "PromptLab Response", &markdown, &[copy, next])
        }
        "model-edit" => {
            let fields = vec![
                field("Form.TextField", "name", "Display Name", "", true),
                field("Form.TextField", "model", "Ollama Model ID", "", true),
                field(
                    "Form.TextField",
                    "endpoint",
                    "Loopback Endpoint",
                    "http://localhost:11434/v1",
                    true,
                ),
            ];
            view.form(
                state,
                "Add Local Model",
                fields,
                ("Save Model", "save-model"),
                vec![],
            )
        }
        "models" => {
            let mut rows = Vec::new();
            let host = view.action("Use Tezbar AI Settings", "choose-model", json!(""));
            rows.push(row(
                "host",
                HOST,
                if current_model(store).is_null() {
                    "Default"
                } else {
                    ""
                },
                &[host],
            ));
            for (i, model) in records(store, "models").enumerate() {
                let name = text(model, "name");
                let set = view.action("Set as Default", "choose-model", json!(name));
                let delete = view.action("Remove Model", "delete-model", json!(name));
                let subtitle = format!(
                    "{}{}",
                    text(model, "model"),
                    if text(store, "defaultModel") == name {
                        " · Default"
                    } else {
                        ""
                    }
                );
                rows.push(row(&format!("model-{i}"), name, &subtitle, &[set, delete]));
            }
            let add = view.action("Add Local Model", "go", json!("model-edit"));
            view.finish(
                state,
                "Manage Models",
                list(rows, "Filter models", "No models", &[add]),
            )
        }
        _ => {
            let discover = screen == "discover";
            let saved: Vec<Value> = if discover {
                PRESETS.iter().map(|(name,category,prompt)| {
                json!({"name":name,"category":category,"prompt":prompt,"minNumFiles":0})
            }).collect()
            } else {
                let mut records: Vec<_> = records(store, "commands").cloned().collect();
                records.sort_by_key(|value| {
                    (
                        if prefs["groupByCategory"] == true {
                            text(value, "category").to_lowercase()
                        } else {
                            String::new()
                        },
                        value["favorited"] != true,
                        text(value, "name").to_lowercase(),
                    )
                });
                records
            };
            let mut rows = Vec::new();
            let query = text(state, "query").to_lowercase();
            for record in saved.iter().filter(|record| matches_query(record, &query)) {
                let name = text(record, "name");
                let data = if discover {
                    record.clone()
                } else {
                    json!(name)
                };
                let preview = view.action("Review Template", "preview", data);
                let actions = if discover {
                    vec![
                        preview,
                        view.action("Install Template", "install", record.clone()),
                    ]
                } else {
                    let export = json!({name:record}).to_string();
                    vec![
                        preview,
                        view.action("Edit Template", "edit", json!(name)),
                        view.action(
                            if record["favorited"] == true {
                                "Remove Favorite"
                            } else {
                                "Add Favorite"
                            },
                            "favorite",
                            json!(name),
                        ),
                        view.action("Copy Export JSON", "copy", json!(export)),
                        view.action("Delete Template", "delete", json!(name)),
                    ]
                };
                rows.push(row(
                    &format!("command-{}", rows.len()),
                    name,
                    text(record, "category"),
                    &actions,
                ));
            }
            let create = view.action("New Command", "go", json!("edit"));
            let import = view.action("Import Commands", "go", json!("import"));
            let mut root = list(
                rows,
                "Filter templates",
                "No matching templates",
                &[create, import],
            );
            root["props"]["searchText"] = json!(text(state, "query"));
            root["props"]["__hasServerSearch"] = json!(true);
            root["props"]["filtering"] = json!(false);
            view.finish(
                state,
                if discover {
                    "PromptLab Starter Templates"
                } else {
                    "My PromptLab Commands"
                },
                root,
            )
        }
    };
    Ok(result)
}

fn matches_query(record: &Value, query: &str) -> bool {
    text(record, "name").to_lowercase().contains(query)
        || text(record, "category").to_lowercase().contains(query)
}
