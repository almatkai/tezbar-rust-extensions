//! What the extension asks GitHub, with the token of the user, and the few fields it keeps.
use crate::kit::{self, array, text, Fault};
use serde_json::{json, Value};
use tezbar_port_kit::{ui, web};

const TOKENS: (&str, &str) = ("Create a GitHub Token", "https://github.com/settings/tokens/new?scopes=repo,read:org&description=Tezbar%20Gitpod");

const REPOSITORIES: &str = r#"query($query: String!, $count: Int!, $viewer: Boolean!) {
  viewer @include(if: $viewer) { login organizations(first: 50) { nodes { login } } }
  search(query: $query, first: $count, type: REPOSITORY) { nodes { ... on Repository {
    id nameWithOwner name owner { login avatarUrl(size: 64) } stargazerCount
    defaultBranchRef { name } latestRelease { tagName }
    issues(states: OPEN) { totalCount } pullRequests(states: OPEN) { totalCount }
    settings: object(expression: "HEAD:.gitpod.yml") { ... on Blob { byteSize } }
  } } }
}"#;

const CONTEXTS: &str = r#"query($pulls: String!, $issues: String!, $owner: String!, $name: String!, $main: String!, $branch: String!,
  $count: Int!, $withPulls: Boolean!, $withIssues: Boolean!, $withBranches: Boolean!) {
  pulls: search(query: $pulls, type: ISSUE, first: $count) @include(if: $withPulls) { nodes { ... on PullRequest {
    id title permalink merged number isDraft body closed updatedAt reviewDecision
    repository { nameWithOwner } author { login } comments(first: 0) { totalCount }
    reviewThreads(first: 100) { nodes { comments(first: 0) { totalCount } } }
    reviews(first: 100) { nodes { bodyText } }
    commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
  } } }
  issues: search(query: $issues, type: ISSUE, first: $count) @include(if: $withIssues) { nodes { ... on Issue {
    id title url number body stateReason updatedAt
    repository { nameWithOwner } author { login } comments(first: 0) { totalCount }
  } } }
  branches: repository(owner: $owner, name: $name) @include(if: $withBranches) {
    refs(refPrefix: "refs/heads/", query: $branch, first: $count) { nodes {
      name compare(headRef: $main) { aheadBy behindBy status }
    } }
  }
}"#;

pub struct GitHub<'a> {
    token: &'a str,
}

/// What to look for inside one repository.
#[derive(Debug, PartialEq)]
pub struct Search {
    pub branches: bool,
    pub pulls: bool,
    pub issues: bool,
    /// Only what belongs to the user.
    pub mine: bool,
    pub words: String,
}

impl Search {
    /// `/b`, `/p`, `/i` and `/me` choose what to look for; the rest are the words.
    pub fn parse(typed: &str) -> Self {
        let (mut chosen, mut words, mut mine) = (vec![], vec![], false);
        for part in typed.split_whitespace() {
            match part.to_lowercase().as_str() {
                "/me" => mine = true,
                "/b" | "/p" | "/i" => chosen.push(part.to_lowercase()),
                _ => words.push(part),
            }
        }
        let has = |option: &str| chosen.is_empty() || chosen.iter().any(|one| one == option);
        Self { branches: has("/b"), pulls: has("/p"), issues: has("/i"), mine, words: words.join(" ") }
    }

    /// The fewer kinds are wanted, the more of each fit.
    fn count(&self) -> u8 {
        match u8::from(self.branches) + u8::from(self.pulls) + u8::from(self.issues) {
            1 => 10,
            2 => 3,
            _ => 2,
        }
    }
}

/// `owner/name`, when it is one.
pub fn full_name(name: &str) -> Option<(&str, &str)> {
    let good = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) && !matches!(part, "." | "..");
    name.split_once('/').filter(|(owner, name)| name.len() + owner.len() < 200 && good(owner) && good(name))
}

