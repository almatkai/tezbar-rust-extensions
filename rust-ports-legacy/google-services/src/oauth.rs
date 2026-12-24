use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::{Client, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::timeout,
};
use url::Url;
use uuid::Uuid;

const MEET_SCOPE: &str = "https://www.googleapis.com/auth/meetings.space.created";
const EMAIL_SCOPE: &str = "https://www.googleapis.com/auth/userinfo.email";
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Deserialize, Serialize)]
pub struct Credential {
    pub client_id: String,
    pub secret: Option<String>,
}

impl Credential {
    pub(crate) fn shared() -> Result<Option<Self>, String> {
        let Ok(client_id) = std::env::var("TEZBAR_SHARED_GOOGLE_OAUTH_CLIENT_ID") else {
            return Ok(None);
        };
        let secret = std::env::var("TEZBAR_SHARED_GOOGLE_OAUTH_CLIENT_SECRET")
            .map_err(|_| "Shared Google Desktop OAuth client secret is missing")?;
        Self::validate(&client_id, &secret).map(Some)
    }

    pub fn validate(client_id: &str, secret: &str) -> Result<Self, String> {
        let client_id = client_id.trim();
        let stem = client_id
            .strip_suffix(".apps.googleusercontent.com")
            .unwrap_or_default();
        let valid = |c: u8| c.is_ascii_alphanumeric() || c == b'-' || c == b'_';
        if stem.is_empty() || stem.len() > 200 || !stem.bytes().all(valid) {
            return Err(
                "Enter the OAuth client ID from a Google Cloud Desktop app credential.".into(),
            );
        }
        let secret = secret.trim();
        if secret.len() > 200 || !secret.bytes().all(valid) {
            return Err("Enter the matching Desktop app client secret from Google Cloud, or leave it blank if none was issued.".into());
        }
        Ok(Self {
            client_id: client_id.to_owned(),
            secret: (!secret.is_empty()).then(|| secret.to_owned()),
        })
    }

    fn token_fields<'a>(&'a self, grant: &'a str) -> Vec<(&'a str, &'a str)> {
        let mut fields = vec![("grant_type", grant), ("client_id", &self.client_id)];
        if let Some(secret) = &self.secret {
            fields.push(("client_secret", secret));
        }
        fields
    }
}

#[derive(Deserialize, Serialize)]
pub struct Token {
    pub access: String,
    pub refresh: String,
    pub expires: u64,
}

impl Token {
    pub fn expires_soon(&self) -> bool {
        self.expires <= now() + 60
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub struct Google {
    http: Client,
    auth: Url,
    token: Url,
    spaces: Url,
    userinfo: Url,
}

pub struct Pending {
    pub id: Uuid,
    pub profile: bool,
    pub verifier: String,
    pub redirect: String,
    pub callback: JoinHandle<Result<String, String>>,
    pub blur_timer: Option<JoinHandle<()>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.callback.abort();
        if let Some(timer) = self.blur_timer.take() {
            timer.abort();
        }
    }
}

pub enum ExchangeError {
    Reconnect,
    Message(String),
}

impl From<ExchangeError> for String {
    fn from(value: ExchangeError) -> Self {
        match value {
            ExchangeError::Reconnect => {
                "Google authorization expired or was revoked. Sign in again.".into()
            }
            ExchangeError::Message(message) => message,
        }
    }
}

impl Google {
    pub fn new() -> Result<Self, String> {
        let google = Self {
            http: Client::builder()
                .timeout(Duration::from_secs(12))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| "Could not initialize Google HTTPS.")?,
            auth: Url::parse("https://accounts.google.com/o/oauth2/v2/auth").unwrap(),
            token: Url::parse("https://oauth2.googleapis.com/token").unwrap(),
            spaces: Url::parse("https://meet.googleapis.com/v2/spaces").unwrap(),
            userinfo: Url::parse("https://openidconnect.googleapis.com/v1/userinfo").unwrap(),
        };
        #[cfg(feature = "fixture-network")]
        let google = {
            let mut google = google;
            let endpoint = std::env::var("TEZBAR_GOOGLE_FIXTURE")
                .map_err(|_| "Fixture build requires a loopback server.")?;
            let root = Url::parse(&endpoint).map_err(|_| "Invalid fixture address.")?;
            if root.scheme() != "http"
                || root.host_str() != Some("127.0.0.1")
                || root.port().is_none()
                || root.path() != "/"
                || root.query().is_some()
                || !root.username().is_empty()
                || root.password().is_some()
                || root.fragment().is_some()
            {
                return Err("Fixture build requires an explicit 127.0.0.1 HTTP endpoint.".into());
            }
            google.auth = root.join("authorize").unwrap();
            google.token = root.join("token").unwrap();
            google.spaces = root.join("v2/spaces").unwrap();
            google.userinfo = root.join("userinfo").unwrap();
            google
        };
        Ok(google)
    }

