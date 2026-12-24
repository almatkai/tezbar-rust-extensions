use crate::{array, bounded, entry, filtered, identifier, net, text, title, Catalog, MAX_ROWS};
use reqwest::{Client, Url};
use serde_json::{json, Value};

const HUB: &str = "https://hub.docker.com";
const LIMIT: usize = 2 * 1024 * 1024;

fn name(value: &str) -> bool {
    identifier(value, 128, |b| {
        b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b)
    }) && value
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
}

fn repository(value: &str) -> bool {
    let mut parts = value.split('/');
    parts.by_ref().take(2).all(name) && parts.next().is_none()
}

fn tag(value: &str) -> bool {
    identifier(value, 128, |b| {
        b.is_ascii_alphanumeric() || b"._-".contains(&b)
    }) && value
        .as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

fn url(path: &str) -> Result<Url, String> {
    net::endpoint(HUB, path)
}

fn results(value: &Value) -> Result<std::slice::Iter<'_, Value>, String> {
    value["results"]
        .as_array()
        .map(|r| r[..r.len().min(MAX_ROWS)].iter())
        .ok_or_else(|| "Docker Hub returned an unexpected result list".into())
}

fn image_result(value: &Value, image: bool) -> Option<Value> {
    let slug = text(value, "slug");
    if !repository(slug) {
        return None;
    }
    let title = text(value, "name");
    let title = if title.is_empty() { slug } else { title };
    let desc = text(value, "short_description");
    let kind = if text(value, "source") == "store" || !slug.contains('/') {
        "_"
    } else {
        "r"
    };
    let link = format!("{HUB}/{kind}/{slug}");
    let stars = value["star_count"].as_u64().unwrap_or(0);
    let mut row = entry(
        slug,
        title,
        desc,
        &format!("{slug}\n\n{}\n\n{stars} stars", bounded(desc, 1200)),
        &link,
    );
    if image {
        let path = if slug.contains('/') {
            slug.to_owned()
        } else {
            format!("library/{slug}")
        };
        row["repository"] = json!({"path":path,"display":slug,"private":false});
        row["image"] = json!(slug);
    }
    Some(row)
}

async fn hub_session(client: &Client, state: &mut Value) -> Result<String, String> {
    // A PAT is used only for the authenticated repository command. Token management
    // has its own explicitly supplied account bearer with access to that endpoint.
    if let Some(token) = state["hubSession"].as_str() {
        return Ok(token.to_owned());
    }
    let user = text(&state["preferences"], "username").trim();
    let pat = net::token(text(&state["preferences"], "personalAccessToken"));
    if !name(user) || pat.is_empty() {
        return Err(
            "Set your Docker Hub username and personal access token in extension preferences"
                .into(),
        );
    }
    let request = client
        .post(url("/v2/auth/token")?)
        .json(&json!({"identifier":user,"secret":pat}));
    let reply = net::json(request, 64 * 1024).await?;
    let token = net::token(text(&reply, "access_token"));
    if token.is_empty() {
        return Err("Docker Hub did not issue a session token".into());
    }
    state["hubSession"] = json!(token);
    Ok(token.to_owned())
}

