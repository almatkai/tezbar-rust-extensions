//! UPS and FedEx, each with the user's own keys. The tokens they hand out stay in memory.
use super::parcels::{self, Delivery, Package, FILE};
use crate::{kit::{self, text}, when};
use base64::Engine;
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::web::{Body, Reply, Request};
use tokio::sync::Mutex;

const UPS: &str = "https://onlinetools.ups.com";
const FEDEX: &str = "https://apis.fedex.com";

/// Why a delivery could not be updated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    Network,
    Key,
    Limit,
    Number,
    Carrier,
}

impl Trouble {
    fn of(status: u16) -> Self {
        match status {
            401 | 403 => Self::Key,
            429 => Self::Limit,
            400 | 404 | 422 => Self::Number,
            _ => Self::Carrier,
        }
    }

    fn words(self) -> &'static str {
        match self {
            Self::Network => "The carrier could not be reached. Check your connection.",
            Self::Key => "The carrier did not accept your keys. Check them in the settings.",
            Self::Limit => "The carrier limits how often it can be asked. Wait a while.",
            Self::Number => "The carrier does not know the tracking number. Check it.",
            Self::Carrier => "The carrier has problems at the moment. Try again later.",
        }
    }
}

/// The keys from the settings.
#[derive(Clone)]
pub struct Access(Value);

pub const KEYS: [&str; 4] = ["upsClientId", "upsClientSecret", "fedexApiKey", "fedexSecretKey"];

impl Access {
    /// Takes only the keys out of the preferences.
    pub fn new(preferences: &Value) -> Self {
        let mut keys = json!({});
        for name in KEYS {
            kit::set(&mut keys, name, json!(text(preferences, name).trim()));
        }
        Self(keys)
    }

    pub fn json(&self) -> Value {
        self.0.clone()
    }

    fn pair(&self, carrier: &str) -> Option<(&str, &str)> {
        let (id, secret) = match carrier {
            "ups" => (KEYS[0], KEYS[1]),
            "fedex" => (KEYS[2], KEYS[3]),
            _ => return None,
        };
        let (id, secret) = (text(&self.0, id), text(&self.0, secret));
        (!id.is_empty() && !secret.is_empty()).then_some((id, secret))
    }

    /// Whether the carrier can be asked. If not, the user keeps the date by hand.
    pub fn remote(&self, carrier: &str) -> bool {
        self.pair(carrier).is_some()
    }
}

struct Token {
    /// The keys it was made with; other keys need another token.
    keys: (String, String),
    value: String,
    until: DateTime<Utc>,
}

static TOKENS: [Mutex<Option<Token>>; 2] = [const { Mutex::const_new(None) }; 2];

fn slot(carrier: &str) -> &'static Mutex<Option<Token>> {
    &TOKENS[usize::from(carrier == "fedex")]
}

/// The token of an answer and how many seconds it is good for. UPS sends the seconds as text.
fn granted(answer: &Value) -> Option<(String, i64)> {
    let token = text(answer, "access_token");
    let seconds = answer["expires_in"].as_i64().or_else(|| text(answer, "expires_in").parse().ok()).unwrap_or(0);
    (!token.is_empty() && token.len() < 20_000 && token.bytes().all(|b| b.is_ascii_graphic())).then(|| (token.to_owned(), seconds.clamp(0, 86_400)))
}

async fn login(carrier: &str, id: &str, secret: &str) -> Result<(String, i64), Trouble> {
    let field = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    let grant = field("grant_type", "client_credentials");
    let request = if carrier == "ups" {
        let basic = base64::engine::general_purpose::STANDARD.encode(format!("{id}:{secret}"));
        Request::new(reqwest::Method::POST, format!("{UPS}/security/v1/oauth/token")).header("Authorization", format!("Basic {basic}")).body(Body::Form(vec![grant]))
    } else {
        Request::new(reqwest::Method::POST, format!("{FEDEX}/oauth/token")).body(Body::Form(vec![grant, field("client_id", id), field("client_secret", secret)]))
    };
    let reply = request.limit(256 * 1024).send().await.map_err(|_| Trouble::Network)?;
    match reply.status {
        200..=299 => granted(&reply.json().unwrap_or_default()).ok_or(Trouble::Carrier),
        // Carriers answer to wrong keys with either.
        400 | 422 => Err(Trouble::Key),
        status => Err(Trouble::of(status)),
    }
}

