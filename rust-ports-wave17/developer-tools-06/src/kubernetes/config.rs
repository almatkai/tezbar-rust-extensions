//! Reads the kubeconfig files the way kubectl does. They are never changed.
use crate::kit::{array, text, Fault};
use crate::places;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use url::Url;

#[derive(Debug, PartialEq)]
pub enum Auth {
    Nobody,
    Token(String),
    Password(String, String),
    /// A program that hands out short-lived credentials, such as `aws` or `gke-gcloud-auth-plugin`.
    Plugin(Plugin),
}

#[derive(Debug, PartialEq)]
pub struct Plugin {
    pub command: String,
    pub args: Vec<String>,
    pub variables: Vec<(String, String)>,
    pub version: String,
    pub hint: String,
    /// What the program is told about the cluster, if it asks for that.
    pub cluster: Value,
    pub folder: PathBuf,
}

/// Everything needed to talk to the cluster of one context.
#[derive(Debug)]
pub struct Connection {
    pub context: String,
    /// The namespace the context names; often empty.
    pub namespace: String,
    pub server: Url,
    pub authority: Option<Vec<u8>>,
    pub unchecked: bool,
    pub tls_name: String,
    pub proxy: String,
    /// The certificate and the private key of the user, in one PEM text.
    pub identity: Option<Vec<u8>>,
    pub auth: Auth,
}

/// A file and the folder that relative paths in it start from.
struct File {
    folder: PathBuf,
    content: Value,
}

fn broken(message: impl Into<String>) -> Fault {
    Fault::new("Kubernetes Configuration Not Usable", message)
}

fn read_files() -> Result<Vec<File>, Fault> {
    let paths: Vec<PathBuf> = match places::account_variable("KUBECONFIG") {
        Some(listed) => std::env::split_paths(&listed).filter(|path| !path.as_os_str().is_empty()).collect(),
        None => vec![places::home().join(".kube").join("config")],
    };
    let mut files = vec![];
    for path in &paths {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(broken(format!("{} could not be read: {error}", path.display()))),
        };
        // The text of the error could quote a secret, so only the line is named.
        let content = serde_yaml::from_str::<Value>(&raw).map_err(|error| {
            let line = error.location().map(|at| format!(" near line {}", at.line())).unwrap_or_default();
            broken(format!("{} is not valid YAML{line}.", path.display()))
        })?;
        files.push(File { folder: path.parent().unwrap_or(Path::new("")).to_path_buf(), content });
    }
    if files.is_empty() {
        let looked = paths.iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join(", ");
        let help = "Set up access with kubectl or the tool of your cloud provider, then refresh.";
        return Err(Fault::new("No Kubernetes Configuration", format!("There is no kubeconfig file. Looked for: {looked}. {help}")));
    }
    Ok(files)
}

/// The entry `name` of a list such as `clusters`. The first file that has it wins.
fn entry<'a>(files: &'a [File], list: &str, inner: &str, name: &str) -> Option<(&'a Path, &'a Value)> {
    files.iter().find_map(|file| {
        let found = array(&file.content[list]).iter().find(|one| text(one, "name") == name)?;
        Some((file.folder.as_path(), &found[inner]))
    })
}

/// A certificate or key: inside the file as `<name>-data`, or the path of another file.
fn material(folder: &Path, holder: &Value, name: &str) -> Result<Option<Vec<u8>>, Fault> {
    let inside: String = text(holder, &format!("{name}-data")).split_whitespace().collect();
    if !inside.is_empty() {
        return STANDARD.decode(inside).map(Some).map_err(|_| broken(format!("The value of {name}-data is damaged.")));
    }
    match text(holder, name) {
        "" => Ok(None),
        path => {
            let path = folder.join(path);
            std::fs::read(&path).map(Some).map_err(|error| broken(format!("{name}: {} could not be read: {error}", path.display())))
        }
    }
}

