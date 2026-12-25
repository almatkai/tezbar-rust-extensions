//! The cryptography of Ente: keys from the password, the proof of the password for the server
//! (SRP-6a), and the encrypted entries. All formats are those of libsodium. Errors never say
//! more than that something did not fit.
use super::cloud::UNREADABLE;
use crate::otp::{self, Entry};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{engine::general_purpose::{STANDARD, URL_SAFE}, Engine};
use blake2::{digest::{consts::U32, FixedOutput}, Blake2bMac};
use crypto_secretbox::{aead::Aead, KeyInit, XSalsa20Poly1305};
use crypto_secretstream::{Header, PullStream};
use num_bigint::BigUint;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub type Key = [u8; 32];

const GIB: u64 = 1024 * 1024 * 1024;

pub fn bytes(text: &str) -> Result<Vec<u8>, String> {
    STANDARD.decode(text).map_err(|_| UNREADABLE.into())
}

pub fn text(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

fn key(bytes: Vec<u8>) -> Result<Key, String> {
    bytes.try_into().map_err(|_| UNREADABLE.into())
}

/// How the key is made from the password.
#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Recipe {
    pub kek_salt: String,
    pub mem_limit: u64,
    pub ops_limit: u64,
}

/// Takes up to a gigabyte of memory and some seconds, as the account asks for.
pub fn from_password(password: &str, recipe: &Recipe) -> Result<Key, String> {
    let product = recipe.mem_limit.checked_mul(recipe.ops_limit);
    if recipe.mem_limit > GIB || recipe.ops_limit > 64 || product.is_none_or(|product| product > 8 * GIB) {
        return Err("This account asks for more memory or time than Tezbar allows. Use the Ente app.".into());
    }
    let whole = |number: u64| u32::try_from(number).map_err(|_| UNREADABLE.to_owned());
    let params = Params::new(whole(recipe.mem_limit / 1024)?, whole(recipe.ops_limit)?, 1, Some(32)).map_err(|_| UNREADABLE)?;
    let salt = bytes(&recipe.kek_salt)?;
    let mut out = [0; 32];
    let hasher = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    hasher.hash_password_into(password.as_bytes(), &salt, &mut out).map_err(|_| UNREADABLE)?;
    Ok(out)
}

fn unlock(sealed: &str, nonce: &str, with: &Key) -> Option<Vec<u8>> {
    let nonce: [u8; 24] = bytes(nonce).ok()?.try_into().ok()?;
    XSalsa20Poly1305::new(with.into()).decrypt(&nonce.into(), bytes(sealed).ok()?.as_slice()).ok()
}

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Attributes {
    #[serde(flatten)]
    pub recipe: Recipe,
    encrypted_key: String,
    key_decryption_nonce: String,
    encrypted_secret_key: String,
    secret_key_decryption_nonce: String,
}

/// The master key and the token for further requests, both as text. `None`: another password.
pub fn open_account(from_password: &Key, attributes: &Attributes, encrypted_token: &str) -> Option<(String, String)> {
    let master = key(unlock(&attributes.encrypted_key, &attributes.key_decryption_nonce, from_password)?).ok()?;
    let private = key(unlock(&attributes.encrypted_secret_key, &attributes.secret_key_decryption_nonce, &master)?).ok()?;
    let token = crypto_box::SecretKey::from_bytes(private).unseal(&bytes(encrypted_token).ok()?).ok()?;
    Some((text(&master), URL_SAFE.encode(token)))
}

// ---- Entries ----

/// The key of the entries, itself encrypted.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EntryKey {
    #[serde(rename = "userID")]
    pub user: i64,
    encrypted_key: String,
    header: String,
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Record {
    pub id: String,
    pub encrypted_data: Option<String>,
    pub header: Option<String>,
    pub is_deleted: bool,
    pub updated_at: i64,
}

fn record(record: &Record, with: &Key) -> Result<String, String> {
    let header = bytes(record.header.as_deref().unwrap_or_default())?;
    let header = Header::try_from(header.as_slice()).map_err(|_| UNREADABLE)?;
    let mut data = bytes(record.encrypted_data.as_deref().unwrap_or_default())?;
    PullStream::init(header, &(*with).into()).pull(&mut data, &[]).map_err(|_| UNREADABLE)?;
    // The content is a link in quotation marks.
    serde_json::from_slice(&data).map_err(|_| UNREADABLE.into())
}

