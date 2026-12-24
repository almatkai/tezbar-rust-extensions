//! A development port that always belongs to the same project name.
use crate::kit;
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "port-history-v1";
const KEPT: usize = 1000;
const FIRST: u64 = 1000;
const LAST: u64 = 9999;

/// MD5 (RFC 1321), needed to give the same ports as the original extension.
fn md5(message: &[u8]) -> [u8; 16] {
    const TURNS: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
    let mut data = message.to_vec();
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend((message.len() as u64).wrapping_mul(8).to_le_bytes());
    let mut sum: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    for block in data.as_chunks::<64>().0 {
        let words: Vec<u32> = block.as_chunks().0.iter().map(|word| u32::from_le_bytes(*word)).collect();
        let [mut a, mut b, mut c, mut d] = sum;
        for step in 0..64usize {
            let (mix, word) = match step / 16 {
                0 => ((b & c) | (!b & d), step),
                1 => ((d & b) | (!d & c), (5 * step + 1) % 16),
                2 => (b ^ c ^ d, (3 * step + 5) % 16),
                _ => (c ^ (b | !d), (7 * step) % 16),
            };
            let constant = (((step + 1) as f64).sin().abs() * 4_294_967_296.0) as u32;
            let turned = a.wrapping_add(mix).wrapping_add(constant).wrapping_add(words[word]);
            (a, d, c) = (d, c, b);
            b = b.wrapping_add(turned.rotate_left(TURNS[step / 16][step % 4]));
        }
        for (total, part) in sum.iter_mut().zip([a, b, c, d]) {
            *total = total.wrapping_add(part);
        }
    }
    let mut out = [0; 16];
    for (place, byte) in out.iter_mut().zip(sum.iter().flat_map(|part| part.to_le_bytes())) {
        *place = byte;
    }
    out
}

fn base_port(project: &str) -> u64 {
    let hash = md5(project.as_bytes());
    FIRST + u64::from(u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]])) % (LAST - FIRST + 1)
}

/// The project's port. A port that the user gave to another project is skipped.
fn port_for(project: &str, history: &Map<String, Value>) -> u64 {
    if let Some(port) = history.get(project).filter(|e| e["isEdited"] == true).and_then(|e| e["port"].as_u64()) {
        return port;
    }
    let taken: Vec<u64> =
        history.iter().filter(|(name, e)| *name != project && e["isEdited"] == true).filter_map(|(_, e)| e["port"].as_u64()).collect();
    let mut port = base_port(project);
    for _ in FIRST..=LAST {
        if !taken.contains(&port) {
            break;
        }
        port = if port >= LAST { FIRST } else { port + 1 };
    }
    port
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn remember(history: &mut Map<String, Value>, project: &str, port: u64, edited: bool) {
    let time = now();
    let created = history.get(project).and_then(|e| e["createdAt"].as_str()).unwrap_or(&time).to_owned();
    let mut entry = json!({"port": port, "createdAt": created, "updatedAt": time});
    if edited {
        entry["isEdited"] = json!(true);
    }
    history.insert(project.to_owned(), entry);
    while history.len() > KEPT {
        let Some(oldest) = history.iter().min_by_key(|(_, e)| ui::text(e, "updatedAt")).map(|(name, _)| name.clone()) else { break };
        history.remove(&oldest);
    }
}

async fn change(ctx: &ExtensionContext, work: impl FnOnce(&mut Map<String, Value>) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |store| store.as_object_mut().map_or(Ok(()), work)).await.map(|_| ())
}

fn copies(view: &mut View, project: &str, port: u64) -> Vec<String> {
    vec![
        view.action("Copy Port", "copy", port.to_string()),
        view.action("Copy Project Name", "copy", project),
        view.action("Copy Project:Port", "copy", format!("{project}:{port}")),
    ]
}

