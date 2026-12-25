//! Hides stored keys. What is shown, copied or put into a form has `‹hidden 1›` in place of each
//! key; saving a form puts the stored key back where its mark still is.
use serde_json::{Map, Value};

const OPEN: &str = "‹hidden ";
const CLOSE: char = '›';

/// The hidden values, numbered from one.
#[derive(Default)]
pub struct Vault(Vec<String>);

impl Vault {
    fn hide(&mut self, secret: &str) -> String {
        if secret.is_empty() {
            return String::new();
        }
        self.0.push(secret.to_owned());
        format!("{OPEN}{}{CLOSE}", self.0.len())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Puts the stored values back.
    pub fn restore(&self, text: &str) -> Result<String, String> {
        let (mut out, mut rest) = (String::new(), text);
        while let Some((before, after)) = rest.split_once(OPEN) {
            let (number, after) = after.split_once(CLOSE).ok_or(BROKEN)?;
            let at: usize = number.trim().parse().map_err(|_| BROKEN)?;
            out += before;
            out += at.checked_sub(1).and_then(|at| self.0.get(at)).ok_or(BROKEN)?;
            rest = after;
        }
        Ok(out + rest)
    }
}

const BROKEN: &str = "A mark of a hidden value was changed. Undo that, or type the value itself in its place.";

/// Whether a text still has marks instead of keys, as JSON copied from this extension does.
pub fn has_marks(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains(OPEN),
        Value::Array(items) => items.iter().any(has_marks),
        Value::Object(fields) => fields.values().any(has_marks),
        _ => false,
    }
}

/// Whether something with this name usually holds a key: `--api-key`, `GITHUB_TOKEN`, `Authorization`.
fn names_a_secret(name: &str) -> bool {
    const PARTS: [&str; 16] = [
        "token", "secret", "password", "passwd", "passphrase", "apikey", "api_key", "api-key", "accesskey", "access_key", "access-key", "credential",
        "authorization", "bearer", "cookie", "privatekey",
    ];
    const WORDS: [&str; 9] = ["key", "auth", "pat", "pwd", "pass", "sig", "signature", "dsn", "jwt"];
    let name = name.to_lowercase();
    // This one names a variable, it does not hold the token.
    if name.ends_with("env_var") || name.starts_with("env_http") {
        return false;
    }
    PARTS.iter().any(|part| name.contains(part)) || name.split(|c: char| !c.is_alphanumeric()).any(|word| WORDS.contains(&word))
}

/// Whether a word looks like a key by itself.
fn looks_like_a_key(word: &str) -> bool {
    const STARTS: [&str; 27] = [
        "sk-", "pk-", "rk-", "sk_", "pk_", "rk_", "ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_", "glpat-", "xoxb-", "xoxp-", "xapp-", "AKIA", "ASIA",
        "AIza", "ya29.", "figd_", "npm_", "hf_", "lin_api_", "ntn_", "eyJ", "shpat_",
    ];
    if word.len() >= 16 && STARTS.iter().any(|start| word.starts_with(start)) {
        return true;
    }
    let digits = word.chars().filter(char::is_ascii_digit).count();
    let (upper, lower) = (word.chars().any(|c| c.is_ascii_uppercase()), word.chars().any(|c| c.is_ascii_lowercase()));
    let plain = word.chars().all(|c| c.is_ascii_alphanumeric() || "_-=.~".contains(c));
    if plain && word.len() >= 24 && digits >= 3 && word.len() - digits >= 3 {
        return true;
    }
    let base64 = word.chars().all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c));
    base64 && word.len() >= 32 && digits > 0 && upper && lower && !word.starts_with('/')
}

fn address(text: &str, at: usize, vault: &mut Vault) -> String {
    let (scheme, rest) = text.split_at(at + 3);
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (server, tail) = rest.split_at(end);
    let server = match server.rsplit_once('@') {
        Some((who, host)) => format!("{}@{host}", vault.hide(who)),
        None => server.to_owned(),
    };
    let (path, query) = tail.split_once('?').map_or((tail, None), |(path, query)| (path, Some(query)));
    let path: Vec<String> = path.split('/').map(|part| if looks_like_a_key(part) { vault.hide(part) } else { part.to_owned() }).collect();
    let mut out = format!("{scheme}{server}{}", path.join("/"));
    if let Some(query) = query {
        let parts: Vec<String> = query
            .split('&')
            .map(|part| match part.split_once('=') {
                Some((name, value)) if names_a_secret(name) || looks_like_a_key(value) => format!("{name}={}", vault.hide(value)),
                _ => part.to_owned(),
            })
            .collect();
        out = format!("{out}?{}", parts.join("&"));
    }
    out
}