/// A token that is good for at least half a minute. `refused` is one the carrier no longer takes.
async fn token(carrier: &str, id: &str, secret: &str, refused: Option<&str>) -> Result<String, Trouble> {
    // The lock is held during the sign-in, so several deliveries sign in once.
    let mut slot = slot(carrier).lock().await;
    let now = Utc::now();
    let good = |token: &&Token| {
        let left = token.until.signed_duration_since(now);
        token.keys.0 == id && token.keys.1 == secret && refused != Some(token.value.as_str()) && left > TimeDelta::seconds(30) && left <= TimeDelta::days(1)
    };
    if let Some(token) = slot.as_ref().filter(good) {
        return Ok(token.value.clone());
    }
    *slot = None;
    let (value, seconds) = login(carrier, id, secret).await?;
    *slot = Some(Token { keys: (id.into(), secret.into()), value: value.clone(), until: now + TimeDelta::seconds(seconds) });
    Ok(value)
}

async fn ask(carrier: &str, number: &str, token: &str) -> Result<Reply, Trouble> {
    let request = || {
        if carrier == "ups" {
            Request::get(format!("{UPS}/api/track/v1/details/{}?locale=en_US&returnSignature=false", sdk::encode_component(number)))
                .header("transactionSrc", "tezbar")
                .header("transId", kit::new_id().unwrap_or("0".into()))
        } else {
            Request::post(format!("{FEDEX}/track/v1/trackingnumbers"), json!({"includeDetailedScans": true, "trackingInfo": [{"trackingNumberInfo": {"trackingNumber": number}}]}))
        }
        .bearer(token)
    };
    kit::read(request).await.map_err(|_| Trouble::Network)
}

fn local_day(raw: &str, format: &str) -> Option<DateTime<Utc>> {
    let day = NaiveDate::parse_from_str(raw, format).ok()?;
    when::midnight(day).map(|midnight| midnight.with_timezone(&Utc))
}

/// The packages in an answer of UPS: the date of the delivery, else the new date, else the planned one.
fn from_ups(answer: &Value) -> Result<Vec<Package>, Trouble> {
    let shipments = answer["trackResponse"]["shipment"].as_array().ok_or(Trouble::Carrier)?;
    let packages: Vec<Package> = shipments
        .iter()
        .flat_map(|shipment| kit::array(&shipment["package"]))
        .map(|package| {
            let dates = kit::array(&package["deliveryDate"]);
            let raw = ["DEL", "RDD", "SDD"].iter().find_map(|kind| dates.iter().find(|date| date["type"] == *kind).map(|date| text(date, "date")).filter(|date| !date.is_empty()));
            Package { delivered: package["currentStatus"]["code"] == "011", due: raw.and_then(|raw| local_day(raw, "%Y%m%d")) }
        })
        .collect();
    // An unknown number comes back as a shipment with a warning and no package.
    if packages.is_empty() && shipments.iter().any(|shipment| shipment["warnings"].is_array()) {
        return Err(Trouble::Number);
    }
    Ok(packages)
}

/// The packages in an answer of FedEx: the date of the delivery, else the estimated day, else the
/// day that was agreed on.
fn from_fedex(answer: &Value) -> Result<Vec<Package>, Trouble> {
    let results = answer["output"]["completeTrackResults"].as_array().ok_or(Trouble::Carrier)?;
    let results: Vec<&Value> = results.iter().flat_map(|result| kit::array(&result["trackResults"])).collect();
    let packages: Vec<Package> = results
        .iter()
        .filter(|result| !result["error"].is_object())
        .map(|package| {
            let date = |kind: &str| kit::array(&package["dateAndTimes"]).iter().find(|date| date["type"] == kind).map(|date| text(date, "dateTime")).filter(|date| !date.is_empty());
            let exact = |raw: &str| when::moment(raw).map(|moment| moment.with_timezone(&Utc));
            let due = match (date("ACTUAL_DELIVERY"), date("ESTIMATED_DELIVERY"), date("APPOINTMENT_DELIVERY")) {
                (Some(actual), ..) => exact(actual),
                // Its time and offset mean nothing, only the day does.
                (_, Some(estimated), _) => local_day(estimated.split('T').next().unwrap_or_default(), "%Y-%m-%d"),
                (.., appointment) => appointment.and_then(exact),
            };
            Package { delivered: package["latestStatusDetail"]["code"] == "DL", due }
        })
        .collect();
    if packages.is_empty() && !results.is_empty() {
        return Err(Trouble::Number);
    }
    Ok(packages)
}

