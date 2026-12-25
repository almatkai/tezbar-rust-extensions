//! Reads lists from the API of a cluster. There is nothing here that changes a cluster.
use super::config::{Auth, Connection, Plugin};
use super::kinds::Kind;
use crate::kit::{self, array, lock, text, Fault};
use crate::{places, process};
use chrono::{DateTime, TimeDelta, Utc};
use reqwest::{header::HeaderValue, Certificate, Client, Identity, Proxy};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Mutex, time::Duration};
use tezbar_port_kit::ui;
use url::Url;

const PAGE: &str = "500";
const MOST_PAGES: usize = 40;
const LIMIT: usize = 64 * 1024 * 1024;

/// What a sign-in program answered. It stays in memory only.
#[derive(Clone, Default)]
struct Credential {
    token: String,
    identity: Option<Vec<u8>>,
}

/// By context, with the time until which it can be used.
type Credentials = HashMap<String, (Credential, DateTime<Utc>)>;

static CREDENTIALS: Mutex<Option<Credentials>> = Mutex::new(None);

pub struct Cluster {
    client: Client,
    server: Url,
    /// The address as the user knows it, for messages.
    host: String,
    sign_in: Option<HeaderValue>,
    context: String,
}

/// The answer to a request that did not work.
#[derive(Debug)]
pub struct Refused {
    pub status: u16,
    pub fault: Fault,
}

impl From<Fault> for Refused {
    fn from(fault: Fault) -> Self {
        Self { status: 0, fault }
    }
}

fn parse(answer: &[u8]) -> Option<(Credential, DateTime<Utc>)> {
    let answer: Value = serde_json::from_slice(answer).ok()?;
    let status = &answer["status"];
    let (certificate, key) = (text(status, "clientCertificateData"), text(status, "clientKeyData"));
    let identity = (!certificate.is_empty() && !key.is_empty()).then(|| format!("{certificate}\n{key}").into_bytes());
    let token = text(status, "token").to_owned();
    if token.is_empty() && identity.is_none() {
        return None;
    }
    // Some plugins name no end; then they are asked again after a while.
    let end = DateTime::parse_from_rfc3339(text(status, "expirationTimestamp")).map(|end| end.to_utc());
    let end = end.ok().or_else(|| Utc::now().checked_add_signed(TimeDelta::minutes(10)))?;
    Some((Credential { token, identity }, end.checked_sub_signed(TimeDelta::seconds(30))?))
}

async fn ask(plugin: &Plugin, context: &str) -> Result<Credential, Fault> {
    let kept = lock(&CREDENTIALS).as_ref().and_then(|all| all.get(context).cloned());
    if let Some((credential, _)) = kept.filter(|(_, end)| *end > Utc::now()) {
        return Ok(credential);
    }
    // Like kubectl: a path belongs to the folder of the kubeconfig, a plain name to the PATH.
    let path = if plugin.command.contains(['/', '\\']) { Some(plugin.folder.join(&plugin.command)).filter(|path| path.is_file()) } else { places::program(&plugin.command) };
    let path = path.ok_or_else(|| {
        Fault::new("Sign-In Program Missing", format!("The context “{context}” signs in with “{}”, which was not found. {}", plugin.command, ui::clean_line(&plugin.hint, 400)).trim_end())
    })?;
    let mut spec = json!({"interactive": false});
    if !plugin.cluster.is_null() {
        kit::set(&mut spec, "cluster", plugin.cluster.clone());
    }
    let mut variables = plugin.variables.clone();
    variables.push(("KUBERNETES_EXEC_INFO".into(), json!({"kind": "ExecCredential", "apiVersion": plugin.version, "spec": spec}).to_string()));
    let failed = |why: String| Fault::new("Sign-In Failed", format!("“{}” did not sign in to “{context}”: {why}", plugin.command));
    let output = process::run(&path, &plugin.args, &variables, 45).await.map_err(|trouble| failed(trouble.into()))?;
    if !output.success {
        // Only what it says about the error: its normal output is a credential.
        let said = process::Output { stdout: vec![], ..output };
        return Err(failed(said.reason()));
    }
    let (credential, end) = parse(&output.stdout).ok_or_else(|| failed("its answer holds no credential".into()))?;
    lock(&CREDENTIALS).get_or_insert_default().insert(context.to_owned(), (credential.clone(), end));
    Ok(credential)
}

fn header(value: String) -> Result<HeaderValue, Fault> {
    let mut header = HeaderValue::from_str(&value).map_err(|_| Fault::new("Sign-In Failed", "The credential for this context contains characters that cannot be sent."))?;
    header.set_sensitive(true);
    Ok(header)
}

