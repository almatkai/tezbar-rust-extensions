//! Lemniscate System Monitor: processor and memory use, and the programs behind it.
use crate::kit;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

#[cfg(any(all(target_os = "macos", not(feature = "fixture-network")), test))]
#[path = "lemniscate_system_monitor/unix_text.rs"]
mod unix_text;

#[cfg(feature = "fixture-network")]
#[path = "lemniscate_system_monitor/fake.rs"]
mod system;
#[cfg(all(not(feature = "fixture-network"), not(windows)))]
#[path = "lemniscate_system_monitor/mac.rs"]
mod system;
#[cfg(all(not(feature = "fixture-network"), windows))]
#[path = "lemniscate_system_monitor/windows.rs"]
mod system;

/// How many programs the start screen and a search show.
const TOP: usize = 10;
const MATCHES: usize = 50;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    /// When it started, in any unit that grows. Together with the number it names one process.
    pub started: u64,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Processor time used so far, in milliseconds.
    pub cpu: f64,
    /// Bytes.
    pub memory: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Reading {
    /// Milliseconds on any steady clock.
    pub at: f64,
    /// Busy and total time of each processor core since the start of the computer.
    pub cores: Vec<(f64, f64)>,
    pub memory_used: u64,
    pub memory_total: u64,
    pub processes: Vec<Process>,
}

/// What has to be remembered from one reading to work out the use until the next.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Before {
    at: f64,
    cores: Vec<(f64, f64)>,
    cpu: HashMap<String, f64>,
}

/// A program with all its processes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Program {
    pid: u32,
    started: u64,
    name: String,
    title: String,
    members: Vec<(u32, u64)>,
    cpu: f64,
    memory: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Usage {
    cores: Vec<f64>,
    memory_used: u64,
    memory_total: u64,
    programs: Vec<Program>,
}

fn key(process: &Process) -> String {
    format!("{}:{}", process.pid, process.started)
}

fn remember(reading: &Reading) -> Before {
    Before {
        at: reading.at,
        cores: reading.cores.clone(),
        cpu: reading.processes.iter().map(|process| (key(process), process.cpu)).collect(),
    }
}

fn share(part: f64, whole: f64) -> f64 {
    if whole > 0.0 {
        (part / whole * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    }
}

/// Position of the process that stands for each process: the oldest relative that is the same
/// program. A browser starts dozens of copies of itself; they count as one.
fn heads(processes: &[Process]) -> Vec<usize> {
    let places: HashMap<u32, usize> = processes.iter().enumerate().map(|(place, p)| (p.pid, place)).collect();
    let above = |place: usize| {
        let process = &processes[place];
        let parent = *places.get(&process.parent)?;
        let other = &processes[parent];
        // A number is used again after a process ends, so the parent also has to be older.
        let same = other.name == process.name && other.description == process.description;
        (parent != place && same && other.started <= process.started).then_some(parent)
    };
    (0..processes.len())
        .map(|start| {
            let mut place = start;
            // Equal start times could form a circle; no chain is longer than the list.
            for _ in 0..processes.len() {
                match above(place) {
                    Some(parent) if parent != start => place = parent,
                    _ => break,
                }
            }
            place
        })
        .collect()
}

fn usage(before: &Before, now: Reading) -> Usage {
    let cores: Vec<f64> = now
        .cores
        .iter()
        .enumerate()
        .map(|(place, (busy, total))| {
            let (old_busy, old_total) = before.cores.get(place).copied().unwrap_or_default();
            share(busy - old_busy, total - old_total)
        })
        .collect();
    let window = (now.at - before.at) * cores.len().max(1) as f64;
    let mut programs: HashMap<usize, Program> = HashMap::new();
    for (process, head) in now.processes.iter().zip(heads(&now.processes)) {
        let first = &now.processes[head];
        let program = programs.entry(head).or_insert_with(|| {
            let name = ui::clean_line(&first.name, 200);
            let words = ui::clean_line(&first.description, 200);
            let title = if words.is_empty() { name.clone() } else { words };
            Program { pid: first.pid, started: first.started, name, title, ..Default::default() }
        });
        // A process that is new since the last reading used all its time since then.
        let spent = process.cpu - before.cpu.get(&key(process)).copied().unwrap_or(0.0);
        program.cpu = (program.cpu + share(spent, window)).min(100.0);
        program.memory += process.memory;
        program.members.push((process.pid, process.started));
    }
    let mut programs: Vec<Program> = programs.into_values().collect();
    programs.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.memory.cmp(&a.memory)).then(a.pid.cmp(&b.pid)));
    Usage { cores, memory_used: now.memory_used, memory_total: now.memory_total, programs }
}

fn matches(program: &Program, search: &str) -> bool {
    let text = format!("{} {}", program.title, program.name).to_lowercase();
    search
        .to_lowercase()
        .split_whitespace()
        .all(|word| text.contains(word) || program.members.iter().any(|(pid, _)| pid.to_string() == word))
}