/// What is known about the packages of a delivery now.
async fn look_up(access: &Access, delivery: &Delivery) -> Result<Vec<Package>, Trouble> {
    let carrier = delivery.carrier.as_str();
    let Some((id, secret)) = access.pair(carrier) else { return Ok(delivery.by_hand()) };
    let first = token(carrier, id, secret, None).await?;
    let mut reply = ask(carrier, &delivery.number, &first).await?;
    if reply.status == 401 {
        // The token may have been withdrawn early.
        let second = token(carrier, id, secret, Some(&first)).await?;
        reply = ask(carrier, &delivery.number, &second).await?;
    }
    if !reply.ok() {
        return Err(Trouble::of(reply.status));
    }
    let answer = reply.json().map_err(|_| Trouble::Carrier)?;
    if carrier == "ups" { from_ups(&answer) } else { from_fedex(&answer) }
}

/// One sentence about everything that went wrong, or nothing.
pub fn summary(troubles: &[Trouble]) -> Option<String> {
    let first = *troubles.first()?;
    let has = |trouble: Trouble| troubles.contains(&trouble);
    let words = if troubles.iter().all(|trouble| *trouble == first) {
        first.words()
    } else if let Some(main) = [Trouble::Network, Trouble::Limit, Trouble::Key].into_iter().find(|trouble| has(*trouble)) {
        main.words()
    } else {
        "The carriers reported different problems. Check the tracking numbers."
    };
    let noun = if troubles.len() == 1 { "delivery" } else { "deliveries" };
    Some(format!("{} {noun} could not be updated. {words}", troubles.len()))
}

