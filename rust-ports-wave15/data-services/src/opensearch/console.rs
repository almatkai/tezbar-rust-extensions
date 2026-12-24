//! Requests as people write them, and what is known about them before they are sent.
use super::wire::Connection;
use crate::kit::show;
use serde_json::Value;
use std::collections::BTreeMap;

pub const METHODS: [&str; 5] = ["GET", "POST", "PUT", "DELETE", "HEAD"];

#[derive(Debug, PartialEq, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub body: String,
}

/// Endpoints that take one JSON document per line.
fn many_lines(path: &str) -> bool {
    let path = path.split('?').next().unwrap_or_default().trim_end_matches('/');
    path.ends_with("/_bulk") || path.ends_with("/_msearch") || path.ends_with("/_msearch/template")
}

impl Request {
    pub fn new(method: &str, path: &str, body: &str) -> Result<Self, String> {
        let method = method.trim().to_uppercase();
        if !METHODS.contains(&method.as_str()) {
            return Err(format!("Start with one of {}", METHODS.join(", ")));
        }
        let path = path.trim();
        if path.is_empty() || path.contains(char::is_whitespace) {
            return Err("Enter a path without spaces, such as /_cluster/health".into());
        }
        let path = format!("/{}", path.trim_start_matches('/'));
        let mut body = body.trim().to_owned();
        if many_lines(&path) && !body.is_empty() {
            for (i, line) in body.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
                serde_json::from_str::<Value>(line).map_err(|_| format!("Line {} of the body is not JSON", i + 1))?;
            }
            body.push('\n');
        } else if !body.is_empty() {
            match serde_json::from_str::<Value>(&body) {
                Err(error) => return Err(format!("The body is not JSON (line {}, column {})", error.line(), error.column())),
                Ok(Value::Object(fields)) if fields.is_empty() => body.clear(),
                Ok(_) => {}
            }
        }
        Ok(Self { method, path, body })
    }

    /// Dev Tools syntax: `METHOD path`, then the body. Lines with # or // are comments.
    pub fn parse(source: &str) -> Result<Self, String> {
        let comment = |line: &str| line.trim().is_empty() || line.trim_start().starts_with('#') || line.trim_start().starts_with("//");
        let mut lines = source.lines().skip_while(|l| comment(l));
        let first = lines.next().ok_or("Enter a request, such as GET /_cluster/health")?.trim();
        let (method, path) = first.split_once(char::is_whitespace).ok_or("The first line must be a method and a path")?;
        let body: Vec<&str> = lines.filter(|l| !comment(l)).collect();
        Self::new(method, path, &body.join("\n"))
    }

    pub fn body(&self) -> Option<(&str, &str)> {
        let kind = if many_lines(&self.path) { "application/x-ndjson" } else { "application/json" };
        (!self.body.is_empty()).then_some((self.body.as_str(), kind))
    }

    /// Whether the cluster may be different afterwards.
    pub fn changes(&self) -> bool {
        let path = self.path.split('?').next().unwrap_or_default().trim_end_matches('/');
        let reads = [
            "/_search", "/_msearch", "/_count", "/_mget", "/_explain", "/_validate/query", "/_analyze", "/_field_caps", "/_termvectors",
            "/_mtermvectors", "/_rank_eval", "/_search/template", "/_msearch/template", "/_render/template", "/_search/scroll", "/_search_shards",
        ];
        match self.method.as_str() {
            "GET" | "HEAD" => false,
            // `/index/_explain/id` names a document at its end.
            "POST" => !reads.iter().any(|r| path.ends_with(r)) && !path.contains("/_explain/"),
            _ => true,
        }
    }

    pub fn title(&self) -> String {
        format!("{} {}", self.method, self.path)
    }

    pub fn dev_tools(&self) -> String {
        if self.body.is_empty() { self.title() } else { format!("{}\n{}", self.title(), pretty(self.body.trim_end())) }
    }

    /// The password stays out: curl asks for it, or takes the keys from the usual variables.
    pub fn curl(&self, connection: &Connection) -> String {
        let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
        let mut parts = vec![format!("curl -X {} {}", self.method, quote(&format!("{}{}", connection.get("url").trim().trim_end_matches('/'), self.path)))];
        if connection.0["ignoreCerts"] == true {
            parts.push("-k".into());
        }
        if connection.get("auth") == "sigv4" {
            let service = if connection.get("awsService") == "aoss" { "aoss" } else { "es" };
            parts.push(format!("--aws-sigv4 {}", quote(&format!("aws:amz:{}:{service}", connection.get("awsRegion")))));
            parts.push("-u \"$AWS_ACCESS_KEY_ID:$AWS_SECRET_ACCESS_KEY\"".into());
            if !connection.get("awsSessionToken").is_empty() {
                parts.push("-H \"x-amz-security-token: $AWS_SESSION_TOKEN\"".into());
            }
        } else if !connection.get("username").is_empty() {
            parts.push(format!("-u {}", quote(connection.get("username"))));
        }
        if let Some((body, kind)) = self.body() {
            parts.push(format!("-H {}", quote(&format!("Content-Type: {kind}"))));
            parts.push(format!("--data-binary {}", quote(body)));
        }
        parts.join(" \\\n  ")
    }
}