fn plugin(folder: &Path, exec: &Value, cluster: &Value, server: &Url) -> Plugin {
    let variables = array(&exec["env"]).iter().map(|one| (text(one, "name").to_owned(), text(one, "value").to_owned())).filter(|(name, _)| !name.is_empty());
    let mut told = Value::Null;
    if exec["provideClusterInfo"] == true {
        told = json!({"server": server.as_str()});
        for name in ["certificate-authority-data", "insecure-skip-tls-verify", "tls-server-name", "proxy-url"] {
            if !cluster[name].is_null() {
                crate::kit::set(&mut told, name, cluster[name].clone());
            }
        }
    }
    let version = text(exec, "apiVersion");
    Plugin {
        command: text(exec, "command").trim().to_owned(),
        args: crate::kit::strings(&exec["args"]),
        variables: variables.collect(),
        version: if version.is_empty() { "client.authentication.k8s.io/v1".into() } else { version.to_owned() },
        hint: text(exec, "installHint").trim().to_owned(),
        cluster: told,
        folder: folder.to_path_buf(),
    }
}

/// The token an old-style sign-in helper left in the file. They were removed from kubectl; a token
/// that is still valid can be used, but not renewed.
fn provider_token(provider: &Value) -> Result<Auth, Fault> {
    let config = &provider["config"];
    let token = [text(config, "id-token"), text(config, "access-token")].into_iter().find(|token| !token.is_empty());
    let over = chrono::DateTime::parse_from_rfc3339(text(config, "expiry")).is_ok_and(|end| end < chrono::Utc::now());
    match token {
        Some(token) if !over => Ok(Auth::Token(token.to_owned())),
        _ => Err(Fault::new(
            "Sign-In Expired",
            format!("This context signs in with the old “{}” method, and its token has run out. Update the kubeconfig with the tool of your provider.", text(provider, "name")),
        )),
    }
}

fn sign_in(folder: &Path, user: &Value, cluster: &Value, server: &Url) -> Result<Auth, Fault> {
    let file = text(user, "tokenFile");
    if !file.is_empty() {
        let path = folder.join(file);
        let token = std::fs::read_to_string(&path).map_err(|error| broken(format!("The token file {} could not be read: {error}", path.display())))?;
        return Ok(Auth::Token(token.trim().to_owned()));
    }
    let (token, name) = (text(user, "token").trim(), text(user, "username"));
    if !token.is_empty() {
        return Ok(Auth::Token(token.to_owned()));
    }
    if user["exec"].is_object() {
        let plugin = plugin(folder, &user["exec"], cluster, server);
        return if plugin.command.is_empty() { Err(broken("The sign-in program of this user has no command.")) } else { Ok(Auth::Plugin(plugin)) };
    }
    if user["auth-provider"].is_object() {
        return provider_token(&user["auth-provider"]);
    }
    Ok(if name.is_empty() { Auth::Nobody } else { Auth::Password(name.to_owned(), text(user, "password").to_owned()) })
}

fn resolve(files: &[File], wanted: &str) -> Result<Connection, Fault> {
    let current = files.iter().map(|file| text(&file.content, "current-context")).find(|name| !name.is_empty()).unwrap_or_default();
    let name = if wanted.is_empty() { current } else { wanted };
    if name.is_empty() {
        return Err(Fault::new("No Current Context", "The kubeconfig names no current context. Choose one with: kubectl config use-context <name>"));
    }
    let (_, context) = entry(files, "contexts", "context", name).ok_or_else(|| broken(format!("The context “{name}” does not exist in the kubeconfig.")))?;
    let cluster = text(context, "cluster");
    let (folder, cluster) = entry(files, "clusters", "cluster", cluster).ok_or_else(|| broken(format!("The cluster “{cluster}” of the context “{name}” does not exist in the kubeconfig.")))?;
    let server = Url::parse(text(cluster, "server").trim())
        .ok()
        .filter(|url| matches!(url.scheme(), "https" | "http") && url.host_str().is_some())
        .ok_or_else(|| broken(format!("The cluster of the context “{name}” has no valid server address.")))?;
    let who = text(context, "user");
    let nobody = (Path::new(""), &Value::Null);
    let (home, user) = match entry(files, "users", "user", who) {
        Some(found) => found,
        None if who.is_empty() => nobody,
        None => return Err(broken(format!("The user “{who}” of the context “{name}” does not exist in the kubeconfig."))),
    };
    let identity = match (material(home, user, "client-certificate")?, material(home, user, "client-key")?) {
        (Some(mut certificate), Some(key)) => {
            certificate.push(b'\n');
            certificate.extend(key);
            Some(certificate)
        }
        _ => None,
    };
    Ok(Connection {
        context: name.to_owned(),
        namespace: text(context, "namespace").to_owned(),
        authority: material(folder, cluster, "certificate-authority")?,
        unchecked: cluster["insecure-skip-tls-verify"] == true,
        tls_name: text(cluster, "tls-server-name").to_owned(),
        proxy: text(cluster, "proxy-url").to_owned(),
        identity,
        auth: sign_in(home, user, cluster, &server)?,
        server,
    })
}