/// An address on GitHub, whose parts may hold any character.
pub fn address<'a>(repository: &'a str, rest: impl Iterator<Item = &'a str>) -> Option<String> {
    let (owner, name) = full_name(repository)?;
    let mut url = url::Url::parse("https://github.com").ok()?;
    url.path_segments_mut().ok()?.clear().extend([owner, name]).extend(rest);
    Some(url.into())
}

fn on_github(url: &str) -> Option<String> {
    web::safe_link(url).filter(|url| url.starts_with("https://github.com/"))
}

fn count(value: &Value) -> u64 {
    value["totalCount"].as_u64().unwrap_or(0)
}

fn line(value: &Value, key: &str) -> String {
    ui::clean_line(text(value, key), 400)
}

fn repository(node: &Value) -> Option<Value> {
    let full = text(node, "nameWithOwner");
    let (owner, name) = full_name(full)?;
    Some(json!({
        "id": line(node, "id"), "full": full, "name": name, "owner": owner,
        "avatar": web::safe_link(text(&node["owner"], "avatarUrl")).unwrap_or_default(),
        "main": line(&node["defaultBranchRef"], "name"), "stars": node["stargazerCount"].as_u64().unwrap_or(0),
        "release": line(&node["latestRelease"], "tagName"), "issues": count(&node["issues"]), "pulls": count(&node["pullRequests"]),
        "gitpod": node["settings"].is_object(),
    }))
}

fn item(node: &Value, url: &str) -> Option<Value> {
    let repository = text(&node["repository"], "nameWithOwner");
    full_name(repository)?;
    Some(json!({
        "id": line(node, "id"), "title": line(node, "title"), "url": on_github(url)?, "number": node["number"].as_u64()?,
        "body": ui::bounded(text(node, "body"), 10_000), "repo": repository, "updated": line(node, "updatedAt"),
        "author": line(&node["author"], "login"), "comments": count(&node["comments"]),
    }))
}

fn pull(node: &Value) -> Option<Value> {
    let mut pull = item(node, text(node, "permalink"))?;
    let threads: u64 = array(&node["reviewThreads"]["nodes"]).iter().map(|thread| count(&thread["comments"])).fold(0, u64::saturating_add);
    let reviews = array(&node["reviews"]["nodes"]).iter().filter(|review| !text(review, "bodyText").is_empty()).count();
    pull["comments"] = json!(count(&node["comments"]).saturating_add(threads).saturating_add(reviews.try_into().unwrap_or(0)));
    pull["state"] = json!(match () {
        () if node["merged"] == true => "Merged",
        () if node["closed"] == true => "Closed",
        () if node["isDraft"] == true => "Draft",
        () => "Open",
    });
    pull["checks"] = json!(match text(&node["commits"]["nodes"][0]["commit"]["statusCheckRollup"], "state") {
        "SUCCESS" => "Checks passed",
        "ERROR" | "FAILURE" => "Checks failed",
        "PENDING" => "Checks pending",
        _ => "",
    });
    pull["review"] = json!(match text(node, "reviewDecision") {
        "REVIEW_REQUIRED" => "Review requested",
        "CHANGES_REQUESTED" => "Changes requested",
        "APPROVED" => "Approved",
        _ => "",
    });
    Some(pull)
}

fn issue(node: &Value) -> Option<Value> {
    let mut issue = item(node, text(node, "url"))?;
    issue["state"] = json!(match text(node, "stateReason") {
        "NOT_PLANNED" => "Not planned",
        "COMPLETED" => "Completed",
        _ => "Open",
    });
    Some(issue)
}

/// GitHub compares the main branch with this one, so its numbers are swapped here.
fn branch(node: &Value, repository: &str) -> Option<Value> {
    let name = ui::bounded(text(node, "name"), 400);
    let compared = node["compare"].is_object();
    (!name.is_empty()).then(|| {
        json!({
            "name": name, "repo": repository, "compared": compared,
            "behind": node["compare"]["aheadBy"].as_u64().unwrap_or(0), "ahead": node["compare"]["behindBy"].as_u64().unwrap_or(0),
        })
    })
}

