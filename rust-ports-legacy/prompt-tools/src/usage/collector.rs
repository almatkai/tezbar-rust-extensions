use super::Usage;
use cap_std::{ambient_authority, fs::Dir};
use chrono::{DateTime, Local, NaiveDate};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

const MAX_SCAN_BYTES: u64 = 128 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;
const MAX_DIRECTORIES: usize = 1_024;
const MAX_FILES: usize = 2_048;
const MAX_EVENTS: usize = 200_000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    #[serde(rename = "type")]
    kind: String,
    timestamp: Option<String>,
    request_id: Option<String>,
    session_id: Option<String>,
    #[serde(rename = "costUSD")]
    cost: Option<f64>,
    message: Option<Message>,
}

#[derive(Deserialize)]
struct Message {
    id: Option<String>,
    model: Option<String>,
    usage: Option<Counters>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Counters {
    input_tokens: u64,
    output_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_read_input_tokens: u64,
}

struct Event {
    date: NaiveDate,
    session: String,
    model: String,
    usage: Usage,
}

fn identifier(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 128
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn decode(
    line: &[u8],
    fallback_session: &str,
) -> Option<(Option<(String, String, String)>, Event)> {
    let record: Record = serde_json::from_slice(line).ok()?;
    if record.kind != "assistant" {
        return None;
    }
    let date = DateTime::parse_from_rfc3339(record.timestamp.as_deref()?)
        .ok()?
        .with_timezone(&Local)
        .date_naive();
    let message = record.message?;
    let counters = message.usage?;
    let tokens = counters
        .input_tokens
        .checked_add(counters.output_tokens)?
        .checked_add(counters.cache_creation_input_tokens)?
        .checked_add(counters.cache_read_input_tokens)?;
    let cost = record
        .cost
        .filter(|cost| (0.0..=1_000_000.0).contains(cost));
    if tokens > 1_000_000_000_000 || (tokens == 0 && cost.is_none()) {
        return None;
    }
    let session = record
        .session_id
        .filter(|value| identifier(value))
        .unwrap_or_else(|| fallback_session.to_owned());
    let model = message
        .model
        .filter(|value| identifier(value))
        .unwrap_or_else(|| "Unknown model".into());
    let dedupe = message.id.filter(|value| identifier(value)).map(|id| {
        match record.request_id.filter(|value| identifier(value)) {
            Some(request) => (String::new(), id, request),
            None => (session.clone(), id, String::new()),
        }
    });
    Some((
        dedupe,
        Event {
            date,
            session,
            model,
            usage: Usage {
                tokens,
                input: counters.input_tokens,
                output: counters.output_tokens,
                cost: cost.unwrap_or(0.0),
                recorded_cost: cost.is_some(),
                missing_cost: cost.is_none(),
            },
        },
    ))
}

#[derive(Default)]
struct Group {
    usage: Usage,
    models: BTreeMap<String, Usage>,
}

impl Group {
    fn add(&mut self, event: &Event) {
        self.usage.add(event.usage);
        self.models
            .entry(event.model.clone())
            .or_default()
            .add(event.usage);
    }

    fn data(self, dimension: &str, label: &str) -> Value {
        let mut value = self.usage.data();
        value[dimension] = json!(label);
        value["modelBreakdowns"] = json!(self
            .models
            .into_iter()
            .map(|(model, usage)| {
                let mut data = usage.data();
                data["modelName"] = json!(model);
                data
            })
            .collect::<Vec<_>>());
        value
    }
}

fn files(root: &Dir) -> Result<Vec<PathBuf>, String> {
    let mut pending = vec![PathBuf::from(".")];
    let mut visited = HashSet::new();
    let mut files = HashSet::new();
    while let Some(path) = pending.pop() {
        if !visited.insert(path.clone()) {
            continue;
        }
        if visited.len() > MAX_DIRECTORIES {
            return Err("The configured folder contains too many directories to scan".into());
        }
        let entries = root
            .read_dir(&path)
            .map_err(|_| "Could not read a directory under the configured usage logs folder")?;
        for entry in entries {
            let entry = entry.map_err(|_| "Could not read a usage log directory entry")?;
            let ty = entry
                .file_type()
                .map_err(|_| "Could not inspect a usage log directory entry")?;
            let name = PathBuf::from(entry.file_name());
            if ty.is_symlink()
                || (!ty.is_dir()
                    && !(ty.is_file()
                        && name
                            .extension()
                            .is_some_and(|value| value.eq_ignore_ascii_case("jsonl"))))
            {
                continue;
            }
            let child = path.join(name);
            if ty.is_dir() {
                pending.push(child);
            } else {
                files.insert(child);
            }
            if pending.len() > MAX_DIRECTORIES || files.len() > MAX_FILES {
                return Err("The configured folder contains too many usage logs to scan".into());
            }
        }
    }
    let mut files: Vec<_> = files.into_iter().collect();
    files.sort();
    Ok(files)
}

pub(super) fn collect(path: &Path) -> Result<Value, String> {
    if !path.is_absolute() {
        return Err("Set an absolute path to your Claude Code projects folder".into());
    }
    let root = Dir::open_ambient_dir(path, ambient_authority())
        .map_err(|_| "Could not open the configured Claude Code projects folder")?;
    let mut deduped: HashMap<_, Event> = HashMap::new();
    let mut unkeyed = Vec::new();
    let mut remaining = MAX_SCAN_BYTES;
    for (index, path) in files(&root)?.into_iter().enumerate() {
        let file = root
            .open(&path)
            .map_err(|_| "Could not open a usage log in the configured folder")?;
        let info = file
            .metadata()
            .map_err(|_| "Could not inspect a usage log in the configured folder")?;
        if !info.is_file() {
            continue;
        }
        let budget = remaining.min(MAX_FILE_BYTES);
        if info.len() > budget {
            return Err(
                "Usage logs exceed the scan size limit. Choose a smaller projects folder".into(),
            );
        }
        let fallback = format!("Local session {}", index + 1);
        let mut reader = BufReader::new(file.take(budget + 1));
        let mut line = Vec::new();
        let mut file_bytes = 0;
        while {
            line.clear();
            reader
                .read_until(b'\n', &mut line)
                .map_err(|_| "Could not read a usage log")?
                != 0
        } {
            file_bytes += line.len() as u64;
            if file_bytes > budget || line.len() > MAX_LINE_BYTES {
                return Err("A usage log exceeds the scan or line size limit".into());
            }
            if let Some((key, event)) = decode(&line, &fallback) {
                if let Some(key) = key {
                    let saved = deduped.entry(key).or_insert_with(|| Event {
                        date: event.date,
                        session: event.session.clone(),
                        model: event.model.clone(),
                        usage: Usage::default(),
                    });
                    // A streamed response can record several cumulative snapshots.
                    if event.usage.tokens > saved.usage.tokens
                        || (event.usage.tokens == saved.usage.tokens
                            && (event.usage.recorded_cost || !saved.usage.recorded_cost))
                    {
                        *saved = event;
                    }
                } else {
                    unkeyed.push(event);
                }
            }
            if deduped.len() + unkeyed.len() > MAX_EVENTS {
                return Err("The configured folder exceeds the usage event limit".into());
            }
        }
        remaining -= file_bytes;
    }
    let mut daily: BTreeMap<String, Group> = BTreeMap::new();
    let mut monthly: BTreeMap<String, Group> = BTreeMap::new();
    let mut sessions: BTreeMap<String, Group> = BTreeMap::new();
    for event in deduped.into_values().chain(unkeyed) {
        daily.entry(event.date.to_string()).or_default().add(&event);
        monthly
            .entry(event.date.format("%Y-%m").to_string())
            .or_default()
            .add(&event);
        sessions
            .entry(event.session.clone())
            .or_default()
            .add(&event);
    }
    Ok(
        json!({"daily": daily.into_iter().map(|(label, data)| data.data("date", &label)).collect::<Vec<_>>(),
              "monthly": monthly.into_iter().map(|(label, data)| data.data("month", &label)).collect::<Vec<_>>(),
              "sessions": sessions.into_iter().map(|(label, data)| data.data("sessionId", &label)).collect::<Vec<_>>() }),
    )
}