fn bar(percent: f64) -> String {
    let full = (percent / 5.0).round().clamp(0.0, 20.0) as usize;
    format!("{}{} {percent:.0}%", "█".repeat(full), "░".repeat(20 - full))
}

fn size(bytes: u64) -> String {
    let mega = bytes as f64 / 1_048_576.0;
    if mega >= 1024.0 {
        format!("{:.1} GB", mega / 1024.0)
    } else {
        format!("{mega:.0} MB")
    }
}

fn stats_row(usage: &Usage) -> Value {
    let average = usage.cores.iter().sum::<f64>() / usage.cores.len().max(1) as f64;
    let memory = share(usage.memory_used as f64, usage.memory_total as f64);
    let mut rows = kit::rows(&[
        ("Memory", bar(memory)),
        ("Memory Used", format!("{} of {}", size(usage.memory_used), size(usage.memory_total))),
        ("CPU", bar(average)),
    ]);
    if usage.cores.len() > 1 {
        rows.extend(usage.cores.iter().enumerate().map(|(n, core)| (format!("Core {}", n + 1), bar(*core))));
    }
    let summary = format!("CPU {average:.0}%  RAM {memory:.0}%");
    let mut item = ui::list_item("system-stats", "System Stats", "", Some(&summary), vec![]);
    item["props"]["icon"] = json!("📊");
    item["children"] = json!([kit::panel("List.Item.Detail", None, &rows)]);
    item
}

fn program_row(view: &mut View, program: &Program, memory_total: u64) -> Value {
    let several = program.members.len() > 1;
    let kill = view.action(if several { "Kill App" } else { "Kill Process" }, "kill", json!(program));
    kit::destructive(view, &kill);
    let copy = view.action("Copy PID", "copy", program.pid.to_string());
    let memory = share(program.memory as f64, memory_total as f64);
    let rows = kit::rows(&[
        ("Process", program.name.clone()),
        ("Running Processes", program.members.len().to_string()),
        (if several { "Main PID" } else { "PID" }, program.pid.to_string()),
        ("CPU", format!("{:.1}%", program.cpu)),
        ("Memory", format!("{} ({memory:.1}%)", size(program.memory))),
    ]);
    let id = format!("{}:{}", program.pid, program.started);
    let share = format!("{:.1}%", program.cpu);
    let mut item = ui::list_item(&id, &program.title, "", Some(&share), vec![kill, copy]);
    item["children"] = json!([kit::panel("List.Item.Detail", None, &rows)]);
    item
}

async fn read() -> Result<Reading, String> {
    kit::blocking(system::read).await
}

/// Reads the computer and compares with the reading before. The first time there is none, so a
/// short wait gives something to compare with.
async fn measure(state: &mut Value) -> Result<Usage, String> {
    let before = match serde_json::from_value::<Before>(state["before"].clone()) {
        Ok(before) => before,
        Err(_) => {
            let first = read().await?;
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            remember(&first)
        }
    };
    let now = read().await?;
    state["before"] = json!(remember(&now));
    let usage = usage(&before, now);
    state["usage"] = json!(usage);
    Ok(usage)
}

fn show(state: &mut Value, usage: Result<Usage, String>) -> Value {
    let search = kit::word(&state["search"]);
    let mut view = View::default();
    let children = match usage {
        Err(reason) => {
            let again = view.action("Try Again", "refresh", Value::Null);
            vec![ui::empty("List.EmptyView", "The processes could not be read", &reason, &[again])]
        }
        Ok(usage) => {
            let rows: Vec<Value> = usage
                .programs
                .iter()
                .filter(|program| search.is_empty() || matches(program, &search))
                .take(if search.is_empty() { TOP } else { MATCHES })
                .map(|program| program_row(&mut view, program, usage.memory_total))
                .collect();
            match (search.is_empty(), rows.is_empty()) {
                (true, _) => {
                    vec![ui::section("System", vec![stats_row(&usage)]), ui::section("Top Apps and Processes", rows)]
                }
                (false, false) => vec![ui::section("Results", rows)],
                (false, true) => {
                    let words = "No running program has this name or number.";
                    vec![ui::empty("List.EmptyView", "Nothing found", words, &[])]
                }
            }
        }
    };
    let detail = children.iter().all(|child| child["type"] != "List.EmptyView");
    let props = json!({
        "isShowingDetail": detail, "searchBarPlaceholder": "Search programs by name or PID",
        "__hasServerSearch": true, "filtering": false,
    });
    view.finish(state, "System Information", ui::node("List", props, children))
}

