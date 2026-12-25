//! The Skills command line program, its lock file and the folders it has filled.
use crate::{program, shared};
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};
use std::{path::{Path, PathBuf}, time::Duration};
use tezbar_port_kit::ui;
use tokio::sync::Mutex;

pub const NO_RUNNER: &str = "Neither bunx nor npx was found. Install Bun or Node.js, or set the Custom npx Path in the settings.";
pub const NO_CUSTOM: &str = "The Custom npx Path in the settings does not lead to a program";
const READ: Duration = Duration::from_secs(100);
const CHANGE: Duration = Duration::from_secs(170);

/// Two runs at once would spoil each other's lock file.
static ONE: Mutex<()> = Mutex::const_new(());

/// The name an agent has on screen and the one it has in the program, by turns.
const AGENTS: &str = "AdaL=adal AiderDesk=aider-desk Amp=amp Antigravity=antigravity Antigravity_CLI=antigravity-cli AstrBot=astrbot \
Augment=augment Autohand_Code_CLI=autohand-code Claude_Code=claude-code Cline=cline Code_Studio=codestudio CodeArts_Agent=codearts-agent \
CodeBuddy=codebuddy Codemaker=codemaker Codex=codex Command_Code=command-code Continue=continue Cortex_Code=cortex Crush=crush Cursor=cursor \
Deep_Agents=deepagents Devin_for_Terminal=devin Dexto=dexto Droid=droid Eve=eve Firebender=firebender ForgeCode=forgecode fx=fx \
Gemini_CLI=gemini-cli GitHub_Copilot=github-copilot Goose=goose Grok_Build=grok Hermes_Agent=hermes-agent IBM_Bob=bob iFlow_CLI=iflow-cli \
inference.sh=inference-sh Jazz=jazz Junie=junie Kilo_Code=kilo Kimchi=kimchi Kimi_Code_CLI=kimi-code-cli Kiro_CLI=kiro-cli Kode=kode \
Lingma=lingma Loaf=loaf MCPJam=mcpjam MiniMax_Code=minimax-code Mistral_Vibe=mistral-vibe Moxby=moxby Mux=mux Neovate=neovate Ona=ona \
OpenClaw=openclaw OpenCode=opencode OpenHands=openhands Pi=pi Pochi=pochi Posit_Assistant=posit-assistant PromptScript=promptscript \
Qoder=qoder Qoder_CN=qoder-cn Qwen_Code=qwen-code Reasonix=reasonix Replit=replit Roo_Code=roo Rovo_Dev=rovodev Sarvam_Code=sarvam-code \
Tabnine_CLI=tabnine-cli Terramind=terramind Tinycloud=tinycloud Trae=trae Trae_CN=trae-cn Universal=universal Warp=warp Windsurf=windsurf \
ZCode=zcode Zed=zed Zencoder=zencoder Zenflow=zenflow";

pub fn agent_names() -> Vec<String> {
    AGENTS.split_whitespace().filter_map(|pair| pair.split_once('=')).map(|(name, _)| name.replace('_', " ")).collect()
}

fn agent_id(name: &str) -> String {
    let known = AGENTS.split_whitespace().filter_map(|pair| pair.split_once('=')).find(|(known, _)| known.replace('_', " ") == name);
    known.map_or_else(|| name.to_lowercase().split_whitespace().collect::<Vec<_>>().join("-"), |(_, id)| id.to_owned())
}

/// Whether a name from outside can be an argument without meaning anything else.
pub fn safe_argument(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphanumeric()) && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '/' | '+' | ':' | '=' | '-')) && !text.contains("..")
}

pub struct Cli {
    program: PathBuf,
    first: &'static [&'static str],
    folders: Vec<PathBuf>,
    quiet: bool,
}

impl Cli {
    pub fn find(payload: &Value) -> Result<Self, String> {
        let custom = shared::setting(payload, "customNpxPath");
        let quiet = shared::switched_on(payload, "disableSkillsCliTelemetry", false);
        let npx: &[&str] = &["-y", "skills@latest"];
        if !custom.is_empty() {
            let program = program::expanded(custom);
            if !program.is_absolute() || !program.is_file() {
                return Err(NO_CUSTOM.into());
            }
            let folders = program::folders(program.parent().map(Path::to_path_buf).into_iter().collect());
            return Ok(Self { program, first: npx, folders, quiet });
        }
        let folders = program::folders(vec![]);
        let bun = program::find("bunx", &folders).map(|program| (program, &["--silent", "skills@latest"][..]));
        let (program, first) = bun.or_else(|| program::find("npx", &folders).map(|program| (program, npx))).ok_or(NO_RUNNER)?;
        Ok(Self { program, first, folders, quiet })
    }