    pub async fn begin(
        &self,
        credential: &Credential,
        profile: bool,
    ) -> Result<(Url, Pending), String> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|_| "Could not open a local Google callback. Check loopback permissions.")?;
        let redirect = format!(
            "http://127.0.0.1:{}/callback",
            listener
                .local_addr()
                .map_err(|_| "Could not read the Google callback port.")?
                .port()
        );
        let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let state = Uuid::new_v4().simple().to_string();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let scope = if profile {
            format!("{MEET_SCOPE} openid {EMAIL_SCOPE}")
        } else {
            MEET_SCOPE.into()
        };
        let mut url = self.auth.clone();
        url.query_pairs_mut().extend_pairs([
            ("client_id", credential.client_id.as_str()),
            ("redirect_uri", redirect.as_str()),
            ("response_type", "code"),
            ("scope", &scope),
            ("access_type", "offline"),
            ("prompt", "consent select_account"),
            ("state", &state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        let callback = tokio::spawn(async move {
            timeout(LOGIN_TIMEOUT, receive_callback(listener, &state))
                .await
                .map_err(|_| "Google sign-in timed out. Start sign-in again.".to_string())?
        });
        Ok((
            url,
            Pending {
                id: Uuid::new_v4(),
                profile,
                verifier,
                redirect,
                callback,
                blur_timer: None,
            },
        ))
    }

    pub async fn exchange(
        &self,
        credential: &Credential,
        pending: &Pending,
        code: &str,
    ) -> Result<Token, String> {
        let mut fields = credential.token_fields("authorization_code");
        fields.extend([
            ("code", code),
            ("code_verifier", &pending.verifier),
            ("redirect_uri", &pending.redirect),
        ]);
        self.token_request(&fields, None, pending.profile)
            .await
            .map_err(String::from)
    }

    pub async fn refresh(
        &self,
        credential: &Credential,
        refresh: &str,
        profile: bool,
    ) -> Result<Token, ExchangeError> {
        let mut fields = credential.token_fields("refresh_token");
        fields.push(("refresh_token", refresh));
        self.token_request(&fields, Some(refresh), profile).await
    }

    async fn token_request(
        &self,
        fields: &[(&str, &str)],
        previous: Option<&str>,
        profile: bool,
    ) -> Result<Token, ExchangeError> {
        let fail = |message: &str| ExchangeError::Message(message.to_owned());
        let reply = self
            .http
            .post(self.token.clone())
            .form(fields)
            .send()
            .await
            .map_err(|_| {
                fail("Could not reach Google sign-in. Check your connection and try again.")
            })?;
        let status = reply.status();
        let data = limited_json(reply)
            .await
            .map_err(|_| fail("Google sign-in returned an unreadable response."))?;
        if !status.is_success() {
            return Err(match crate::text(&data,"error") {
                "invalid_grant" if previous.is_some() => ExchangeError::Reconnect,
                "invalid_grant" => fail("Google rejected the sign-in code. Start sign-in again."),
                "invalid_client" | "unauthorized_client" | "invalid_request" =>
                    fail("Google rejected the OAuth client. Verify the Desktop app client ID and matching secret, then try again."),
                _ => fail("Google did not authorize this request. Check OAuth consent and test-user access in Google Cloud."),
            });
        }
        if let Some(granted) = data["scope"].as_str() {
            let scopes: Vec<_> = granted.split_whitespace().collect();
            if !scopes.contains(&MEET_SCOPE)
                || (profile && !scopes.contains(&EMAIL_SCOPE) && !scopes.contains(&"email"))
            {
                return Err(fail(
                    "Grant the requested Meet permissions in Google and try again.",
                ));
            }
        }
        let access = crate::text(&data, "access_token");
        let refresh = data["refresh_token"].as_str().filter(|s| !s.is_empty()).or(previous)
            .ok_or_else(|| fail("Google did not issue offline access. Disconnect this client in your Google Account and reconnect."))?;
        let lifetime = data["expires_in"]
            .as_u64()
            .filter(|seconds| (1..=86_400).contains(seconds))
            .ok_or_else(|| fail("Google returned an invalid token lifetime."))?;
        if access.is_empty()
            || access.len() > 16384
            || refresh.len() > 16384
            || !crate::text(&data, "token_type").eq_ignore_ascii_case("bearer")
        {
            return Err(fail("Google returned invalid access credentials."));
        }
        Ok(Token {
            access: access.into(),
            refresh: refresh.into(),
            expires: now() + lifetime,
        })
    }

    pub async fn email(&self, access: &str) -> Result<String, String> {
        let reply = self
            .http
            .get(self.userinfo.clone())
            .bearer_auth(access)
            .send()
            .await
            .map_err(|_| "Could not look up the selected Google account.")?;
        if !reply.status().is_success() {
            return Err(
                "Google did not share this account's email. Reconnect and grant email access."
                    .into(),
            );
        }
        let data = limited_json(reply).await?;
        let email = crate::text(&data, "email");
        if data["email_verified"] != true
            || email.len() > 320
            || !email.contains('@')
            || email
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control())
        {
            return Err("Google did not return a verified email for this profile.".into());
        }
        Ok(email.to_ascii_lowercase())
    }

    pub async fn create(&self, access: &str) -> Result<String, ExchangeError> {
        let fail = |message: &str| ExchangeError::Message(message.to_owned());
        let reply = self
            .http
            .post(self.spaces.clone())
            .bearer_auth(access)
            .json(&serde_json::json!({}))
            .send()
            .await
            .map_err(|_| {
                fail("Could not confirm meeting creation. Check your connection before retrying.")
            })?;
        match reply.status().as_u16() {
            200..=299 => {},
            401 => return Err(ExchangeError::Reconnect),
            403 => return Err(fail("Meet access was denied. Enable the Google Meet API, grant meeting creation, and check your Google account or Workspace policy.")),
            429 => return Err(fail("Google Meet is rate limiting requests. Try again later.")),
            _ => return Err(fail("Google Meet could not confirm meeting creation. Try again later.")),
        }
        let data = limited_json(reply).await.map_err(ExchangeError::Message)?;
        let uri = Url::parse(crate::text(&data, "meetingUri"))
            .map_err(|_| fail("Meet returned no valid meeting link."))?;
        let code = uri.path().strip_prefix('/').unwrap_or_default();
        let parts: Vec<_> = code.split('-').collect();
        if uri.scheme() != "https"
            || uri.host_str() != Some("meet.google.com")
            || !uri.username().is_empty()
            || uri.password().is_some()
            || uri.port().is_some()
            || parts.iter().map(|part| part.len()).collect::<Vec<_>>() != [3, 4, 3]
            || !parts
                .iter()
                .all(|part| part.bytes().all(|c| c.is_ascii_lowercase()))
        {
            return Err(fail("Meet returned no valid meeting link."));
        }
        Ok(format!("https://meet.google.com/{code}"))
    }
}

