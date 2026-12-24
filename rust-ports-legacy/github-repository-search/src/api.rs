use super::text;
use reqwest::{Client, Url};
use serde_json::{json, Value};

const PUBLIC_API: &str = "https://api.github.com/";
const MAX_BODY: usize = 3 * 1024 * 1024;

pub struct Api<'a> {
    client: &'a Client,
    pub base: Url,
    token: &'a str,
}

impl<'a> Api<'a> {
    pub fn new(client: &'a Client, prefs: &'a Value) -> Result<Self, String> {
        let raw = text(prefs, "baseUrl").trim();
        let mut base = Url::parse(if raw.is_empty() { PUBLIC_API } else { raw })
            .map_err(|_| "Enter a GitHub Enterprise HTTPS API base URL")?;
        if base.scheme() != "https"
            || base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return Err(
                "GitHub API base must be an HTTPS URL without credentials, query, or fragment"
                    .into(),
            );
        }
        if !base.path().ends_with('/') {
            base.set_path(&format!("{}/", base.path()));
        }
        Ok(Self {
            client,
            base,
            token: text(prefs, "token").trim(),
        })
    }

    pub fn public(&self) -> bool {
        self.base.as_str() == PUBLIC_API
    }

    pub fn website(&self) -> Url {
        if self.public() {
            return Url::parse("https://github.com/").expect("fixed GitHub website");
        }
        let mut site = self.base.clone();
        site.set_path("/");
        site
    }

    pub async fn get(&self, path: &str, params: &[(&str, &str)]) -> Result<Value, String> {
        let mut url = self
            .base
            .join(path)
            .map_err(|_| "Invalid GitHub request path")?;
        #[cfg(feature = "fixture-network")]
        if let Some(origin) = fixture_origin()? {
            url = origin
                .join(url.path())
                .map_err(|_| "Invalid GitHub fixture path")?;
        }
        if !params.is_empty() {
            url.query_pairs_mut().extend_pairs(params.iter().copied());
        }
        let mut request = self
            .client
            .get(url)
            .header("Accept", "application/vnd.github+json");
        if !self.token.is_empty() {
            request = request.bearer_auth(self.token);
        }
        let mut response = request.send().await.map_err(|_| "Could not reach GitHub")?;
        let status = response.status();
        let exhausted = response
            .headers()
            .get("x-ratelimit-remaining")
            .is_some_and(|remaining| remaining == "0");
        if status.as_u16() == 429 || (exhausted && !status.is_success()) {
            return Err("GitHub's request limit has been reached".into());
        }
        match status.as_u16() {
            401 | 403 => {
                return Err(
                    "GitHub denied access. Check your token and repository permissions".into(),
                )
            }
            422 => return Err("GitHub rejected the search filters or repository scope".into()),
            _ if !status.is_success() => {
                return Err(format!("GitHub returned HTTP {}", status.as_u16()))
            }
            _ => {}
        }
        let mut buffer = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Could not read the GitHub response")?
        {
            if buffer.len() + chunk.len() > MAX_BODY {
                return Err("The GitHub response is too large".into());
            }
            buffer.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&buffer).map_err(|_| "GitHub returned invalid JSON".into())
    }

    pub async fn username(&self) -> Result<String, String> {
        if self.token.is_empty() {
            return Err("Set a GitHub token in extension settings before using @me".into());
        }
        let user = self.get("user", &[]).await?;
        let login = text(&user, "login");
        if !owner_name(login) {
            return Err("GitHub did not report a valid account name".into());
        }
        Ok(login.to_owned())
    }
}

#[cfg(feature = "fixture-network")]
pub fn fixture_origin() -> Result<Option<Url>, String> {
    let Ok(value) = std::env::var("TEZBAR_GITHUB_SEARCH_FIXTURE") else {
        return Ok(None);
    };
    let url = Url::parse(&value).map_err(|_| "Invalid GitHub fixture origin")?;
    if url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || url.port().is_none()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("GitHub fixture must use a numeric loopback origin".into());
    }
    Ok(Some(url))
}

fn owner_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

pub fn repo_name(value: &str) -> bool {
    let Some((owner, name)) = value.split_once('/') else {
        return false;
    };
    owner_name(owner)
        && !matches!(name, "" | "." | "..")
        && name.len() <= 100
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

pub fn make_query(search: &str, prefs: &Value, user: &str) -> Result<String, String> {
    let search = search.trim();
    let filters = text(prefs, "additionalFilters").trim();
    if search.len() + filters.len() > 1024 {
        return Err("Search and filters are too long".into());
    }
    let mut parts = vec![search.to_owned()];
    for name in text(prefs, "users")
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        let owner = if name == "@me" { user } else { name };
        if !owner_name(owner) {
            return Err("Enter valid GitHub users or organizations separated by commas".into());
        }
        parts.push(format!("user:{owner}"));
    }
    if prefs["includeForks"] == true && !(search.contains("fork:") || filters.contains("fork:")) {
        parts.push("fork:true".into());
    }
    if !filters.is_empty() {
        parts.push(filters.into());
    }
    Ok(parts.join(" "))
}

pub fn repositories(data: &Value, website: &Url) -> Vec<Value> {
    data["items"].as_array().into_iter().flatten().filter_map(|repo| {
        let name = text(repo, "full_name");
        if !repo_name(name) {
            return None;
        }
        let url = website.join(name).ok()?;
        Some(json!({
            "name":name,"url":url.as_str(),"description":text(repo,"description").chars().take(500).collect::<String>(),
            "language":repo["language"],"stars":repo["stargazers_count"],"hasIssues":repo["has_issues"],
            "hasWiki":repo["has_wiki"],"hasProjects":repo["has_projects"]
        }))
    }).take(30).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_keeps_filters_and_resolves_account_alias() {
        let prefs = json!({"users":"@me, rust-lang","includeForks":true,"additionalFilters":"language:rust"});
        assert_eq!(
            make_query("launcher", &prefs, "fixture-user").unwrap(),
            "launcher user:fixture-user user:rust-lang fork:true language:rust",
        );
        assert!(make_query("launcher", &json!({"users":"example.com"}), "").is_err());
    }

    #[test]
    fn destinations_use_the_configured_origin() {
        let source = json!({"items":[
            {"full_name":"user/repo","html_url":"https://invalid.test"},
            {"full_name":"user/../path"}, {"full_name":"bad;/repo"}
        ]});
        let website = Url::parse("https://github.example.test/").unwrap();
        let rows = repositories(&source, &website);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["url"], "https://github.example.test/user/repo");
    }
}