    async fn run(&self, args: &[&str], limit: Duration) -> Result<String, String> {
        let all: Vec<&str> = self.first.iter().chain(args).copied().collect();
        let mut env = vec![("NO_COLOR", "1"), ("npm_config_update_notifier", "false")];
        if self.quiet {
            env.push(("DISABLE_TELEMETRY", "1"));
        }
        let output = program::run(&self.program, &all, &self.folders, &env, limit).await?;
        if output.ok { Ok(output.stdout) } else { Err(output.reason("The Skills program failed without a reason")) }
    }

    async fn installed(&self) -> Result<Vec<Value>, String> {
        let text = self.run(&["list", "-g", "--json"], READ).await?;
        parse_list(&text).ok_or_else(|| {
            let start = shared::glimpse(&text, 200);
            format!("The Skills program did not print a list. It said: {}", if start.is_empty() { "nothing" } else { &start })
        })
    }

    /// The installed skills with their names, paths and agents.
    pub async fn list(&self) -> Result<Vec<Value>, String> {
        let _one = ONE.lock().await;
        self.installed().await
    }

    pub async fn add(&self, source: &str, skill: &str, agents: &[String]) -> Result<(), String> {
        let what = format!("{source}@{skill}");
        if !safe_argument(&what) || agents.is_empty() {
            return Err("This skill has a name that cannot be installed from here".into());
        }
        let ids: Vec<String> = agents.iter().map(|name| agent_id(name)).collect();
        let mut args = vec!["add", &what, "-g", "-a"];
        args.extend(ids.iter().map(String::as_str));
        args.push("-y");
        let _one = ONE.lock().await;
        self.run(&args, CHANGE).await.map(|_| ())
    }

    /// Removes a skill, but only if it is still the one the program has installed.
    pub async fn remove(&self, name: &str, agents: &[String]) -> Result<(), String> {
        let _one = ONE.lock().await;
        let rows = self.installed().await?;
        let row = rows.into_iter().find(|row| row["name"] == name).ok_or("This skill is not installed any more. Refresh the list.")?;
        let row = shared::compute(move || described(row, &lock())).await?;
        let safe = shared::strings(&row["removable"]);
        if agents.is_empty() || !agents.iter().all(|agent| safe.contains(agent)) {
            return Err("This skill has changed, so it is not removed from here. Refresh the list.".into());
        }
        let ids: Vec<String> = agents.iter().map(|name| agent_id(name)).collect();
        let mut args = vec!["remove", name, "-g", "-a"];
        args.extend(ids.iter().map(String::as_str));
        args.push("-y");
        self.run(&args, CHANGE).await.map(|_| ())
    }
}

/// The list, even if the program or npm has written something before it.
fn parse_list(text: &str) -> Option<Vec<Value>> {
    let whole = serde_json::from_str::<Vec<Value>>(text.trim()).ok();
    let rows = whole.or_else(|| serde_json::from_str(text.get(text.find('[')?..=text.rfind(']')?)?).ok())?;
    // A skill that is only in the lock file has no path.
    let row = |row: &Value| {
        let path = program::expanded(row["path"].as_str()?);
        Some(json!({"name": row["name"].as_str()?, "path": path, "agents": shared::strings(&row["agents"])}))
    };
    Some(rows.iter().filter_map(row).collect())
}

// ---------------------------------------------------------------- Lock file

fn lock_path() -> Option<PathBuf> {
    match std::env::var_os("XDG_STATE_HOME").filter(|folder| !folder.is_empty()) {
        Some(folder) => Some(PathBuf::from(folder).join("skills").join(".skill-lock.json")),
        None => program::home().map(|home| home.join(".agents").join(".skill-lock.json")),
    }
}

