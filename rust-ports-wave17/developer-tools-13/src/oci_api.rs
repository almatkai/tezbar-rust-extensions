//! Signed requests to the services of Oracle Cloud.
use crate::{kit::{self, text, Fault}, oci_sign::{self, Account}};
use reqwest::Method;
use serde_json::Value;
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::{ui, web::{Body, Reply, Request}};
use url::Url;

/// Pages of one list that are fetched at most.
const PAGES: usize = 20;
const ROWS: usize = 5000;

/// The service, its host with `{}` for the region and the domain, and the version in the path.
#[derive(Clone, Copy)]
pub struct Service(&'static str, &'static str);

pub const CORE: Service = Service("iaas.{r}.{d}", "/20160918");
pub const EMAIL: Service = Service("ctrl.email.{r}.oci.{d}", "/20170907");
pub const NOSQL: Service = Service("nosql.{r}.oci.{d}", "/20190828");
pub const STORAGE: Service = Service("objectstorage.{r}.{d}", "");
pub const KMS: Service = Service("kms.{r}.{d}", "/20180608");
pub const VAULTS: Service = Service("vaults.{r}.oci.{d}", "/20180608");
pub const SECRETS: Service = Service("secrets.vaults.{r}.oci.{d}", "/20190301");

/// The domain of the cloud a region belongs to. Regions that are not listed are in the public one.
fn domain(region: &str) -> String {
    let own = |number: u8| format!("oraclecloud{number}.com");
    match region {
        "us-langley-1" | "us-luke-1" | "us-gov-ashburn-1" | "us-gov-chicago-1" | "us-gov-phoenix-1" => "oraclegovcloud.com".into(),
        "uk-gov-london-1" | "uk-gov-cardiff-1" => "oraclegovcloud.uk".into(),
        "eu-madrid-2" | "eu-frankfurt-2" => "oraclecloud.eu".into(),
        "ap-chiyoda-1" | "ap-ibaraki-1" => own(8),
        "me-dcc-muscat-1" | "me-ibri-1" => own(9),
        "ap-dcc-canberra-1" => own(10),
        "eu-dcc-milan-1" | "eu-dcc-milan-2" | "eu-dcc-dublin-1" | "eu-dcc-dublin-2" | "eu-dcc-rating-1" | "eu-dcc-rating-2" => own(14),
        "ap-dcc-gazipur-1" => own(15),
        "eu-jovanovac-1" => own(20),
        "me-dcc-doha-1" | "me-alrayyan-1" => own(21),
        "us-somerset-1" | "us-thames-1" => own(23),
        "eu-dcc-zurich-1" | "eu-crissier-1" => own(24),
        "me-abudhabi-3" | "me-alain-1" => own(26),
        "me-abudhabi-2" | "me-abudhabi-4" => own(29),
        "ap-seoul-2" | "ap-suwon-1" | "ap-chuncheon-2" => own(35),
        "us-ashburn-2" | "us-newark-1" => own(42),
        "eu-budapest-1" => own(51),
        "sa-riodejaneiro-1" => own(52),
        _ => "oraclecloud.com".into(),
    }
}

/// One request, with the account it is signed for.
pub struct Call {
    account: Account,
    url: String,
    query: Vec<(String, String)>,
}

/// Reads the configuration for one request.
pub async fn account() -> Result<Account, Fault> {
    kit::blocking(oci_sign::account).await?
}

impl Call {
    /// A call to `path` of a service. Ids in the path have to be encoded already.
    pub async fn to(service: Service, path: &str) -> Result<Self, Fault> {
        let account = account().await?;
        let host = service.0.replace("{r}", &account.region).replace("{d}", &domain(&account.region));
        Ok(Self { url: format!("https://{host}{}{path}", service.1), account, query: vec![] })
    }

    /// A call to an address that the service named, if it belongs to the same cloud.
    pub async fn at(base: &str, path: &str) -> Result<Self, Fault> {
        let account = account().await?;
        let ending = format!(".{}", domain(&account.region));
        let known = Url::parse(base).ok().filter(|url| url.scheme() == "https" && url.host_str().is_some_and(|host| host.ends_with(&ending)));
        let host = known.as_ref().and_then(Url::host_str).ok_or_else(|| kit::unreadable("Oracle Cloud"))?;
        Ok(Self { url: format!("https://{host}{path}"), account, query: vec![] })
    }

    pub fn ask(mut self, name: &str, value: &str) -> Self {
        self.query.push((name.into(), value.into()));
        self
    }

    /// For the root compartment, which has the id of the tenancy.
    pub fn compartment(self) -> Self {
        let tenancy = self.account.tenancy.clone();
        self.ask("compartmentId", &tenancy)
    }

    fn address(&self) -> String {
        if self.query.is_empty() {
            return self.url.clone();
        }
        let query: Vec<(&str, &str)> = self.query.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
        kit::address(&self.url, &query)
    }