async fn generate(ctx: &ExtensionContext, project: &str, state: &mut Value) -> CoreResult {
    let store = sdk::read_store(ctx, STORE).await?;
    let empty = Map::new();
    let history = store.as_object().unwrap_or(&empty);
    let port = port_for(project, history);
    let edited = history.get(project).is_some_and(|e| e["isEdited"] == true);
    if history.get(project).and_then(|e| e["port"].as_u64()) != Some(port) {
        let name = project.to_owned();
        change(ctx, move |history| {
            remember(history, &name, port, false);
            Ok(())
        })
        .await?;
    }
    let mut view = View::default();
    let actions = copies(&mut view, project, port);
    let shown = ui::clean_line(project, 200);
    let mut text = format!("# {port}\n\nThe port of **{}**. The same name always gives the same port.", ui::escape_markdown(&shown));
    if edited {
        text.push_str(" You chose this one yourself in Port History.");
    }
    let mut root = kit::detail(&text, &actions);
    root["metadata"] = ui::node(
        "Detail.Metadata",
        json!({}),
        vec![kit::label("Detail.Metadata", "Project", &shown), kit::label("Detail.Metadata", "Port", &port.to_string())],
    );
    Ok(view.finish(state, "Generate Port", root))
}

async fn history(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let store = sdk::read_store(ctx, STORE).await?;
    let mut entries: Vec<(&String, &Value)> = store.as_object().into_iter().flatten().filter(|(_, e)| e["port"].is_u64()).collect();
    entries.sort_by_key(|(name, e)| (std::cmp::Reverse(ui::text(e, "updatedAt")), *name));
    let query = ui::text(state, "query").to_owned();
    let total = entries.len();
    entries.retain(|(name, e)| kit::matches(&query, &format!("{name} {}", e["port"])));
    let found = entries.len();
    let mut view = View::default();
    let mut rows = vec![];
    for (name, entry) in entries.into_iter().take(kit::PAGE) {
        let port = entry["port"].as_u64().unwrap_or_default();
        let mut actions = copies(&mut view, name, port);
        actions.push(view.action("Edit Port", "edit", name.as_str()));
        actions.push(view.action("Delete Entry", "delete", name.as_str()));
        actions.push(view.action("Clear All History", "clear", Value::Null));
        let mut row = kit::row(name, &ui::clean_line(name, 200), "", json!("Network"), &[], actions);
        let mut notes = vec![json!({"tag": port.to_string()}), json!({"date": entry["updatedAt"]})];
        if entry["isEdited"] == true {
            notes.insert(0, json!({"text": "Your choice"}));
        }
        row["props"]["accessories"] = json!(notes);
        rows.push(row);
    }
    let rows = if total == 0 {
        vec![kit::nothing("No ports yet", "Run Generate Port with a project name. Its port then appears here.", &[])]
    } else if found == 0 {
        vec![kit::nothing("Nothing matches", "Try another project name or port.", &[])]
    } else {
        let title = if found > kit::PAGE { format!("First {} of {found}", kit::PAGE) } else { "Projects".into() };
        vec![ui::section(&title, rows)]
    };
    let root = kit::list("Project name or port", rows, &[]);
    Ok(view.finish(state, "Port History", root))
}

async fn edit(ctx: &ExtensionContext, project: &str, state: &mut Value) -> CoreResult {
    let store = sdk::read_store(ctx, STORE).await?;
    let port = store[project]["port"].as_u64().map(|p| p.to_string()).unwrap_or_default();
    let mut view = View::default();
    let save = view.submit("Save Port", "save", project);
    let mut root = ui::node(
        "Form",
        json!({"actionIds": [save]}),
        vec![
            kit::field("Form.TextField", "port", "Port", &port, "1000 to 9999"),
            kit::note(&format!("Project: {}", ui::clean_line(project, 200))),
        ],
    );
    kit::back(&mut view, &mut root);
    Ok(view.finish(state, "Edit Port", root))
}