/// Indented JSON; anything else stays as it is.
pub fn pretty(raw: &str) -> String {
    serde_json::from_str::<Value>(raw).ok().and_then(|v| serde_json::to_string_pretty(&v).ok()).unwrap_or_else(|| raw.to_owned())
}

fn walk(properties: &Value, prefix: &str, depth: usize, out: &mut BTreeMap<String, String>) {
    for (name, property) in properties.as_object().into_iter().flatten() {
        let path = if prefix.is_empty() { name.clone() } else { format!("{prefix}.{name}") };
        if property["properties"].is_object() && depth < 20 {
            walk(&property["properties"], &path, depth + 1, out);
        } else {
            let kind = show(&property["type"]);
            out.insert(path, if kind.is_empty() { "object".into() } else { kind });
        }
    }
}

/// All fields in the answer to `/{index}/_mapping`, over every index in it.
pub fn fields(mapping: &Value) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for index in mapping.as_object().into_iter().flat_map(|m| m.values()) {
        walk(&index["mappings"]["properties"], "", 0, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn console_text_becomes_a_request() {
        let request = Request::parse("# note\n\n// more\nget  posts/_search\n{\n  \"query\": {\"match\": {\"t\": \"привет 🛒\"}}\n# inside\n}\n").unwrap();
        assert_eq!((request.method.as_str(), request.path.as_str()), ("GET", "/posts/_search"));
        assert!(request.body.contains("привет 🛒") && !request.body.contains("inside"));
        assert_eq!(Request::parse("DELETE /a\n{}").unwrap().body(), None);
        for (bad, why) in [("", "Enter a request"), ("GET", "method and a path"), ("FETCH /a", "Start with"), ("GET /a b", "without spaces"), ("POST /a\n{\"x\":", "not JSON")] {
            assert!(Request::parse(bad).unwrap_err().contains(why), "{bad}");
        }
    }

    #[test]
    fn bulk_bodies_are_checked_line_by_line() {
        let bulk = Request::parse("POST _bulk\n{\"index\":{}}\n{\"a\":1}").unwrap();
        assert_eq!(bulk.body(), Some(("{\"index\":{}}\n{\"a\":1}\n", "application/x-ndjson")));
        assert!(Request::parse("POST /x/_bulk\n{\"index\":{}}\n{oops").unwrap_err().contains("Line 2"));
    }

    #[test]
    fn only_reads_go_out_without_a_question() {
        let changes = |method: &str, path: &str| Request::new(method, path, "").unwrap().changes();
        for (method, path) in [("GET", "/x"), ("HEAD", "/x"), ("POST", "/logs/_search?size=1"), ("POST", "/_count/"), ("POST", "/a/_explain/1")] {
            assert!(!changes(method, path), "{method} {path}");
        }
        for (method, path) in [("DELETE", "/x"), ("PUT", "/x/_search"), ("POST", "/x/_doc"), ("POST", "/x/_delete_by_query"), ("POST", "/_search_pipeline")] {
            assert!(changes(method, path), "{method} {path}");
        }
    }

    #[test]
    fn curl_never_holds_a_password() {
        let request = Request::new("POST", "/a/_search", "{\"q\":\"it's\"}").unwrap();
        let basic = Connection(json!({"url": "https://a.com/", "auth": "basic", "username": "me", "password": "p4ss", "ignoreCerts": true}));
        let shown = request.curl(&basic);
        assert!(shown.starts_with("curl -X POST 'https://a.com/a/_search' \\\n  -k \\\n  -u 'me'") && shown.contains("it'\\''s") && !shown.contains("p4ss"), "{shown}");
        let aws = Connection(json!({"url": "https://a.com", "auth": "sigv4", "awsRegion": "r", "awsSecretAccessKey": "p4ss", "awsSessionToken": "t0k"}));
        let shown = request.curl(&aws);
        assert!(shown.contains("aws:amz:r:es") && !shown.contains("p4ss") && !shown.contains("t0k"), "{shown}");
        assert_eq!(request.dev_tools(), "POST /a/_search\n{\n  \"q\": \"it's\"\n}");
    }

    #[test]
    fn mappings_are_flattened() {
        let mapping = json!({"one": {"mappings": {"properties": {"title": {"type": "text"}, "user": {"properties": {"имя": {"type": "keyword"}}}}}},
            "two": {"mappings": {"properties": {"any": {}}}}, "odd": 5});
        let found: Vec<String> = fields(&mapping).into_iter().map(|(k, v)| format!("{k}:{v}")).collect();
        assert_eq!(found, ["any:object", "title:text", "user.имя:keyword"]);
        assert!(fields(&Value::Null).is_empty());
    }
}