    /// The signed request. `body` is signed as well when it is JSON; a file goes unsigned, as in
    /// Oracle's own programs.
    fn request(&self, method: &Method, body: Option<(Vec<u8>, bool)>) -> Result<Request, Fault> {
        let url = Url::parse(&self.address()).map_err(|_| kit::unreadable("Oracle Cloud"))?;
        let date = chrono::Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string();
        let query = url.query().map(|query| format!("?{query}")).unwrap_or_default();
        let target = format!("{} {}{query}", method.as_str().to_lowercase(), url.path());
        let mut signed = vec![("x-date", date.clone()), ("(request-target)", target), ("host", url.host_str().unwrap_or_default().to_owned())];
        let mut request = Request::new(method.clone(), url.as_str()).header("x-date", date).header("accept", "application/json").limit(16 * 1024 * 1024);
        if let Some((bytes, json)) = body {
            let kind = if json { "application/json" } else { "application/octet-stream" };
            if json {
                let digest = oci_sign::digest(&bytes);
                signed.extend([("content-length", bytes.len().to_string()), ("content-type", kind.to_owned()), ("x-content-sha256", digest.clone())]);
                // The length is signed, but the library leaves it out when there is no content.
                request = request.header("x-content-sha256", digest).header("content-length", bytes.len().to_string());
            }
            request = request.body(Body::Bytes(bytes, kind.into()));
        }
        Ok(request.header("authorization", oci_sign::authorization(&self.account, &signed)?))
    }

    async fn fetch(&self) -> Result<Reply, Fault> {
        // A key that cannot sign is reported here; every attempt below gets its own signature.
        self.request(&Method::GET, None)?;
        let make = || self.request(&Method::GET, None).unwrap_or_else(|_| Request::get(""));
        kit::read(make).await
    }

    pub async fn get(self) -> Result<Value, Fault> {
        judge(self.fetch().await?)
    }

    /// All pages of a list. `field` is where the rows are, or empty when the answer is the list.
    pub async fn list(mut self, field: &str) -> Result<Vec<Value>, Fault> {
        let mut rows: Vec<Value> = vec![];
        for _ in 0..PAGES {
            let reply = self.fetch().await?;
            let next = reply.header("opc-next-page").map(str::to_owned);
            let answer = judge(reply)?;
            let part = if field.is_empty() { &answer } else { &answer[field] };
            rows.extend(part.as_array().ok_or_else(|| kit::unreadable("Oracle Cloud"))?.iter().cloned());
            let Some(next) = next.filter(|next| !next.is_empty() && rows.len() < ROWS) else { break };
            self.query.retain(|(name, _)| name != "page");
            self.query.push(("page".into(), next));
        }
        rows.truncate(ROWS);
        Ok(rows)
    }

    /// Changes something. Sent once.
    pub async fn change(self, method: Method, body: Option<Value>) -> Result<Value, Fault> {
        let body = match (body, &method) {
            (Some(body), _) => Some((body.to_string().into_bytes(), true)),
            (None, &Method::POST) => Some((vec![], true)),
            _ => None,
        };
        judge(kit::write(self.request(&method, body)?.timeout(60)).await?)
    }

    /// Stores a file, but never over another one.
    pub async fn store(self, bytes: Vec<u8>) -> Result<(), Fault> {
        let request = self.request(&Method::PUT, Some((bytes, false)))?.header("if-none-match", "*").timeout(240);
        let reply = kit::write(request).await?;
        if reply.status == 412 {
            return Err(Fault::titled("Name Taken", "The bucket already has an object with this name. Nothing was changed."));
        }
        judge(reply).map(drop)
    }

    /// The id of the root compartment, for the body of a request.
    pub fn tenancy(&self) -> &str {
        &self.account.tenancy
    }
}

/// The answer, or what Oracle says about the failure.
fn judge(reply: Reply) -> Result<Value, Fault> {
    if reply.ok() {
        return kit::judge(reply, "Oracle Cloud");
    }
    let status = reply.status;
    let said = reply.json().map(|error| ui::clean_line(text(&error, "message"), 500)).unwrap_or_default();
    Err(match status {
        401 => Fault::titled("Not Signed In", "Oracle Cloud did not accept the key of ~/.oci/config. Check user, fingerprint and key there, and the clock of this computer."),
        _ if said.is_empty() => return kit::judge(reply_of(status), "Oracle Cloud"),
        404 => Fault::titled("Not Found", format!("Oracle Cloud says: {said} A missing permission looks the same.")),
        _ => Fault::titled("Request Refused", format!("Oracle Cloud says: {said}")),
    })
}

fn reply_of(status: u16) -> Reply {
    Reply { status, headers: Default::default(), body: vec![] }
}

/// A part of a path.
pub fn part(raw: &str) -> String {
    sdk::encode_component(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_cloud_has_its_domain() {
        for (region, expected) in [("eu-frankfurt-1", "oraclecloud.com"), ("us-langley-1", "oraclegovcloud.com"), ("uk-gov-london-1", "oraclegovcloud.uk"), ("eu-frankfurt-2", "oraclecloud.eu"), ("ap-chiyoda-1", "oraclecloud8.com"), ("sa-riodejaneiro-1", "oraclecloud52.com")] {
            assert_eq!(domain(region), expected);
        }
    }

    #[test]
    fn failures_become_sentences() {
        let reply = |status, body: &str| Reply { body: body.into(), ..reply_of(status) };
        assert!(judge(reply(409, "{\"code\":\"X\",\"message\":\"Too\\nmany\"}")).unwrap_err().message.ends_with("Too many"));
        assert!(judge(reply(401, "{\"message\":\"x\"}")).unwrap_err().message.contains("~/.oci/config"));
        assert!(judge(reply(500, "<html>")).unwrap_err().message.contains("HTTP 500"));
        assert_eq!(judge(reply(204, "")).unwrap(), Value::Null);
    }
}