async fn save(ctx: &ExtensionContext, project: &str, typed: &str) -> Result<u64, String> {
    let port = typed.trim().parse::<u64>().ok().filter(|p| (FIRST..=LAST).contains(p));
    let port = port.ok_or_else(|| format!("The port must be a number from {FIRST} to {LAST}"))?;
    let project = project.to_owned();
    change(ctx, move |history| {
        let other = history.iter().find(|(name, e)| **name != project && e["port"] == port).map(|(name, _)| ui::clean_line(name, 80));
        if let Some(other) = other {
            return Err(format!("Port {port} already belongs to {other}"));
        }
        remember(history, &project, port, true);
        Ok(())
    })
    .await?;
    Ok(port)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:run-command" {
        *state = json!({});
        if command == "generate-port" {
            let project = ui::text(&payload["argumentValues"], "projectName");
            if project.trim().is_empty() {
                return Err("Type a project name first".into());
            }
            if project.len() > 4000 {
                return Err("That project name is too long".into());
            }
            return generate(ctx, project, state).await;
        }
        return history(ctx, state).await;
    }
    if op == "extension:search-text-changed" {
        state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 500));
        return history(ctx, state).await;
    }
    if op != "extension:invoke-action" {
        return Ok(sdk::unchanged());
    }
    let Some((verb, data)) = ui::route(state, payload) else {
        return if command == "generate-port" { Ok(sdk::unchanged()) } else { history(ctx, state).await };
    };
    let text = data.as_str().unwrap_or_default().to_owned();
    let notice = match verb.as_str() {
        "copy" => return ui::copy_text(ctx, &text, "Copied").await,
        "edit" => {
            state["query"] = json!("");
            return edit(ctx, &text, state).await;
        }
        "back" => return history(ctx, state).await,
        "save" => format!("Port {} saved", save(ctx, &text, ui::text(&payload["formValues"], "port")).await?),
        "delete" => {
            let title = format!("Delete the port of {}?", ui::clean_line(&text, 80));
            if !kit::confirm(ctx, &title, "A port you chose yourself is lost.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, move |history| {
                history.remove(&text);
                Ok(())
            })
            .await?;
            "Entry deleted".into()
        }
        "clear" => {
            if !kit::confirm(ctx, "Clear the whole port history?", "Ports you chose yourself are lost. This cannot be undone.", "Clear").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, |history| {
                history.clear();
                Ok(())
            })
            .await?;
            "History cleared".into()
        }
        _ => return Ok(sdk::unchanged()),
    };
    Ok(kit::with_notice(history(ctx, state).await?, &notice, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> String {
        md5(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn md5_follows_the_standard() {
        assert_eq!(hex(""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex("abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(hex("message digest"), "f96b697d7cb7938d525a2f31aaf161d0");
        assert_eq!(hex("12345678901234567890123456789012345678901234567890123456789012345678901234567890"), "57edf4a22be3c955ac49da2e2107b67a");
    }

    #[test]
    fn every_length_pads_to_whole_blocks() {
        // Lengths around the block edges, checked against Python's hashlib.
        let sum = |n: usize| hex(&"a".repeat(n));
        assert_eq!(sum(55), "ef1772b6dff9a122358552954ad0df65");
        assert_eq!(sum(56), "3b0c8ac703f828b04c6c197006d17218");
        assert_eq!(sum(63), "b06521f39153d618550606be297466d5");
        assert_eq!(sum(64), "014842d480b571495a4a0363793f7367");
        assert_eq!(sum(65), "c743a45e0d2e6a95cb859adae0248435");
    }

    #[test]
    fn ports_match_the_original_extension() {
        // 1000 + (the first 32 bits of the MD5 sum) % 9000, worked out in Python.
        assert_eq!(["tezbar", "Проект 🚀", "new", "my-app"].map(base_port), [1914, 4742, 7837, 6865]);
    }

    #[test]
    fn a_chosen_port_is_kept_and_avoided_by_others() {
        let mut history = Map::new();
        let base = base_port("tezbar");
        assert!((FIRST..=LAST).contains(&base));
        remember(&mut history, "tezbar", 4321, true);
        assert_eq!(port_for("tezbar", &history), 4321);
        remember(&mut history, "other", base_port("new"), true);
        let shifted = port_for("new", &history);
        assert_eq!(shifted, if base_port("new") == LAST { FIRST } else { base_port("new") + 1 });
        // A port that was only generated does not move others.
        history.clear();
        remember(&mut history, "other", base_port("new"), false);
        assert_eq!(port_for("new", &history), base_port("new"));
    }

    #[test]
    fn old_entries_make_room() {
        let mut history = Map::new();
        for n in 0..KEPT {
            history.insert(format!("p{n}"), json!({"port": 1000, "updatedAt": format!("2020-01-01T00:00:00.{n:04}Z")}));
        }
        remember(&mut history, "Проект 🚀", 5000, false);
        assert!(history.len() == KEPT && !history.contains_key("p0") && history.contains_key("Проект 🚀"));
    }
}