async fn tags(client: &Client, state: &mut Value) -> Catalog {
    let repo = state["tags"].clone();
    let path = text(&repo, "path");
    let display = text(&repo, "display");
    let query = text(state, "query").to_owned();
    let mut request = client
        .get(url(&format!("/v2/repositories/{path}/tags/"))?)
        .query(&[
            ("page_size", "100"),
            ("ordering", "last_updated"),
            ("name", query.as_str()),
        ]);
    if repo["private"] == true {
        request = request.bearer_auth(hub_session(client, state).await?);
    }
    let data = net::json(request, LIMIT).await?;
    let rows = results(&data)?
        .filter_map(|item| {
            let tag = text(item, "name");
            if !self::tag(tag) {
                return None;
            }
            let platforms = array(&item["images"])
                .take(20)
                .map(|i| {
                    format!(
                        "{}/{}",
                        bounded(text(i, "os"), 30),
                        bounded(text(i, "architecture"), 30)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            let updated = bounded(text(item, "last_updated"), 64);
            let image = format!("{display}:{tag}");
            let namespace = if let Some((namespace, _)) = path.split_once('/') {
                namespace
            } else {
                "library"
            };
            let link = if namespace == "library" {
                format!(
                    "{HUB}/_/{}?tab=tags&name={tag}",
                    path.rsplit('/').next().unwrap_or(display)
                )
            } else {
                format!("{HUB}/r/{path}/tags?name={tag}")
            };
            let mut row = entry(
                tag,
                tag,
                &platforms,
                &format!("{image}\n{platforms}\nUpdated: {updated}"),
                &link,
            );
            row["image"] = json!(image);
            Some(row)
        })
        .collect();
    Ok(("Docker Hub Tags", rows))
}

async fn repositories(client: &Client, state: &mut Value) -> Result<Vec<Value>, String> {
    let token = hub_session(client, state).await?;
    let account = text(&state["preferences"], "username").trim();
    let query = text(state, "query");
    let request = client
        .get(url(&format!("/v2/namespaces/{account}/repositories"))?)
        .query(&[
            ("page_size", "100"),
            ("ordering", "last_updated"),
            ("name", query),
        ])
        .bearer_auth(token);
    let data = net::json(request, LIMIT).await?;
    Ok(results(&data)?
        .filter_map(|item| {
            let namespace = text(item, "namespace");
            let name = text(item, "name");
            if !self::name(namespace) || !self::name(name) || namespace != account {
                return None;
            }
            let slug = format!("{namespace}/{name}");
            let link = format!("{HUB}/repository/docker/{slug}");
            let summary = text(item, "description");
            let updated = bounded(text(item, "last_updated"), 64);
            let body = format!("{slug}\n\n{}\nUpdated: {updated}", bounded(summary, 1200));
            let mut row = entry(&slug, name, summary, &body, &link);
            row["repository"] = json!({"path":slug,"display":slug,"private":true});
            row["image"] = json!(slug);
            Some(row)
        })
        .collect())
}

async fn extensions(client: &Client, state: &mut Value) -> Result<Vec<Value>, String> {
    if !state["catalog"].is_array() {
        let endpoint = url("/v2/extensions/marketplace.json")?;
        let catalog = net::json(client.get(endpoint), LIMIT).await?;
        let list = catalog["extensions"]
            .as_array()
            .ok_or("Docker Hub returned an unexpected extension list")?;
        let rows: Vec<_> = list
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| s.contains('/') && repository(s))
            .take(1000)
            .map(|s| {
                entry(
                    s,
                    s,
                    "Docker Desktop extension",
                    s,
                    &format!("{HUB}/extensions/{s}"),
                )
            })
            .collect();
        state["catalog"] = json!(rows);
    }
    Ok(filtered(&state["catalog"], text(state, "query")))
}

pub async fn enrich_extension(client: &Client, row: &mut Value) {
    let id = text(row, "id");
    if !id.contains('/') || !repository(id) {
        return;
    }
    let Ok(endpoint) = url(&format!(
        "/v2/extensions/{}/metadata.json",
        id.replace('/', "_")
    )) else {
        return;
    };
    if let Ok(metadata) = net::json(client.get(endpoint), 256 * 1024).await {
        let info = &metadata["LatestVersion"];
        let labels = &info["Labels"];
        let title = text(labels, "org.opencontainers.image.title");
        let summary = text(labels, "org.opencontainers.image.description");
        if !title.is_empty() || !summary.is_empty() {
            row["body"] = json!(format!(
                "{}\n\n{}",
                bounded(title, 200),
                bounded(summary, 4000)
            ));
        }
    }
}

async fn access_tokens(client: &Client, state: &Value) -> Result<Vec<Value>, String> {
    let token = net::token(text(&state["preferences"], "accountBearerToken"));
    if token.is_empty() {
        return Err("Set a Docker Hub account bearer in extension preferences to list tokens, or manage them in Docker Hub".into());
    }
    let request = client
        .get(url("/v2/access-tokens")?)
        .query(&[("page_size", "100")])
        .bearer_auth(token);
    let data = net::json(request, LIMIT).await?;
    let rows: Vec<_> = results(&data)?
        .filter_map(|item| {
            let id = text(item, "uuid");
            if !identifier(id, 64, |b| b.is_ascii_hexdigit() || b == b'-') {
                return None;
            }
            let label = text(item, "token_label");
            let active = if item["is_active"] == true {
                "Active"
            } else {
                "Inactive"
            };
            let scopes = array(&item["scopes"])
                .take(16)
                .filter_map(Value::as_str)
                .map(|s| bounded(s, 80))
                .collect::<Vec<_>>()
                .join(", ");
            let last_used = bounded(text(item, "last_used"), 64);
            let body = format!("{active}\nScopes: {scopes}\nLast used: {last_used}");
            Some(entry(
                id,
                label,
                active,
                &body,
                "https://app.docker.com/settings/personal-access-tokens",
            ))
        })
        .collect();
    Ok(filtered(&json!(rows), text(state, "query")))
}

pub async fn load(client: &Client, command: &str, state: &mut Value) -> Catalog {
    if state["tags"].is_object() {
        return tags(client, state).await;
    }
    let query = text(state, "query");
    let rows = match command {
        "search-image" | "search-plugin" => {
            let image = command == "search-image";
            let kind = if image { "image" } else { "plugin" };
            let request = client.get(url("/api/search/v3/catalog/search")?).query(&[
                ("query", query),
                ("type", kind),
                ("size", "100"),
            ]);
            let response = net::json(request, LIMIT).await?;
            results(&response)?
                .filter_map(|item| image_result(item, image))
                .collect()
        }
        "search-extension" => extensions(client, state).await?,
        "search-repository" => repositories(client, state).await?,
        _ => access_tokens(client, state).await?,
    };
    Ok((title(command), rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_all_pull_components() {
        for bad in [
            "-latest",
            "foo;echo",
            "namespace/repo/extra",
            "../repo",
            "foo:another",
            "foo//bar",
        ] {
            assert!(!repository(bad), "{bad}");
        }
        assert!(repository("library/ubuntu"));
        assert!(tag("3.21-alpine"));
        assert!(!tag("-flag"));
        assert!(!tag("foo\nbar"));
    }
}