pub async fn connect(connection: &Connection) -> Result<Cluster, Fault> {
    let mut identity = connection.identity.clone();
    let mut sign_in = None;
    match &connection.auth {
        Auth::Nobody => {}
        Auth::Token(token) => sign_in = Some(header(format!("Bearer {token}"))?),
        Auth::Password(name, password) => {
            use base64::{engine::general_purpose::STANDARD, Engine};
            sign_in = Some(header(format!("Basic {}", STANDARD.encode(format!("{name}:{password}"))))?);
        }
        Auth::Plugin(plugin) => {
            let credential = ask(plugin, &connection.context).await?;
            if !credential.token.is_empty() {
                sign_in = Some(header(format!("Bearer {}", credential.token))?);
            }
            identity = credential.identity.or(identity);
        }
    }
    let unusable = |what: &str| Fault::new("Kubernetes Configuration Not Usable", format!("The {what} of the context “{}” cannot be used.", connection.context));
    let mut server = connection.server.clone();
    let host = server.host_str().unwrap_or_default().to_owned();
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(30))
        .user_agent("Tezbar-Extension/0.1");
    if let Some(authority) = &connection.authority {
        let authorities = Certificate::from_pem_bundle(authority).ok().filter(|all| !all.is_empty()).ok_or_else(|| unusable("certificate authority"))?;
        // The kubeconfig names who may vouch for this server, so nobody else may.
        builder = authorities.into_iter().fold(builder.tls_built_in_root_certs(false), |builder, one| builder.add_root_certificate(one));
    }
    if let Some(identity) = &identity {
        builder = builder.identity(Identity::from_pem(identity).map_err(|_| unusable("client certificate"))?);
    }
    if connection.unchecked {
        builder = builder.danger_accept_invalid_certs(true);
    }
    if !connection.proxy.is_empty() {
        builder = builder.proxy(Proxy::all(&connection.proxy).map_err(|_| unusable("proxy address"))?);
    }
    if !connection.tls_name.is_empty() && server.scheme() == "https" {
        // The certificate is made out to another name: ask for that name at the same address.
        let port = server.port_or_known_default().unwrap_or(443);
        let bare = host.trim_start_matches('[').trim_end_matches(']').to_owned();
        let found: Vec<_> = tokio::net::lookup_host((bare, port)).await.map_err(|_| Fault::new("Cluster Not Reachable", format!("The address {host} was not found.")))?.collect();
        server.set_host(Some(&connection.tls_name)).map_err(|_| unusable("tls-server-name"))?;
        builder = builder.resolve_to_addrs(&connection.tls_name, &found);
    }
    let client = builder.build().map_err(|_| unusable("connection settings"))?;
    Ok(Cluster { client, server, host, sign_in, context: connection.context.clone() })
}

impl Cluster {
    /// All objects of a kind, in one namespace or, when it is empty, in all of them.
    pub async fn list(&self, kind: &Kind, namespace: &str, selector: &str) -> Result<Vec<Value>, Refused> {
        let mut found = vec![];
        let (mut next, mut read) = (String::new(), 0);
        for _ in 0..MOST_PAGES {
            let url = self.address(kind, namespace, selector, &next).ok_or_else(|| Fault::from("The address of the cluster cannot be used"))?;
            let mut request = self.client.get(url).header("Accept", "application/json");
            if let Some(sign_in) = &self.sign_in {
                request = request.header("Authorization", sign_in.clone());
            }
            let response = request.send().await.map_err(|error| self.unreachable(&error))?;
            let status = response.status().as_u16();
            let body = kit::body(response, LIMIT.saturating_sub(read)).await.map_err(Fault::from)?;
            read += body.len();
            let answer: Value = serde_json::from_slice(&body).unwrap_or_default();
            if status != 200 {
                return Err(self.refused(status, &answer));
            }
            let Some(items) = answer["items"].as_array() else {
                return Err(Fault::new("Unreadable Answer", format!("{} did not answer like a Kubernetes cluster. Check the server address in the kubeconfig.", self.host)).into());
            };
            found.extend(items.iter().cloned());
            next = text(&answer["metadata"], "continue").to_owned();
            if next.is_empty() {
                break;
            }
        }
        Ok(found)
    }

    fn address(&self, kind: &Kind, namespace: &str, selector: &str, next: &str) -> Option<Url> {
        let mut url = self.server.clone();
        {
            let mut path = url.path_segments_mut().ok()?;
            path.pop_if_empty().push(if kind.version.contains('/') { "apis" } else { "api" });
            path.extend(kind.version.split('/'));
            if kind.namespaced && !namespace.is_empty() {
                path.extend(["namespaces", namespace]);
            }
            path.push(kind.plural);
        }
        url.query_pairs_mut().clear().append_pair("limit", PAGE);
        for (name, value) in [("labelSelector", selector), ("continue", next)] {
            if !value.is_empty() {
                url.query_pairs_mut().append_pair(name, value);
            }
        }
        Some(url)
    }

    fn unreachable(&self, error: &reqwest::Error) -> Refused {
        let causes = kit::causes(error).to_lowercase();
        let (title, message) = if causes.contains("certificate") {
            ("Certificate Not Accepted", format!("The certificate of {} does not fit the one the kubeconfig expects.", self.host))
        } else if error.is_timeout() {
            ("Cluster Not Reachable", format!("{} took too long to answer. A VPN may be needed.", self.host))
        } else {
            ("Cluster Not Reachable", format!("{} does not answer. Check that the cluster is running and that you are in its network.", self.host))
        };
        Fault::new(title, format!("{message} Context: {}", self.context)).into()
    }