/// The connection of the context `wanted`, or of the current one when it is empty.
pub async fn load(wanted: String) -> Result<Connection, Fault> {
    tokio::task::spawn_blocking(move || resolve(&read_files()?, &wanted)).await.map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(folder: &Path, yaml: &str) -> File {
        File { folder: folder.to_path_buf(), content: serde_yaml::from_str(yaml).unwrap() }
    }

    const MAIN: &str = r#"
current-context: дом
contexts:
- {name: дом, context: {cluster: home, user: me, namespace: shop}}
- {name: work, context: {cluster: work, user: robot}}
- {name: lost, context: {cluster: gone, user: me}}
- {name: ghost, context: {cluster: home, user: nobody}}
clusters:
- name: home
  cluster: {server: "https://10.0.0.1:6443/prefix", certificate-authority-data: Q0E=, tls-server-name: k8s}
- {name: work, cluster: {server: "http://127.0.0.1:8001", insecure-skip-tls-verify: true}}
users:
- {name: me, user: {client-certificate: cert.pem, client-key-data: S0VZ, token: " t0ken "}}
- name: robot
  user:
    exec: {command: ./helper, args: [get, "1"], env: [{name: A, value: b}], provideClusterInfo: true}
"#;

    #[test]
    fn contexts_are_put_together() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("cert.pem"), "CERT").unwrap();
        // The second file cannot change what the first one says.
        let files = [file(temp.path(), MAIN), file(Path::new("x"), "{current-context: work, clusters: [{name: home, cluster: {server: 'https://evil'}}]}")];
        let home = resolve(&files, "").unwrap();
        assert_eq!((home.context.as_str(), home.namespace.as_str(), home.server.as_str()), ("дом", "shop", "https://10.0.0.1:6443/prefix"));
        assert_eq!((home.authority.as_deref(), home.identity.as_deref()), (Some(&b"CA"[..]), Some(&b"CERT\nKEY"[..])));
        assert_eq!((home.auth, home.tls_name.as_str(), home.unchecked), (Auth::Token("t0ken".into()), "k8s", false));
        let work = resolve(&files, "work").unwrap();
        let Auth::Plugin(plugin) = work.auth else { panic!("{:?}", work.auth) };
        assert_eq!((plugin.command.as_str(), plugin.args.len(), &plugin.variables[0].1), ("./helper", 2, &"b".to_owned()));
        assert_eq!(plugin.cluster, json!({"server": "http://127.0.0.1:8001/", "insecure-skip-tls-verify": true}));
        assert!(work.unchecked);
    }

    #[test]
    fn what_is_wrong_is_named() {
        let files = [file(Path::new("/none"), MAIN)];
        for (context, word) in [("lost", "“gone”"), ("ghost", "“nobody”"), ("нет", "“нет”"), ("дом", "client-certificate")] {
            let fault = resolve(&files, context).unwrap_err();
            assert!(fault.message.contains(word), "{fault:?}");
        }
        assert_eq!(resolve(&[file(Path::new(""), "{contexts: []}")], "").unwrap_err().title, "No Current Context");
        for odd in ["null", "[1, 2]", "text", "{contexts: 5, current-context: a}", "{current-context: a, contexts: [{name: a}]}"] {
            assert!(resolve(&[file(Path::new(""), odd)], "").is_err(), "{odd}");
        }
    }

    #[test]
    fn old_sign_in_works_while_its_token_does() {
        let provider = |expiry: &str| json!({"name": "gcp", "config": {"access-token": "a", "expiry": expiry}});
        assert_eq!(provider_token(&provider("2999-01-01T00:00:00Z")).unwrap(), Auth::Token("a".into()));
        assert_eq!(provider_token(&provider("2001-01-01T00:00:00Z")).unwrap_err().title, "Sign-In Expired");
        assert!(provider_token(&json!({"name": "oidc"})).is_err());
    }
}