impl<'a> GitHub<'a> {
    pub fn new(prefs: &'a Value) -> Result<Self, Fault> {
        let token = text(prefs, "githubToken").trim();
        if token.is_empty() {
            let about = "Create a personal access token on GitHub with the scopes “repo” and “read:org”, then paste it into the settings of this extension.";
            return Err(Fault::setup("GitHub Token Needed", about, TOKENS));
        }
        Ok(Self { token })
    }

    async fn ask(&self, query: &str, variables: Value) -> Result<Value, Fault> {
        let body = json!({"query": query, "variables": variables});
        let request = || web::Request::post("https://api.github.com/graphql", body.clone()).bearer(self.token);
        let reply = kit::read(request).await.map_err(|error| Fault::titled("GitHub Is Not Reachable", error))?;
        let limits = || Fault::titled("Too Many Requests", "GitHub limits how often it can be asked. Wait a few minutes, then try again.");
        match reply.status {
            401 => return Err(Fault::setup("GitHub Token Not Accepted", "GitHub refused the token. It may be wrong, expired or revoked. Create a new one and paste it into the settings.", TOKENS)),
            403 if reply.header("retry-after").is_some() || reply.header("x-ratelimit-remaining") == Some("0") => return Err(limits()),
            _ => {}
        }
        judged(kit::judge(reply, "GitHub")?, limits)
    }

    /// The repositories that fit, and on request who the token belongs to.
    pub async fn repositories(&self, words: &str, viewer: bool) -> Result<(Vec<Value>, Value), Fault> {
        let data = self.ask(REPOSITORIES, json!({"query": words, "count": 10, "viewer": viewer})).await?;
        let organizations: Vec<&str> = array(&data["viewer"]["organizations"]["nodes"]).iter().map(|one| text(one, "login")).filter(|login| !login.is_empty()).collect();
        let who = json!({"login": text(&data["viewer"], "login"), "organizations": organizations});
        Ok((array(&data["search"]["nodes"]).iter().filter_map(repository).collect(), who))
    }

    /// Branches, pull requests and issues of a repository. `me` is the login of the user.
    pub async fn contexts(&self, repo: &Value, me: &str, search: &Search) -> Result<Value, Fault> {
        let (full, name) = (text(repo, "full"), text(repo, "name"));
        let owner = if search.mine && !me.is_empty() { me } else { text(repo, "owner") };
        let wanted = |kind: &str| ui::clean_line(&format!("is:{kind} repo:{full} {} archived:false {}", if search.mine { "author:@me" } else { "" }, search.words), 1000);
        let main = Some(text(repo, "main")).filter(|main| !main.is_empty()).unwrap_or("main");
        let variables = json!({
            "pulls": wanted("pr"), "issues": wanted("issue"), "owner": owner, "name": name, "main": main, "branch": search.words,
            "count": search.count(), "withPulls": search.pulls, "withIssues": search.issues, "withBranches": search.branches,
        });
        let data = self.ask(CONTEXTS, variables).await?;
        let mut found = json!({});
        if search.branches {
            let home = format!("{owner}/{name}");
            found["branches"] = array(&data["branches"]["refs"]["nodes"]).iter().filter_map(|node| branch(node, &home)).collect();
        }
        if search.pulls {
            found["pulls"] = array(&data["pulls"]["nodes"]).iter().filter_map(pull).filter(|pull| pull["state"] != "Closed" && pull["state"] != "Merged").collect();
        }
        if search.issues {
            found["issues"] = array(&data["issues"]["nodes"]).iter().filter_map(issue).collect();
        }
        Ok(found)
    }
}