/// All entries with their ids, and how many Tezbar cannot use. Damaged encryption is an error,
/// because then nothing of the data can be trusted.
pub fn open_entries(key_of_entries: Option<&EntryKey>, records: &[Record], master: &str) -> Result<(Vec<(String, Entry)>, usize), String> {
    let live = || records.iter().filter(|record| !record.is_deleted);
    let Some(sealed) = key_of_entries else {
        return if live().next().is_none() { Ok((vec![], 0)) } else { Err(UNREADABLE.into()) };
    };
    let with = unlock(&sealed.encrypted_key, &sealed.header, &key(bytes(master)?)?).ok_or(UNREADABLE)?;
    let with = key(with)?;
    let (mut found, mut odd) = (vec![], 0);
    for one in live() {
        match otp::read(&record(one, &with)?) {
            Ok(Some(entry)) => found.push((one.id.clone(), entry)),
            Ok(None) => {}
            Err(_) => odd += 1,
        }
    }
    Ok((found, odd))
}

// ---- Proof of the password ----
//
// SRP-6a with the 4096-bit group of RFC 5054 and SHA-256. The password in it is a part of the
// key from the password, so the server never learns either.

const SIZE: usize = 512;
const PRIME: &str = "\
FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DD\
EF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED\
EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF0598DA48361C55D39A69163FA8FD24CF5F\
83655D23DCA3AD961C62F356208552BB9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E462E36CE3B\
E39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF6955817183995497CEA956AE515D2261898FA0510\
15728E5A8AAAC42DAD33170D04507A33A85521ABDF1CBA64ECFB850458DBEF0A8AEA71575D060C7DB3970F85A6E1E4C7\
ABF5AE8CDB0933D71E8C94E04A25619DCEE3D2261AD2EE6BF12FFA06D98A0864D87602733EC86A64521F2B18177B200C\
BBE117577A615D6C770988C0BAD946E208E24FA074E5AB3143DB5BFCE0FD108E4B82D120A92108011A723C12A787E6D7\
88719A10BDBA5B2699C327186AF4E23C1A946834B6150BDA2583E9CA2AD44CE8DBBBC2DB04DE8EF92E8EFC141FBECAA6\
287C59474E6BC05D99B2964FA090C3A2233BA186515BE7ED1F612970CEE2D7AFB81BDD762170481CD0069127D5B05AA9\
93B4EA988D8FDDC186FFB7DC90A6C08F4DF435C934063199FFFFFFFFFFFFFFFF";

fn hash(parts: &[&[u8]]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    parts.iter().for_each(|part| hasher.update(part));
    hasher.finalize().to_vec()
}

fn padded(number: &BigUint) -> Vec<u8> {
    let short = number.to_bytes_be();
    let mut out = vec![0; SIZE.saturating_sub(short.len())];
    out.extend(short);
    out
}

pub struct Proof {
    prime: BigUint,
    base: BigUint,
    secret: BigUint,
    /// Made from the password.
    own: BigUint,
    pub public: Vec<u8>,
}

/// What the client sends, and what only a server that knows the account can answer.
pub struct Answer {
    pub ours: Vec<u8>,
    pub theirs: Vec<u8>,
}

impl Proof {
    pub fn new(user: &str, salt: &[u8], from_password: &Key, chance: &[u8; 64]) -> Option<Self> {
        // The key derivation of libsodium: number 1, context "loginctx".
        let derived = Blake2bMac::<U32>::new_with_salt_and_personal(from_password, &1u128.to_le_bytes(), b"loginctx").ok()?;
        let login = derived.finalize_fixed();
        let inner = hash(&[user.as_bytes(), b":", login.get(..16)?]);
        let prime = BigUint::parse_bytes(PRIME.as_bytes(), 16)?;
        let base = BigUint::from(5u8);
        let secret = BigUint::from_bytes_be(chance);
        let public = padded(&base.modpow(&secret, &prime));
        Some(Self { own: BigUint::from_bytes_be(&hash(&[salt, &inner])), prime, base, secret, public })
    }

    /// `None` when the server's number would make the result predictable.
    pub fn answer(&self, server: &[u8]) -> Option<Answer> {
        let theirs = BigUint::from_bytes_be(server);
        if server.len() != SIZE || theirs >= self.prime || theirs == BigUint::ZERO {
            return None;
        }
        let factor = BigUint::from_bytes_be(&hash(&[&padded(&self.prime), &padded(&self.base)]));
        let mix = BigUint::from_bytes_be(&hash(&[&self.public, server]));
        if mix == BigUint::ZERO {
            return None;
        }
        let known = factor * self.base.modpow(&self.own, &self.prime) % &self.prime;
        // Adding the prime keeps the difference positive.
        let shared = ((theirs + &self.prime - known) % &self.prime).modpow(&(&self.secret + mix * &self.own), &self.prime);
        let shared = padded(&shared);
        let ours = hash(&[&self.public, server, &shared]);
        let theirs = hash(&[&self.public, &ours, &hash(&[&shared])]);
        Some(Answer { ours, theirs })
    }
}