/// `None` when the person said no.
async fn kill(ctx: &ExtensionContext, program: Program) -> Result<Option<Result<String, String>>, String> {
    let title = &program.title;
    let several = program.members.len() > 1;
    let words = match program.members.len() {
        0 | 1 => "Unsaved work in it is lost.".to_owned(),
        many => format!("This ends all {many} processes of the program. Unsaved work in it is lost."),
    };
    let button = if several { "Kill App" } else { "Kill Process" };
    if !kit::confirm(ctx, &format!("Kill {title}?"), &words, button).await? {
        return Ok(None);
    }
    let members = program.members.clone();
    let outcomes = kit::blocking(move || {
        Ok(members.into_iter().map(|(pid, started)| system::stop(pid, started)).collect::<Vec<_>>())
    })
    .await?;
    let ended = outcomes.iter().filter(|outcome| **outcome == Ok(true)).count();
    Ok(Some(match outcomes.into_iter().find_map(Result::err) {
        Some(reason) => Err(format!("{title} was not ended completely: {reason}")),
        None if ended == 0 => Ok(format!("{title} was already closed")),
        None => Ok(format!("Killed {title}")),
    }))
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => *state = json!({"search": payload["searchText"]}),
        "extension:search-text-changed" => {
            state["search"] = payload["searchText"].clone();
            // The last reading answers at once; the next refresh brings a new one.
            if let Ok(usage) = serde_json::from_value(state["usage"].clone()) {
                return Ok(show(state, Ok(usage)));
            }
        }
        "extension:refresh-session" => {}
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => {
                return ui::copy_text(ctx, &kit::word(&data), "Copied the PID").await;
            }
            Some((verb, data)) if verb == "kill" => {
                let program = serde_json::from_value(data).map_err(|_| "That program is no longer listed")?;
                let Some(outcome) = kill(ctx, program).await? else { return Ok(sdk::unchanged()) };
                let usage = measure(state).await;
                return Ok(kit::with_notice(show(state, usage), outcome));
            }
            _ => {}
        },
        _ => return Ok(sdk::unchanged()),
    }
    let usage = measure(state).await;
    Ok(show(state, usage))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, parent: u32, started: u64, name: &str, cpu: f64) -> Process {
        Process { pid, parent, started, name: name.into(), cpu, memory: 1 << 20, ..Default::default() }
    }

    #[test]
    fn copies_of_a_program_count_as_one() {
        let processes = [
            process(10, 1, 5, "browser", 0.0),
            process(11, 10, 6, "browser", 0.0),
            process(12, 11, 7, "browser", 0.0),
            process(13, 10, 8, "helper", 0.0),
            // Older than its "parent": the number was used again.
            process(14, 13, 2, "helper", 0.0),
        ];
        assert_eq!(heads(&processes), [0, 0, 0, 3, 4]);
    }

    #[test]
    fn circles_of_parents_end() {
        let processes = [process(1, 2, 5, "a", 0.0), process(2, 1, 5, "a", 0.0), process(3, 3, 5, "a", 0.0)];
        assert_eq!(heads(&processes).len(), 3);
    }

    #[test]
    fn use_is_measured_between_two_readings() {
        let reading = |at: f64, busy: f64, cpu: f64| Reading {
            at,
            cores: vec![(busy, at), (0.0, at)],
            memory_used: 1,
            memory_total: 2,
            processes: vec![process(7, 1, 1, "🙂 Работа", cpu), process(8, 7, 2, "🙂 Работа", cpu)],
        };
        let before = remember(&reading(1000.0, 100.0, 500.0));
        let usage = usage(&before, reading(2000.0, 600.0, 700.0));
        assert_eq!(usage.cores, [50.0, 0.0]);
        assert_eq!(usage.programs.len(), 1);
        // 200 ms in each of two processes, out of 2000 ms that two cores had.
        assert!((usage.programs[0].cpu - 20.0).abs() < 1e-9, "{:?}", usage.programs[0]);
        assert_eq!(usage.programs[0].members.len(), 2);
    }

    #[test]
    fn search_finds_names_and_exact_numbers() {
        let program = Program {
            title: "Веб браузер".into(),
            name: "browser.exe".into(),
            members: vec![(120, 0), (7, 0)],
            ..Default::default()
        };
        for hit in ["ВЕБ", "browser", "веб 120", "7"] {
            assert!(matches(&program, hit), "{hit}");
        }
        for miss in ["12", "веб 9", "🙂"] {
            assert!(!matches(&program, miss), "{miss}");
        }
    }

    #[test]
    fn bars_and_sizes() {
        assert_eq!(bar(50.0), "██████████░░░░░░░░░░ 50%");
        assert_eq!(bar(500.0).chars().filter(|c| *c == '█').count(), 20);
        assert_eq!(size(3 << 29), "1.5 GB");
        assert_eq!(size(5 << 20), "5 MB");
        assert_eq!(share(1.0, 0.0), 0.0);
    }
}
