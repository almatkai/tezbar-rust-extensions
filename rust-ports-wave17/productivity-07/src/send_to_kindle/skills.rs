//! Skills: per website, what to cut out of its articles and where its cover pictures are.
use crate::kit::array;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tezbar_extension_sdk::{read_store, ExtensionContext};
use url::{Host, Url};

pub const STORE: &str = "skills";
const LONGEST: usize = 5000;

/// Endings that belong to a country's registry, so the site's own name is one part further left.
const LONG_ENDINGS: [&str; 24] = [
    "co.uk", "org.uk", "gov.uk", "ac.uk", "me.uk", "co.jp", "ne.jp", "or.jp", "ac.jp", "com.au", "net.au", "org.au", "co.nz", "com.br", "com.mx", "com.ar", "com.tr", "com.ua", "com.cn", "com.hk",
    "com.tw", "co.in", "co.kr", "co.za",
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Skill {
    pub id: String,
    pub domain: String,
    pub selector: String,
    pub cover_selector: String,
    pub updated_at: String,
}

fn normal(domain: &str) -> String {
    let domain = domain.trim().trim_end_matches('.').to_lowercase();
    domain.strip_prefix("www.").unwrap_or(&domain).to_owned()
}

pub fn domain_of(url: &Url) -> String {
    normal(url.host_str().unwrap_or_default())
}

/// `example.com` for `news.example.com`.
pub fn site_of(url: &Url) -> String {
    let domain = domain_of(url);
    if !matches!(url.host(), Some(Host::Domain(_))) {
        return domain;
    }
    let parts: Vec<&str> = domain.split('.').collect();
    let last = |count: usize| parts.get(parts.len().saturating_sub(count)..).unwrap_or_default().join(".");
    last(if LONG_ENDINGS.contains(&last(2).as_str()) { 3 } else { 2 })
}

/// The domain in what the user typed, which may be a whole address.
pub fn typed_domain(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let full = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    let url = Url::parse(&full).ok()?;
    let domain = domain_of(&url);
    let fits = !domain.is_empty() && !raw.contains(char::is_whitespace) && (domain.contains('.') || domain == "localhost" || domain.starts_with('['));
    fits.then_some(domain)
}

/// Splits a list at line breaks and commas, but not at those inside brackets or after a backslash.
pub fn split(css: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let (mut depth, mut escaped) = (0_usize, false);
    for c in css.chars() {
        let ends = !escaped && depth == 0 && matches!(c, ',' | '\n');
        match c {
            '(' | '[' if !escaped => depth += 1,
            ')' | ']' if !escaped => depth = depth.saturating_sub(1),
            _ => {}
        }
        escaped = !escaped && c == '\\';
        match parts.last_mut() {
            Some(part) if !ends => part.push(c),
            _ => parts.push(String::new()),
        }
    }
    let mut found: Vec<String> = vec![];
    for part in parts.iter().map(|part| part.trim().to_owned()) {
        if !part.is_empty() && !found.contains(&part) {
            found.push(part);
        }
    }
    found
}

fn merged(old: &str, new: &str) -> String {
    split(&format!("{old}\n{new}")).join(", ")
}

fn new_id() -> String {
    let mut bytes = [0_u8; 8];
    // Without randomness the time still tells two skills apart.
    let _ = getrandom::fill(&mut bytes);
    let tail: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{}-{tail}", chrono::Utc::now().timestamp_micros())
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// A skill from outside: it needs a domain and something to do.
fn checked(raw: &Value) -> Option<Skill> {
    let field = |name: &str| raw[name].as_str().map(str::trim).filter(|value| value.len() <= LONGEST);
    let skill = Skill {
        id: field("id").map(str::to_owned).filter(|id| !id.is_empty()).unwrap_or_else(new_id),
        domain: typed_domain(field("domain")?)?,
        selector: field("selector").unwrap_or_default().into(),
        cover_selector: field("coverSelector").unwrap_or_default().into(),
        updated_at: field("updatedAt").map_or_else(now, str::to_owned),
    };
    (!skill.selector.is_empty() || !skill.cover_selector.is_empty()).then_some(skill)
}

pub fn list(store: &Value) -> Vec<Skill> {
    let mut skills: Vec<Skill> = array(&store["skills"]).iter().filter_map(checked).collect();
    skills.sort_by(|a, b| a.domain.cmp(&b.domain));
    skills
}

pub fn write(store: &mut Value, skills: &[Skill]) {
    *store = json!({"skills": skills});
}

pub async fn all(ctx: &ExtensionContext) -> Result<Vec<Skill>, String> {
    Ok(list(&read_store(ctx, STORE).await?))
}

/// The skills for a domain, including those of the domains above it.
pub fn matching(skills: &[Skill], domain: &str) -> Vec<Skill> {
    skills.iter().filter(|skill| skill.domain == domain || domain.ends_with(&format!(".{}", skill.domain))).cloned().collect()
}

/// Adds to the skill of the domain, or makes one. Returns whether it is new.
pub fn add(skills: &mut Vec<Skill>, domain: &str, selector: &str, cover: &str) -> bool {
    if let Some(skill) = skills.iter_mut().find(|skill| skill.domain == domain) {
        skill.selector = merged(&skill.selector, selector);
        skill.cover_selector = merged(&skill.cover_selector, cover);
        skill.updated_at = now();
        return false;
    }
    skills.push(Skill { id: new_id(), domain: domain.into(), selector: selector.trim().into(), cover_selector: cover.trim().into(), updated_at: now() });
    true
}

/// Changes a skill. When its new domain already has one, that one is replaced.
pub fn update(skills: &mut Vec<Skill>, id: &str, domain: &str, selector: &str, cover: &str) -> Result<(), String> {
    if !skills.iter().any(|skill| skill.id == id) {
        return Err("This skill does not exist any more".into());
    }
    skills.retain(|skill| skill.id == id || skill.domain != domain);
    if let Some(skill) = skills.iter_mut().find(|skill| skill.id == id) {
        *skill = Skill { id: id.into(), domain: domain.into(), selector: selector.trim().into(), cover_selector: cover.trim().into(), updated_at: now() };
    }
    Ok(())
}

/// Forgets the cover part, the filter part or all of a domain's skill.
pub fn reset(skills: &mut Vec<Skill>, domain: &str, part: &str) {
    for skill in skills.iter_mut().filter(|skill| skill.domain == domain) {
        if part != "filter" {
            skill.cover_selector.clear();
        }
        if part != "cover" {
            skill.selector.clear();
        }
    }
    skills.retain(|skill| !skill.selector.is_empty() || !skill.cover_selector.is_empty());
}

fn plain(skill: &Skill) -> Value {
    json!({"domain": skill.domain, "selector": skill.selector, "coverSelector": skill.cover_selector})
}

/// The file format of the original, so files can be exchanged with it.
pub fn export(skills: &[Skill], single: bool) -> Value {
    let head = |format: &str| json!({"format": format, "version": 1, "exportedAt": now()});
    if let (true, [skill]) = (single, skills) {
        let mut file = head("send-to-kindle-skill");
        file["filter"] = plain(skill);
        return file;
    }
    let mut file = head("send-to-kindle-skills");
    file["filters"] = skills.iter().map(plain).collect();
    file
}

/// Skills from a file with one or with many. A file with a wrong entry is refused as a whole.
pub fn import(bytes: &[u8]) -> Result<Vec<Skill>, String> {
    let file: Value = serde_json::from_slice(bytes).map_err(|_| "This is not a JSON file")?;
    let raw: Vec<&Value> = match (&file["filters"], &file["filter"], &file) {
        (Value::Array(many), _, _) | (_, _, Value::Array(many)) => many.iter().collect(),
        (_, one @ Value::Object(_), _) | (_, _, one) => vec![one],
    };
    let skills: Vec<Skill> = raw.iter().filter_map(|one| checked(one)).collect();
    if skills.is_empty() || skills.len() != raw.len() || skills.len() > 1000 {
        return Err("Every skill in the file needs a domain and at least one CSS field".into());
    }
    Ok(skills)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains() {
        let url = |raw: &str| Url::parse(raw).unwrap();
        for (raw, domain, site) in [
            ("https://www.News.Example.com/a", "news.example.com", "example.com"),
            ("https://a.b.co.uk/", "a.b.co.uk", "b.co.uk"),
            ("http://192.0.2.7:8080/", "192.0.2.7", "192.0.2.7"),
            ("http://localhost/", "localhost", "localhost"),
            ("https://co.uk/", "co.uk", "co.uk"),
        ] {
            assert_eq!((domain_of(&url(raw)).as_str(), site_of(&url(raw)).as_str()), (domain, site), "{raw}");
        }
        assert_eq!(typed_domain(" https://www.example.com/x?y ").as_deref(), Some("example.com"));
        assert_eq!(typed_domain("example.com/path").as_deref(), Some("example.com"));
        for bad in ["", "exa mple.com", "word", "://", "https://"] {
            assert!(typed_domain(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn lists_are_split_between_selectors_only() {
        assert_eq!(split(".a, .b\n.c,, .a"), [".a", ".b", ".c"]);
        assert_eq!(split(":is(p, a) b, [x=\"1,2\"], .w\\,x"), [":is(p, a) b", "[x=\"1,2\"]", ".w\\,x"]);
        assert!(split(" , \n").is_empty());
    }

    #[test]
    fn one_skill_per_domain() {
        let mut skills = vec![];
        assert!(add(&mut skills, "a.example", ".ad", ""));
        assert!(!add(&mut skills, "a.example", ".ad, .x", ".hero"));
        assert!(add(&mut skills, "b.example", "", ".hero"));
        assert_eq!((skills.len(), skills[0].selector.as_str(), skills[0].cover_selector.as_str()), (2, ".ad, .x", ".hero"));
        assert_eq!((matching(&skills, "www2.a.example").len(), matching(&skills, "xa.example").len()), (1, 0));
        let id = skills[0].id.clone();
        update(&mut skills, &id, "b.example", ".y", "").unwrap();
        assert_eq!((skills.len(), skills[0].domain.as_str()), (1, "b.example"));
        assert!(update(&mut skills, "gone", "b.example", ".y", "").is_err());
        add(&mut skills, "b.example", "", ".hero");
        reset(&mut skills, "b.example", "cover");
        assert_eq!((skills[0].selector.as_str(), skills[0].cover_selector.as_str()), (".y", ""));
        reset(&mut skills, "b.example", "filter");
        assert!(skills.is_empty());
    }

    #[test]
    fn files_come_back() {
        let mut skills = vec![];
        add(&mut skills, "a.example", ".ad", "");
        add(&mut skills, "пример.рф", "", ".hero");
        let one = export(&skills[..1], true);
        assert_eq!((one["format"].as_str(), one["version"].as_u64()), (Some("send-to-kindle-skill"), Some(1)));
        assert_eq!(import(one.to_string().as_bytes()).unwrap()[0].selector, ".ad");
        assert_eq!(import(export(&skills, false).to_string().as_bytes()).unwrap().len(), 2);
        for bad in ["", "[]", "{}", "3", r#"{"filters":[{"domain":"a.example","selector":".x"},{"domain":"b.example"}]}"#, r#"{"filter":{"selector":".x"}}"#] {
            assert!(import(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