async fn limited_json(mut reply: Response) -> Result<Value, String> {
    const LIMIT: usize = 256 * 1024;
    let mut data = Vec::new();
    while let Some(chunk) = reply
        .chunk()
        .await
        .map_err(|_| "Could not read Google's response.")?
    {
        if data.len() + chunk.len() > LIMIT {
            return Err("Google's response exceeded the size limit.".into());
        }
        data.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&data).map_err(|_| "Google returned invalid JSON.".into())
}

async fn receive_callback(listener: TcpListener, state: &str) -> Result<String, String> {
    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|_| "The sign-in callback could not be read.")?;
        let Ok(Ok(Some(target))) =
            timeout(Duration::from_secs(2), request_target(&mut stream)).await
        else {
            continue;
        };
        let Some(callback) = target.strip_prefix("/callback?") else {
            respond(&mut stream, "404 Not Found", "Unknown callback.").await;
            continue;
        };
        let query: Vec<_> = url::form_urlencoded::parse(callback.as_bytes()).collect();
        let one = |field| {
            let mut values = query
                .iter()
                .filter(|(key, _)| key == field)
                .map(|(_, value)| value.as_ref());
            let value = values.next()?;
            values.next().is_none().then_some(value)
        };
        if one("state") != Some(state) {
            respond(
                &mut stream,
                "400 Bad Request",
                "This callback did not match your sign-in.",
            )
            .await;
            continue;
        }
        if one("error").is_some() {
            respond(
                &mut stream,
                "200 OK",
                "Google sign-in was declined. Return to Tezbar.",
            )
            .await;
            return Err("Google sign-in was declined. No meeting was created.".into());
        }
        if let Some(code) = one("code").filter(|code| !code.is_empty() && code.len() <= 4096) {
            respond(
                &mut stream,
                "200 OK",
                "Authorization received. Return to Tezbar and choose Finish Sign-In.",
            )
            .await;
            return Ok(code.to_owned());
        }
        respond(
            &mut stream,
            "400 Bad Request",
            "Missing authorization code.",
        )
        .await;
    }
}

async fn request_target(stream: &mut TcpStream) -> std::io::Result<Option<String>> {
    let mut buf = [0; 8192];
    let mut len = 0;
    while len < buf.len() {
        let bytes = stream.read(&mut buf[len..]).await?;
        if bytes == 0 {
            break;
        }
        len += bytes;
        if let Some(end) = buf[..len].windows(2).position(|window| window == b"\r\n") {
            let Ok(line) = std::str::from_utf8(&buf[..end]) else {
                break;
            };
            let mut parts = line.split_ascii_whitespace();
            return Ok(
                match (parts.next(), parts.next(), parts.next(), parts.next()) {
                    (Some("GET"), Some(path), Some("HTTP/1.1" | "HTTP/1.0"), None) => {
                        Some(path.to_owned())
                    }
                    _ => None,
                },
            );
        }
    }
    Ok(None)
}

async fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let response = format!("HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}", body.len());
    let _ = timeout(
        Duration::from_secs(1),
        stream.write_all(response.as_bytes()),
    )
    .await;
}