    fn refused(&self, status: u16, answer: &Value) -> Refused {
        let said = ui::clean_line(text(answer, "message"), 500);
        let (title, message) = match status {
            401 => {
                if let Some(all) = lock(&CREDENTIALS).as_mut() {
                    all.remove(&self.context);
                }
                ("Not Signed In", "The cluster did not accept the credentials of the kubeconfig. Sign in again with the tool of your provider.".into())
            }
            403 => ("No Permission", if said.is_empty() { "Your user may not see this.".into() } else { said }),
            429 => ("Too Many Requests", "The cluster is busy. Wait a moment, then refresh.".into()),
            500..=599 => ("Cluster Trouble", format!("The cluster has problems (HTTP {status}). {said}").trim_end().to_owned()),
            _ => ("Request Refused", if said.is_empty() { format!("The cluster answered with HTTP {status}.") } else { said }),
        };
        Refused { status, fault: Fault::new(title, format!("{message} Context: {}", self.context)) }
    }
}

/// The names in a list of namespaces.
pub fn names(items: &[Value]) -> Vec<String> {
    items.iter().map(|item| text(&item["metadata"], "name").to_owned()).filter(|name| !name.is_empty()).collect()
}

/// The namespaces the settings name for a context: `{"context": ["namespace", …]}`.
pub fn chosen_namespaces(setting: &str, context: &str) -> Result<Vec<String>, String> {
    if setting.trim().is_empty() {
        return Ok(vec![]);
    }
    let wrong = "“Available Namespaces” in the settings is not valid. It needs an object with context names and lists of namespaces, such as {\"my-context\": [\"default\"]}.";
    let all: Value = serde_json::from_str(setting).map_err(|_| wrong)?;
    if !all.is_object() || !(all[context].is_null() || all[context].is_array()) {
        return Err(wrong.into());
    }
    Ok(array(&all[context]).iter().filter_map(Value::as_str).map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kubernetes::kinds;

    fn cluster(server: &str) -> Cluster {
        Cluster { client: Client::new(), server: Url::parse(server).unwrap(), host: "h".into(), sign_in: None, context: "c".into() }
    }

    #[test]
    fn addresses_keep_the_prefix_of_the_server() {
        let of = |server: &str, name, namespace, selector, next| cluster(server).address(kinds::named(name).unwrap(), namespace, selector, next).unwrap().to_string();
        assert_eq!(of("https://h:6443", "Pod", "", "", ""), "https://h:6443/api/v1/pods?limit=500");
        assert_eq!(of("https://h/k8s/c-1/", "Deployment", "shop", "app=a,b in (c)", "x+/="), "https://h/k8s/c-1/apis/apps/v1/namespaces/shop/deployments?limit=500&labelSelector=app%3Da%2Cb+in+%28c%29&continue=x%2B%2F%3D");
        // Nodes belong to no namespace, whatever is chosen.
        assert_eq!(of("https://h", "Node", "shop", "", ""), "https://h/api/v1/nodes?limit=500");
        assert_eq!(of("https://h", "Pod", "../secrets", "", ""), "https://h/api/v1/namespaces/..%2Fsecrets/pods?limit=500");
    }

    #[test]
    fn plugin_answers_are_checked() {
        let (credential, end) = parse(br#"{"status": {"token": "t", "expirationTimestamp": "2030-01-01T00:00:30Z"}}"#).unwrap();
        assert_eq!((credential.token.as_str(), end.to_rfc3339().as_str()), ("t", "2030-01-01T00:00:00+00:00"));
        let (credential, end) = parse(br#"{"status": {"clientCertificateData": "C", "clientKeyData": "K"}}"#).unwrap();
        assert!(credential.identity.unwrap() == b"C\nK" && end > Utc::now());
        for bad in ["", "null", "[]", "{\"status\": 5}", "{\"status\": {\"clientCertificateData\": \"C\"}}"] {
            assert!(parse(bad.as_bytes()).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_setting_names_namespaces_per_context() {
        assert_eq!(chosen_namespaces(r#"{"дом": ["a", " b ", 3, ""]}"#, "дом").unwrap(), ["a", "b"]);
        assert!(chosen_namespaces(r#"{"x": ["a"]}"#, "y").unwrap().is_empty() && chosen_namespaces(" ", "y").unwrap().is_empty());
        for bad in ["[1]", "a, b", r#"{"y": "a"}"#] {
            assert!(chosen_namespaces(bad, "y").is_err(), "{bad}");
        }
    }

    #[test]
    fn refusals_use_the_words_of_the_cluster() {
        let here = cluster("https://h");
        assert!(here.refused(403, &json!({"message": "pods is forbidden"})).fault.message.starts_with("pods is forbidden"));
        for status in [301, 401, 403, 404, 429, 503] {
            let refused = here.refused(status, &Value::Null);
            assert!(refused.status == status && refused.fault.message.ends_with("Context: c"), "{refused:?}");
        }
    }
}