/// GitHub reports failures inside a good answer, sometimes only for a part of it.
fn judged(body: Value, limits: impl Fn() -> Fault) -> Result<Value, Fault> {
    let data = &body["data"];
    for error in array(&body["errors"]) {
        let part = error["path"][0].as_str().map(|name| &data[name]);
        match text(error, "type") {
            "RATE_LIMITED" => return Err(limits()),
            "INSUFFICIENT_SCOPES" => return Err(Fault::setup("GitHub Token Lacks a Permission", "The token needs the scopes “repo” and “read:org”. Create a new one and paste it into the settings.", TOKENS)),
            // A fork that does not exist has no branches; everything else was still found.
            "NOT_FOUND" if data.is_object() => {}
            _ if part.is_none_or(Value::is_null) => {
                let message = ui::clean_line(text(error, "message"), 300);
                return Err(Fault::titled("GitHub Could Not Answer", if message.is_empty() { "It gave no reason. Try again later.".into() } else { message }));
            }
            _ => {}
        }
    }
    if !data.is_object() {
        return Err(Fault::titled("Unreadable Answer", "GitHub sent an answer without data. Try again later."));
    }
    Ok(data.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_choose_what_to_look_for() {
        let all = Search::parse("");
        assert_eq!((all.branches, all.pulls, all.issues, all.mine, all.count()), (true, true, true, false, 2));
        let some = Search::parse("  /P Привет /me /i  мир ");
        assert_eq!(some, Search { branches: false, pulls: true, issues: true, mine: true, words: "Привет мир".into() });
        assert_eq!((some.count(), Search::parse("/b /x").count(), Search::parse("/b /x").words), (3, 10, "/x".into()));
    }

    #[test]
    fn only_addresses_on_github_are_used() {
        assert_eq!(full_name("a/b.c-d_e"), Some(("a", "b.c-d_e")));
        for bad in ["a", "a/", "/b", "a/b/c", "a/b?x", "a/..", "é/b"] {
            assert_eq!(full_name(bad), None, "{bad}");
        }
        assert_eq!(address("a/b", "tree/fix/#1 да".split('/')).unwrap(), "https://github.com/a/b/tree/fix/%231%20%D0%B4%D0%B0");
        assert_eq!(on_github("https://github.com.evil.example/a"), None);
        assert!(pull(&json!({"permalink": "javascript:1", "repository": {"nameWithOwner": "a/b"}, "number": 1})).is_none());
    }

    #[test]
    fn a_pull_request_counts_all_comments() {
        let node = json!({
            "id": "p", "permalink": "https://github.com/a/b/pull/3", "number": 3, "title": "T\nx", "isDraft": true, "repository": {"nameWithOwner": "a/b"},
            "comments": {"totalCount": 2}, "reviewThreads": {"nodes": [{"comments": {"totalCount": 3}}, null]}, "reviews": {"nodes": [{"bodyText": ""}, {"bodyText": "ok"}]},
            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "FAILURE"}}}]}, "reviewDecision": "APPROVED",
        });
        let found = pull(&node).unwrap();
        assert_eq!((&found["comments"], &found["state"], &found["checks"], &found["review"], &found["title"]), (&json!(6), &json!("Draft"), &json!("Checks failed"), &json!("Approved"), &json!("T x")));
        assert_eq!(branch(&json!({"name": "x", "compare": {"aheadBy": 4, "behindBy": 1}}), "a/b").unwrap()["behind"], 4);
        assert!(repository(&json!({})).is_none() && issue(&json!([1])).is_none());
    }

    #[test]
    fn failures_inside_an_answer_are_found() {
        let limits = || Fault::titled("Limits", "");
        let judge = |body: Value| judged(body, limits).map_err(|fault| fault.title);
        assert!(judge(json!({"data": {"branches": null, "pulls": {}}, "errors": [{"type": "NOT_FOUND", "path": ["branches"]}]})).is_ok());
        assert!(judge(json!({"data": {"search": {"nodes": []}}, "errors": [{"type": "FORBIDDEN", "path": ["search", "nodes", 1]}]})).is_ok());
        assert_eq!(judge(json!({"data": null, "errors": [{"type": "RATE_LIMITED"}]})), Err("Limits".into()));
        assert_eq!(judge(json!({"data": {"viewer": null}, "errors": [{"type": "INSUFFICIENT_SCOPES"}]})), Err("GitHub Token Lacks a Permission".into()));
        assert_eq!(judge(json!({"data": {"search": null}, "errors": [{"message": "no", "path": ["search"]}]})), Err("GitHub Could Not Answer".into()));
        assert_eq!(judge(json!([])), Err("Unreadable Answer".into()));
    }
}
