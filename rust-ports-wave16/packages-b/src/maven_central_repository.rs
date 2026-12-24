//! Maven Central: search by words or by coordinates, and copy the dependency for a build tool.
use crate::kit::{self, Found, Spec};
use chrono::DateTime;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://search.maven.org/solrsearch/select";
const SITE: &str = "https://central.sonatype.com";
const ROWS: u64 = 20;
const SPEC: Spec = Spec {
    title: "Search Maven Central",
    placeholder: "Search by words, or by coordinates such as g:com.google.inject",
    hint: "Type a library name, or open Advanced Search Options from the actions",
};

const SYNTAX: &str = "# Advanced search options

Type one of these in the search field.

| To find | Type |
| --- | --- |
| Everything of one group | `g:com.google.inject` |
| An artifact in any group | `a:guice` |
| One exact library | `g:com.google.inject AND a:guice` |
| One version | `g:com.google.inject AND a:guice AND v:7.0.0` |
| A packaging type | `a:guice AND p:jar` |
| Files with a classifier | `a:guice AND l:sources` |
| A class by its short name | `c:Injector` |
| A class by its full name | `fc:com.google.inject.Injector` |
| A file by its SHA-1 checksum | `1:` followed by the checksum |

Join conditions with `AND`. Put a value with spaces or dashes in double quotes.
";

fn read(reply: &Value, page: u64) -> Result<Found, String> {
    let answer = &reply["response"];
    let docs = answer["docs"].as_array().ok_or("Maven Central returned an unexpected answer")?;
    let rows = docs
        .iter()
        .filter(|doc| !ui::text(doc, "g").is_empty() && !ui::text(doc, "a").is_empty())
        .map(|doc| {
            // A search for a class or a version lists single versions, in `v`.
            let latest = doc["latestVersion"].as_str().or_else(|| doc["v"].as_str()).unwrap_or_default();
            json!({
                "id": kit::line(doc, "id", 600), "g": kit::line(doc, "g", 300), "a": kit::line(doc, "a", 300),
                "v": ui::clean_line(latest, 100), "p": kit::line(doc, "p", 60),
                "count": doc["versionCount"].as_u64().unwrap_or_default(),
                "time": doc["timestamp"].as_i64().unwrap_or_default(),
            })
        })
        .collect();
    Ok(Found { rows, more: page * ROWS < answer["numFound"].as_u64().unwrap_or_default() })
}

async fn fetch(query: &str, page: u64) -> Result<Found, String> {
    if query.is_empty() {
        return Ok(Found { rows: vec![], more: false });
    }
    let (rows, start) = (ROWS.to_string(), ((page - 1) * ROWS).to_string());
    let url = kit::address(API, &[("q", query), ("rows", &rows), ("start", &start), ("wt", "json")]);
    let reply = web::Request::get(url).timeout(30).send().await?;
    if reply.status == 400 {
        return Err("Maven Central does not understand this search. Check the advanced search options.".into());
    }
    read(&reply.success()?.json()?, page)
}