fn word(text: &str, vault: &mut Vault) -> String {
    if let Some((name, value)) = text.split_once('=').filter(|(name, _)| !name.contains("://") && !name.is_empty()) {
        let value = if names_a_secret(name) { vault.hide(value) } else { word(value, vault) };
        return format!("{name}={value}");
    }
    if let Some(at) = text.find("://") {
        return address(text, at, vault);
    }
    if looks_like_a_key(text) { vault.hide(text) } else { text.to_owned() }
}

/// Hides the keys inside a text such as a command, an argument or an address.
pub fn scan(text: &str, vault: &mut Vault) -> String {
    if text.trim_start().starts_with(['{', '[']) && names_a_secret(text) {
        return vault.hide(text);
    }
    // A header: everything after the colon belongs to it.
    if let Some((name, value)) = text.split_once(':').filter(|(name, value)| !value.starts_with("//") && names_a_secret(name)) {
        let start = value.len() - value.trim_start().len();
        return format!("{name}:{}{}", &value[..start], vault.hide(&value[start..]));
    }
    if let Some((name, value)) = text.split_once('=').filter(|(name, _)| !name.contains(char::is_whitespace) && !name.contains("://") && names_a_secret(name)) {
        return format!("{name}={}", vault.hide(value));
    }
    let (mut out, mut secret_next) = (String::new(), false);
    for part in text.split_inclusive(char::is_whitespace) {
        let bare = part.trim_end_matches(char::is_whitespace);
        out += &if secret_next && !bare.is_empty() && !bare.starts_with("--") { vault.hide(bare) } else { word(bare, vault) };
        out += &part[bare.len()..];
        if !bare.is_empty() {
            secret_next = announces(bare);
        }
    }
    out
}

/// Whether the word after this one is a key: `--token abc`, `Token: abc`, `Bearer abc`.
fn announces(word: &str) -> bool {
    let flag = (word.starts_with('-') && !word.contains('=') || word.ends_with(':')) && names_a_secret(word);
    flag || word.eq_ignore_ascii_case("bearer") || word.eq_ignore_ascii_case("basic")
}

/// Hides every value inside, whatever it looks like.
fn all(value: &Value, vault: &mut Vault) -> Value {
    match value {
        Value::Object(fields) => Value::Object(fields.iter().map(|(name, value)| (name.clone(), all(value, vault))).collect()),
        Value::Array(items) => Value::Array(items.iter().map(|item| all(item, vault)).collect()),
        Value::String(text) => Value::String(vault.hide(text)),
        Value::Number(number) => Value::String(vault.hide(&number.to_string())),
        other => other.clone(),
    }
}

fn field(name: &str, value: &Value, vault: &mut Vault) -> Value {
    // Nobody can tell which variable or header holds a key, so none is shown.
    if matches!(name, "env" | "http_headers" | "headers") || names_a_secret(name) {
        return all(value, vault);
    }
    match value {
        Value::String(text) => Value::String(scan(text, vault)),
        // Names of variables for headers whose own names sound secret.
        Value::Object(fields) if name == "env_http_headers" => fields.iter().map(|(name, value)| (name.clone(), field("", value, vault))).collect(),
        Value::Object(fields) => Value::Object(server_fields(fields, vault)),
        Value::Array(items) => {
            let mut secret_next = false;
            let hide = items.iter().map(|item| {
                let Some(text) = item.as_str() else { return field("", item, vault) };
                let shown = if secret_next && !text.starts_with("--") { vault.hide(text) } else { scan(text, vault) };
                secret_next = announces(text.trim());
                Value::String(shown)
            });
            Value::Array(hide.collect())
        }
        other => other.clone(),
    }
}

fn server_fields(fields: &Map<String, Value>, vault: &mut Vault) -> Map<String, Value> {
    fields.iter().map(|(name, value)| (name.clone(), field(name, value, vault))).collect()
}