/// What the program has written down about each skill. Without a readable file nothing is known,
/// and what is not known is never changed.
pub fn lock() -> Map<String, Value> {
    let text = lock_path().and_then(|path| std::fs::read(path).ok()).unwrap_or_default();
    let mut value: Value = serde_json::from_slice(&text).unwrap_or_default();
    let Some(Value::Object(mut skills)) = value.get_mut("skills").map(Value::take) else {
        return Map::new();
    };
    skills.retain(|_, row| {
        let local = row["sourceType"] == "local" && row["skillPath"].is_null();
        row["source"].is_string() && row["sourceType"].is_string() && (row["skillPath"].is_string() || local)
    });
    skills
}

fn canonical(name: &str) -> Option<PathBuf> {
    program::home().map(|home| home.join(".agents").join("skills").join(name))
}

/// Whether a skill of this name is there, and where it is from.
pub fn installed_from(name: &str, lock: &Map<String, Value>) -> Option<String> {
    let folder = canonical(name).filter(|folder| shared::rx!(r"^[A-Za-z0-9._-]+$").is_match(name) && folder.is_dir());
    match lock.get(name) {
        Some(row) => Some(ui::text(row, "source").to_owned()),
        None => folder.map(|_| String::new()),
    }
}

fn hash(kind: &str, content: &[u8]) -> [u8; 20] {
    Sha1::new().chain_update(format!("{kind} {}\0", content.len())).chain_update(content).finalize().into()
}

/// The number git gives a folder with this content.
fn tree_hash(folder: &Path, depth: usize, left: &mut usize) -> Option<[u8; 20]> {
    let mut rows = vec![];
    for entry in std::fs::read_dir(folder).ok()? {
        let entry = entry.ok()?;
        *left = left.checked_sub(1)?;
        let (name, path) = (entry.file_name().into_string().ok()?, entry.path());
        let about = std::fs::symlink_metadata(&path).ok()?;
        let (mode, number) = if about.is_dir() {
            if depth == 0 {
                return None;
            }
            ("40000", tree_hash(&path, depth - 1, left)?)
        } else if about.is_symlink() {
            ("120000", hash("blob", std::fs::read_link(&path).ok()?.to_str()?.as_bytes()))
        } else if about.is_file() && about.len() < 64 * 1024 * 1024 {
            (if executable(&about) { "100755" } else { "100644" }, hash("blob", &std::fs::read(&path).ok()?))
        } else {
            return None;
        };
        // Git sorts a folder as if its name ended with a slash.
        let key = if about.is_dir() { format!("{name}/") } else { name.clone() };
        rows.push((key, format!("{mode} {name}\0"), number));
    }
    rows.sort();
    let content: Vec<u8> = rows.iter().flat_map(|(_, head, number)| head.bytes().chain(*number)).collect();
    Some(hash("tree", &content))
}

#[cfg(unix)]
fn executable(about: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    about.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_: &std::fs::Metadata) -> bool {
    false
}

/// Whether the folder still holds exactly what the program has downloaded.
fn verified(name: &str, path: &Path, entry: &Value) -> bool {
    let wanted = ui::text(entry, "skillFolderHash").to_lowercase();
    if !shared::rx!("^[a-z0-9]+(?:-[a-z0-9]+)*$").is_match(name) || entry["sourceType"] != "github" || wanted.len() != 40 {
        return false;
    }
    let Some(folder) = canonical(name).filter(|folder| folder == path) else { return false };
    let plain = std::fs::symlink_metadata(&folder).is_ok_and(|about| about.is_dir());
    let found = tree_hash(&folder, 40, &mut 5000).map(|hash| hash.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
    plain && found == Some(wanted)
}

/// The agents a skill can be taken from without touching anything a person has put there.
fn removable(name: &str, agents: &[String]) -> Vec<String> {
    let linked = || {
        let own = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|folder| !folder.is_empty()).map(PathBuf::from);
        let Some((root, folder)) = own.or_else(|| program::home().map(|home| home.join(".claude"))).zip(canonical(name)) else { return false };
        let link = root.join("skills").join(name);
        match std::fs::symlink_metadata(&link) {
            Ok(about) => about.is_symlink() && std::fs::canonicalize(&link).ok().zip(std::fs::canonicalize(folder).ok()).is_some_and(|(a, b)| a == b),
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        }
    };
    agents.iter().filter(|agent| *agent == "Codex" || (*agent == "Claude Code" && linked())).cloned().collect()
}