async fn search(state: &mut Value) {
    let found = fetch(ui::text(state, "query"), 1).await;
    kit::keep(state, found);
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The dependency in the notation of each build tool, in the order of the action list.
fn dependencies(package: &Value) -> [(&'static str, String); 10] {
    let part = |key: &str| ui::text(package, key).to_owned();
    let (g, a, v, p) = (part("g"), part("a"), part("v"), part("p"));
    let (xg, xa, xv) = (xml(&g), xml(&a), xml(&v));
    // Maven takes a jar unless told otherwise, and these packagings all produce one.
    let kind = match p.as_str() {
        "" | "jar" | "bundle" | "maven-plugin" | "maven-archetype" | "eclipse-plugin" => String::new(),
        other => format!("\n  <type>{}</type>", xml(other)),
    };
    [
        ("Apache Maven", format!("<dependency>\n  <groupId>{xg}</groupId>\n  <artifactId>{xa}</artifactId>\n  <version>{xv}</version>{kind}\n</dependency>")),
        ("Gradle Groovy DSL", format!("implementation '{g}:{a}:{v}'")),
        ("Gradle Kotlin DSL", format!("implementation(\"{g}:{a}:{v}\")")),
        ("Scala SBT", format!("libraryDependencies += \"{g}\" % \"{a}\" % \"{v}\"")),
        ("Apache Ivy", format!("<dependency org=\"{xg}\" name=\"{xa}\" rev=\"{xv}\" />")),
        ("Groovy Grape", format!("@Grab(group='{g}', module='{a}', version='{v}')")),
        ("Leiningen", if g == a { format!("[{a} \"{v}\"]") } else { format!("[{g}/{a} \"{v}\"]") }),
        ("Apache Buildr", format!("'{g}:{a}:jar:{v}'")),
        ("Maven Central Badge", format!("[![Maven Central](https://img.shields.io/maven-central/v/{g}/{a}?label=Maven%20Central)]({SITE}/artifact/{g}/{a})")),
        ("PURL", format!("pkg:maven/{g}/{a}@{v}")),
    ]
}

fn draw(state: &mut Value) -> Value {
    let mut view = ui::View::default();
    let query = ui::text(state, "query").to_owned();
    let syntax = view.action("Advanced Search Options", "syntax", Value::Null);
    let target = if query.is_empty() { SITE.to_owned() } else { kit::address(&format!("{SITE}/search"), &[("q", &query)]) };
    let website = view.action("Open Maven Central", "open", target);
    let rows = kit::list(&state["rows"])
        .iter()
        .map(|package| {
            let (g, a, v) = (ui::text(package, "g"), ui::text(package, "a"), ui::text(package, "v"));
            let mut actions = vec![];
            if query != format!("a:{a}") {
                actions.push(view.action("Search Artifact ID", "query", format!("a:{a}")));
            }
            if query != format!("g:{g}") {
                actions.push(view.action("Search Group ID", "query", format!("g:{g}")));
            }
            for (tool, text) in dependencies(package) {
                actions.push(view.action(&format!("Copy for {tool}"), "copy", text));
            }
            kit::open(&mut view, &mut actions, "Open Artifact Page", &format!("{SITE}/artifact/{}/{}", kit::path(g), kit::path(a)));
            let versions = match package["count"].as_u64().unwrap_or_default() {
                0 => String::new(),
                1 => "1 version".into(),
                n => format!("{n} versions"),
            };
            let updated = package["time"].as_i64().filter(|t| *t > 0).and_then(DateTime::from_timestamp_millis);
            let updated = updated.map(kit::local_date).unwrap_or_default();
            kit::row(ui::text(package, "id"), "raycast-Box", &format!("{g}:{a}"), v, &[&versions, &updated], actions)
        })
        .collect();
    let sections = kit::rows_for(state, rows);
    let mut reply = kit::results(view, state, &SPEC, sections, json!({}));
    if let Some(ids) = reply["root"]["props"]["actionIds"].as_array_mut() {
        ids.extend([json!(syntax), json!(website)]);
    }
    reply
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if kit::typing(op, payload, state).await {
        let argument = kit::line(&payload["argumentValues"], "repository", 200);
        if op == kit::RUN && ui::text(state, "query").is_empty() {
            state["query"] = json!(argument);
        }
        search(state).await;
        return Ok(draw(state));
    }
    match op {
        kit::MORE if ui::text(state, "screen") == "list" => {
            let next = kit::next_page(state);
            let found = fetch(ui::text(state, "query"), next).await?;
            kit::append(state, found, "id");
        }
        kit::ACT => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            if let Some(reply) = kit::common(ctx, &verb, &data).await {
                return reply;
            }
            match verb.as_str() {
                "syntax" => {
                    kit::enter(state, "syntax");
                    let view = ui::View::default();
                    return Ok(kit::detail(view, state, "Advanced Search Options", SYNTAX, vec![], vec![]));
                }
                "query" => {
                    state["query"] = data;
                    search(state).await;
                }
                "refresh" if ui::text(state, "screen") == "list" => search(state).await,
                _ => state["screen"] = json!("list"),
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_build_tool_gets_its_notation() {
        let made = dependencies(&json!({"g": "com.google.inject", "a": "guice", "v": "7.0.0", "p": "jar"}));
        let of = |tool: &str| made.iter().find(|(t, _)| *t == tool).unwrap().1.clone();
        assert!(of("Apache Maven").contains("<version>7.0.0</version>\n</dependency>"));
        assert_eq!(of("Gradle Kotlin DSL"), "implementation(\"com.google.inject:guice:7.0.0\")");
        assert_eq!(of("Scala SBT"), "libraryDependencies += \"com.google.inject\" % \"guice\" % \"7.0.0\"");
        assert_eq!(of("PURL"), "pkg:maven/com.google.inject/guice@7.0.0");
        assert!(of("Maven Central Badge").ends_with("(https://central.sonatype.com/artifact/com.google.inject/guice)"));
        let made = dependencies(&json!({"g": "hiccup", "a": "hiccup", "v": "2 & <3>", "p": "pom"}));
        assert!(made[0].1.contains("<version>2 &amp; &lt;3&gt;</version>\n  <type>pom</type>"));
        assert_eq!(made[6].1, "[hiccup \"2 & <3>\"]");
    }

    #[test]
    fn answers_are_checked() {
        assert!(read(&json!({"error": 1}), 1).is_err());
        let docs: Vec<Value> = (0..20).map(|n| json!({"id": format!("g:a{n}"), "g": "g", "a": format!("a{n}")})).collect();
        let reply = json!({"response": {"numFound": 21, "docs": docs}});
        assert!(read(&reply, 1).unwrap().more && !read(&reply, 2).unwrap().more);
        let one = read(&json!({"response": {"numFound": 1, "docs": [{"id": "g:a:1", "g": "g", "a": "a", "v": "1"}, {"id": "x"}]}}), 1).unwrap();
        assert_eq!((one.rows.len(), &one.rows[0]["v"]), (1, &json!("1")));
    }
}