/// Looks up every followed delivery that was not looked up in the last `minutes`, or all of them.
/// What cannot be updated keeps what was known.
pub async fn refresh(ctx: &ExtensionContext, access: &Access, minutes: i64, all: bool) -> Result<Vec<Trouble>, kit::Fault> {
    // One refresh at a time: the second finds the work of the first done.
    static BUSY: Mutex<()> = Mutex::const_new(());
    let _one = BUSY.lock().await;
    let book = FILE.read(ctx).await?;
    let now = Utc::now();
    let mut wanted = parcels::deliveries(&book, false);
    wanted.retain(|delivery| parcels::carrier(&delivery.carrier).is_some() && (all || parcels::is_due(&book, &delivery.id, minutes, now)));
    if wanted.is_empty() {
        return Ok(vec![]);
    }
    let found = kit::fan_out(wanted, 4, |delivery| {
        let access = access.clone();
        async move {
            let result = look_up(&access, &delivery).await;
            (delivery, result)
        }
    })
    .await;
    FILE.change(ctx, move |book| {
        let mut troubles = vec![];
        let mut known = book["packages"].take();
        for (delivery, result) in found {
            // It may have been deleted or edited while the carrier was asked.
            let same = parcels::delivery(book, &delivery.id).is_some_and(|now| now == delivery);
            match result {
                Ok(packages) if same => {
                    let packages: Vec<Value> = packages.iter().map(Package::json).collect();
                    kit::set(&mut known, &delivery.id, json!({"packages": packages, "lastUpdated": when::iso(now)}));
                }
                Err(trouble) if same => troubles.push(trouble),
                _ => {}
            }
        }
        kit::set(book, "packages", if known.is_object() { known } else { json!({}) });
        kit::set(book, "lastRefresh", json!(when::iso(now)));
        Ok(troubles)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(packages: &[Package]) -> Vec<(bool, Option<String>)> {
        packages.iter().map(|package| (package.delivered, package.due.map(|due| due.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()))).collect()
    }

    #[test]
    fn ups_answers_are_read() {
        let answer = json!({"trackResponse": {"shipment": [{"package": [
            {"currentStatus": {"code": "011"}, "deliveryDate": [{"type": "SDD", "date": "20260301"}, {"type": "DEL", "date": "20260304"}]},
            {"currentStatus": {"code": "005"}, "deliveryDate": [{"type": "SDD", "date": "20260301"}, {"type": "RDD", "date": "20260309"}]},
            {"deliveryDate": [{"type": "SDD", "date": "2026я"}]},
        ]}]}});
        let packages = from_ups(&answer).unwrap();
        assert_eq!(shown(&packages), [(true, Some("2026-03-04 00:00".into())), (false, Some("2026-03-09 00:00".into())), (false, None)]);
        assert_eq!(from_ups(&json!({"trackResponse": {"shipment": [{"warnings": [{"code": "TW0001"}]}]}})), Err(Trouble::Number));
        assert_eq!(from_ups(&json!([])), Err(Trouble::Carrier));
    }

    #[test]
    fn fedex_answers_are_read() {
        let result = |code: &str, dates: Value| json!({"latestStatusDetail": {"code": code}, "dateAndTimes": dates});
        let answer = json!({"output": {"completeTrackResults": [{"trackResults": [
            result("DL", json!([{"type": "ACTUAL_DELIVERY", "dateTime": "2026-03-04T10:15:00"}, {"type": "ESTIMATED_DELIVERY", "dateTime": "2026-03-01T00:00:00-06:00"}])),
            result("IT", json!([{"type": "ESTIMATED_DELIVERY", "dateTime": "2026-03-07T00:00:00-06:00"}])),
            result("IT", json!([{"type": "APPOINTMENT_DELIVERY", "dateTime": "2026-03-08T09:00:00"}])),
            result("IT", json!(null)),
        ]}]}});
        let days: Vec<_> = shown(&from_fedex(&answer).unwrap()).into_iter().map(|(done, due)| (done, due.unwrap_or_default())).collect();
        let expected = [(true, "2026-03-04 10:15"), (false, "2026-03-07 00:00"), (false, "2026-03-08 09:00"), (false, "")];
        assert_eq!(days, expected.map(|(done, due)| (done, due.to_owned())));
        let unknown = json!({"output": {"completeTrackResults": [{"trackResults": [{"error": {"code": "TRACKING.TRACKINGNUMBER.NOTFOUND"}}]}]}});
        assert_eq!(from_fedex(&unknown), Err(Trouble::Number));
        assert_eq!(from_fedex(&json!({"output": 1})), Err(Trouble::Carrier));
    }

    #[test]
    fn tokens_must_look_like_tokens() {
        assert_eq!(granted(&json!({"access_token": "abc", "expires_in": "14399"})), Some(("abc".into(), 14399)));
        assert_eq!(granted(&json!({"access_token": "abc", "expires_in": 9e18})), Some(("abc".into(), 0)));
        assert_eq!(granted(&json!({"access_token": "a\nb", "expires_in": 5})), None);
        assert_eq!(granted(&json!(null)), None);
    }

    #[test]
    fn a_carrier_needs_both_keys() {
        let access = Access::new(&json!({"upsClientId": " id ", "upsClientSecret": "s", "fedexApiKey": "k", "refreshInterval": "30"}));
        assert_eq!(access.pair("ups"), Some(("id", "s")));
        assert!(access.remote("ups") && !access.remote("fedex") && !access.remote("usps"));
        assert!(access.json().get("refreshInterval").is_none());
    }

    #[test]
    fn troubles_are_summed_up() {
        assert_eq!(summary(&[]), None);
        assert!(summary(&[Trouble::Key]).unwrap().starts_with("1 delivery could not be updated. The carrier did not accept"));
        assert!(summary(&[Trouble::Number, Trouble::Limit]).unwrap().starts_with("2 deliveries could not be updated. The carrier limits"));
        assert!(summary(&[Trouble::Number, Trouble::Carrier]).unwrap().contains("different problems"));
    }
}