/// The settings of a server without its keys, and the keys.
pub fn hidden(server: &Value) -> (Value, Vault) {
    let mut vault = Vault::default();
    let shown = match server {
        Value::Object(fields) => Value::Object(server_fields(fields, &mut vault)),
        other => all(other, &mut vault),
    };
    (shown, vault)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Put together at run time, so that this file holds nothing that looks like a key.
    fn fake(start: &str) -> String {
        format!("{start}{}", "a1B2c3D4".repeat(4))
    }

    #[test]
    fn no_key_is_left_and_every_key_comes_back() {
        let (long, prefixed) = (fake(""), fake("sk-"));
        let server = json!({
            "command": format!("env ACCESS_TOKEN={long} npx"),
            "args": [
                "-y", "@scope/server@1.2.3", "--api-key", "short", "--token=tiny", "--port", "8080", "-e", "DB_PASSWORD=pw 1", "-e", "DEBUG=1",
                "-H", "Authorization: Bearer zzz", "--header", "X-Name: ok", format!("https://me:pw@example.com/a/{long}/b?key=k1&page=2"), prefixed, "--token", "--verbose",
            ],
            "env": {"НАЗВАНИЕ": "значение", "EMPTY": "", "PORT": 5},
            "http_headers": {"X-Org": "org"},
            "env_http_headers": {"X-Key": "MY_VARIABLE"},
            "bearer_token_env_var": "MY_TOKEN_NAME",
            "bearer_token": "tkn",
            "url": "https://example.com/mcp",
            "cwd": "/work/проект 🚀",
            "startup_timeout_sec": 20,
            "tools": {"search": {"approval_mode": "auto", "secret": ["one"]}},
        });
        let (shown, vault) = hidden(&server);
        let text = shown.to_string();
        for secret in [long.as_str(), &prefixed, "short", "tiny", "pw", "zzz", "значение", "org\"", "tkn", "k1", "one"] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
        for open in ["@scope/server@1.2.3", "8080", "DEBUG=1", "X-Name: ok", "MY_VARIABLE", "MY_TOKEN_NAME", "page=2", "example.com", "проект 🚀", "НАЗВАНИЕ", "--verbose", "auto"] {
            assert!(text.contains(open), "{open} not in {text}");
        }
        let back = shown["args"].as_array().unwrap().iter().map(|arg| json!(vault.restore(arg.as_str().unwrap()).unwrap())).collect();
        assert_eq!(Value::Array(back), server["args"]);
        assert_eq!(vault.restore(shown["command"].as_str().unwrap()).unwrap(), server["command"].as_str().unwrap());
        assert_eq!(vault.restore(shown["env"]["НАЗВАНИЕ"].as_str().unwrap()).unwrap(), "значение");
        assert_eq!((&shown["env"]["EMPTY"], has_marks(&shown), has_marks(&server)), (&json!(""), true, false));
    }

    #[test]
    fn keys_inside_longer_texts_are_found() {
        for text in [
            "echo a:b; curl -H 'Authorization: Bearer hunter2' https://example.com",
            "cd /x && API_KEY=hunter2 npx server",
            "{\"port\": 1, \"token\": \"hunter2\"}",
            "--url=https://me:hunter2@example.com/",
            "https://example.com/?page=1&sig=hunter2",
            "postgres://me:hunter2@localhost/db",
        ] {
            let mut vault = Vault::default();
            let shown = scan(text, &mut vault);
            assert!(!shown.contains("hunter2"), "{shown}");
            assert_eq!(vault.restore(&shown).as_deref(), Ok(text));
        }
    }

    #[test]
    fn marks_survive_moving_but_not_changing() {
        let (shown, vault) = hidden(&json!({"args": ["--token", "first", "--secret", "second"]}));
        // The first pair was deleted: the mark still stands for the second value.
        assert_eq!(vault.restore(shown["args"][3].as_str().unwrap()).unwrap(), "second");
        for broken in ["‹hidden 9›", "‹hidden 0›", "‹hidden x›", "‹hidden 1"] {
            assert!(vault.restore(broken).is_err(), "{broken}");
        }
        assert_eq!(vault.restore("новое ‹значение›").unwrap(), "новое ‹значение›");
    }

    #[test]
    fn ordinary_words_are_not_hidden() {
        let mut vault = Vault::default();
        for text in ["npx", "/usr/local/bin/node", "C:\\Program Files\\nodejs\\node.exe", "modelcontextprotocol", "--keyboard", "monkey=1", "", "a:b", "http://localhost:3000/mcp"] {
            assert_eq!(scan(text, &mut vault), text);
        }
        assert!(vault.is_empty());
    }
}