/// Attributes from an answer of the server, when they are complete.
pub fn attributes(value: &Value) -> Result<Attributes, String> {
    let found: Attributes = serde_json::from_value(value.clone()).map_err(|_| UNREADABLE)?;
    if found.recipe.kek_salt.is_empty() || found.recipe.mem_limit < 8192 || found.recipe.ops_limit < 1 { Err(UNREADABLE.into()) } else { Ok(found) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Value {
        serde_json::from_str(include_str!("../../tests/ente.json")).unwrap()
    }

    fn part(sample: &Value, path: &str) -> Vec<u8> {
        bytes(sample.pointer(path).unwrap().as_str().unwrap()).unwrap()
    }

    #[test]
    fn data_of_libsodium_is_opened() {
        let sample = sample();
        let attributes = attributes(&sample["keyAttributes"]).unwrap();
        let from = from_password(sample["password"].as_str().unwrap(), &attributes.recipe).unwrap();
        assert_eq!(text(&from), sample["kek"]);
        let sealed = sample["encryptedToken"].as_str().unwrap();
        let (master, token) = open_account(&from, &attributes, sealed).unwrap();
        assert_eq!((json!(master), json!(token)), (sample["masterKey"].clone(), sample["token"].clone()));
        assert!(open_account(&from_password("wrong", &attributes.recipe).unwrap(), &attributes, sealed).is_none());

        let sealed: EntryKey = serde_json::from_value(sample["authKey"].clone()).unwrap();
        let mut records: Vec<Record> = serde_json::from_value(sample["diff"].clone()).unwrap();
        let (found, odd) = open_entries(Some(&sealed), &records, &master).unwrap();
        let names: Vec<_> = found.iter().map(|(id, entry)| (id.as_str(), entry.issuer.as_str(), entry.name.as_str())).collect();
        assert_eq!((names, odd), (vec![("a1", "GitHub", "octo"), ("a2", "Почта", "Имя")], 0));
        assert!(open_entries(None, &records, &master).is_err());
        assert!(open_entries(None, &[], &master).is_ok());
        for bad in [None, Some("".into()), Some("AAAA".into()), records[1].encrypted_data.clone()] {
            records[0].encrypted_data = bad;
            assert!(open_entries(Some(&sealed), &records, &master).is_err());
        }
    }

    #[test]
    fn the_proof_matches_the_reference() {
        let sample = sample();
        let from: Key = part(&sample, "/kek").try_into().unwrap();
        let chance: [u8; 64] = part(&sample, "/srp/a").try_into().unwrap();
        let proof = Proof::new(sample["srp"]["userID"].as_str().unwrap(), &part(&sample, "/srp/salt"), &from, &chance).unwrap();
        assert_eq!(text(&proof.public), sample["srp"]["A"]);
        let answer = proof.answer(&part(&sample, "/srp/B")).unwrap();
        assert_eq!((json!(text(&answer.ours)), json!(text(&answer.theirs))), (sample["srp"]["M1"].clone(), sample["srp"]["M2"].clone()));
        let prime = padded(&proof.prime);
        for bad in [vec![0; SIZE], prime, vec![255; SIZE], vec![1; 5], vec![]] {
            assert!(proof.answer(&bad).is_none());
        }
    }

    #[test]
    fn accounts_with_extreme_settings_are_refused_first() {
        let recipe = |mem_limit, ops_limit| Recipe { kek_salt: text(&[1; 16]), mem_limit, ops_limit };
        for bad in [recipe(2 * GIB, 1), recipe(8192, 65), recipe(GIB, 9), recipe(u64::MAX, u64::MAX)] {
            assert!(from_password("x", &bad).unwrap_err().contains("Ente app"));
        }
        assert!(from_password("x", &Recipe { kek_salt: "?".into(), ..recipe(8192, 1) }).is_err());
        for bad in [Value::Null, json!({}), json!({"kekSalt": 5}), json!({"kekSalt": "AA==", "memLimit": -1, "opsLimit": 1})] {
            assert!(attributes(&bad).is_err(), "{bad}");
        }
    }
}