/// Adds to an installed skill what the lock file and its own folder tell.
pub fn described(row: Value, lock: &Map<String, Value>) -> Value {
    let (name, path) = (ui::text(&row, "name").to_owned(), PathBuf::from(ui::text(&row, "path")));
    let agents = shared::strings(&row["agents"]);
    let file = std::fs::File::open(path.join("SKILL.md")).ok();
    let mut text = vec![];
    if let Some(file) = file {
        // Only the start is shown.
        let _ = std::io::Read::read_to_end(&mut std::io::Read::take(file, 64 * 1024), &mut text);
    }
    let about = super::web::parse_skill(&String::from_utf8_lossy(&text));
    let mut out = json!({
        "name": name, "path": path, "agents": agents, "managed": false,
        "description": about["description"], "license": about["license"], "body": shared::head(ui::text(&about, "body"), 5000),
    });
    let Some(entry) = lock.get(&name) else { return out };
    let (managed, local) = (verified(&name, &path, entry), entry["sourceType"] == "local");
    if !managed && !local {
        return out;
    }
    let source = ui::text(entry, "source");
    let shown = match program::home().and_then(|home| Path::new(source).strip_prefix(home).ok().map(Path::to_path_buf)).filter(|_| local) {
        Some(rest) => Path::new("~").join(rest).to_string_lossy().into_owned(),
        None => source.to_owned(),
    };
    let link = ui::text(entry, "sourceUrl");
    out["managed"] = json!(managed);
    out["source"] = json!(shown);
    out["sourceType"] = entry["sourceType"].clone();
    out["sourceUrl"] = json!(if local { "" } else { link.strip_suffix(".git").unwrap_or(link) });
    out["ref"] = entry["ref"].clone();
    out["installedAt"] = entry["installedAt"].clone();
    out["updatedAt"] = entry["updatedAt"].clone();
    if managed {
        out["removable"] = json!(removable(&name, &agents));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_have_known_names() {
        assert_eq!(["Claude Code", "Kilo Code", "New Agent X"].map(agent_id), ["claude-code", "kilo", "new-agent-x"]);
        assert!(agent_names().len() > 75 && agent_names().contains(&"Gemini CLI".to_owned()));
    }

    #[test]
    fn arguments_stay_arguments() {
        for good in ["vercel-labs/agent-skills@react", "open.feishu.cn@a_b"] {
            assert!(safe_argument(good));
        }
        for bad in ["", "-g", "a b", "a&b", "a%b", "../x", "й", "a\"b", "$x"] {
            assert!(!safe_argument(bad), "{bad}");
        }
    }

    #[test]
    fn the_list_is_found_behind_other_output() {
        let rows = parse_list("npm notice new version\n[{\"name\":\"a\",\"path\":\"/x\",\"agents\":[\"Codex\"]},{\"name\":\"b\",\"path\":null},5]\n").unwrap();
        assert_eq!((rows.len(), &rows[0]["agents"][0]), (1, &json!("Codex")));
        assert!(parse_list("error").is_none() && parse_list("] [").is_none() && parse_list("{}").is_none());
        assert_eq!(parse_list("[]"), Some(vec![]));
    }

    #[test]
    fn folders_get_the_number_git_gives_them() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("a")).unwrap();
        std::fs::write(folder.path().join("a").join("x"), "hello\n").unwrap();
        std::fs::write(folder.path().join("a.txt"), "").unwrap();
        let hex = |hash: [u8; 20]| hash.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        // The numbers that `git hash-object` prints.
        assert_eq!(hex(hash("blob", b"hello\n")), "ce013625030ba8dba906f756967f9e9ca394464a");
        assert_eq!(hex(hash("tree", b"")), "4b825dc642cb6eb9a060e54bf8d69288fbee4904");
        let inner = [&b"100644 x\0"[..], &hash("blob", b"hello\n")].concat();
        let whole = [&b"100644 a.txt\0"[..], &hash("blob", b""), &b"40000 a\0"[..], &hash("tree", &inner)].concat();
        assert_eq!(tree_hash(folder.path(), 5, &mut 100), Some(hash("tree", &whole)));
        assert_eq!(tree_hash(folder.path(), 5, &mut 1), None);
        assert_eq!(tree_hash(folder.path(), 0, &mut 100), None);
    }
}
