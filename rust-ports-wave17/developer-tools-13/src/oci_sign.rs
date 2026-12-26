//! The user's own Oracle Cloud configuration and private key, and the signature that every request
//! carries. Both files are read for each request; nothing of them is kept, shown or logged.
//!
//! The signature is the one Oracle documents: RSA with SHA-256 over chosen headers.
use crate::{files, kit::Fault};
use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use base64::{engine::general_purpose::STANDARD, Engine};
use md5::Md5;
use rsa::{pkcs1::DecodeRsaPrivateKey, pkcs8::DecodePrivateKey, Pkcs1v15Sign, RsaPrivateKey};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub const HELP: &str = "https://docs.oracle.com/en-us/iaas/Content/API/Concepts/sdkconfig.htm";
const LIMIT: u64 = 1024 * 1024;

/// What a request needs. Lives only as long as the request.
pub struct Account {
    pub tenancy: String,
    pub region: String,
    key_id: String,
    key: RsaPrivateKey,
}

fn trouble(message: impl Into<String>) -> Fault {
    let link = Some(Box::new(("How to Write the Configuration".to_owned(), HELP.to_owned())));
    Fault { link, ..Fault::titled("Oracle Cloud Configuration", message) }
}

/// One value of the profile DEFAULT.
fn value(raw: &str, name: &str) -> Option<String> {
    let mut inside = false;
    let mut found = None;
    for line in raw.lines().map(str::trim).filter(|line| !line.starts_with('#')) {
        if let Some(profile) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            inside = profile.trim() == "DEFAULT";
        } else if let Some((_, value)) = line.split_once('=').filter(|(key, _)| inside && key.trim() == name) {
            found = Some(value.trim().to_owned()).filter(|value| !value.is_empty());
        }
    }
    found
}

fn place() -> Option<PathBuf> {
    let home = files::home();
    let named = std::env::var_os("OCI_CONFIG_FILE").filter(|path| !path.is_empty()).map(|path| files::expand(&path.to_string_lossy()));
    let all = [Some(home.join(".oci").join("config")), named, Some(home.join(".oraclebmc").join("config"))];
    all.into_iter().flatten().find(|path| path.is_file())
}

/// Reads the configuration and the key it names.
pub fn account() -> Result<Account, Fault> {
    let path = place().ok_or_else(|| trouble("There is no file ~/.oci/config or ~/.oraclebmc/config. Oracle describes how to get one."))?;
    let raw = files::read_text(&path, LIMIT).map_err(trouble)?;
    let get = |name: &str| value(&raw, name);
    let need = |name: &str| get(name).ok_or_else(|| trouble(format!("The profile DEFAULT has no {name}.")));
    if get("authentication_type").is_some() || get("delegation_token_file").is_some() {
        return Err(trouble("The profile DEFAULT uses a kind of sign-in that is not supported here. An API key or a session token works."));
    }
    let region = get("region").or_else(|| std::env::var("OCI_REGION").ok()).ok_or_else(|| trouble("The profile DEFAULT has no region."))?;
    let region = region.trim().to_lowercase();
    if region.is_empty() || region.len() > 60 || !region.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
        return Err(trouble("The region in the profile DEFAULT is not a region name."));
    }
    let tenancy = need("tenancy")?;
    let key_id = match get("security_token_file") {
        Some(file) => format!("ST${}", files::read_text(&files::expand(&file), LIMIT).map_err(|why| trouble(format!("Session token: {why}.")))?.trim()),
        None => format!("{tenancy}/{}/{}", need("user")?, need("fingerprint")?),
    };
    if !key_id.bytes().all(|b| b.is_ascii_graphic() && b != b'"') {
        return Err(trouble("The profile DEFAULT contains characters that cannot be sent."));
    }
    let file = files::expand(&need("key_file")?);
    let pem = files::read_text(&file, LIMIT).map_err(|why| trouble(format!("Private key: {why}.")))?;
    let key = private_key(&pem, get("pass_phrase").as_deref()).map_err(trouble)?;
    Ok(Account { tenancy, region, key_id, key })
}

/// The key that OpenSSL makes out of a passphrase for keys in its own old form.
fn stretch(pass: &[u8], salt: &[u8], length: usize) -> Vec<u8> {
    let mut key: Vec<u8> = vec![];
    let mut last: Vec<u8> = vec![];
    while key.len() < length {
        last = Md5::new().chain_update(&last).chain_update(pass).chain_update(salt).finalize().to_vec();
        key.extend_from_slice(&last);
    }
    key.truncate(length);
    key
}

fn hex(raw: &str) -> Option<Vec<u8>> {
    let digits = raw.trim().as_bytes();
    let pairs = digits.chunks(2).map(|pair| std::str::from_utf8(pair).ok().filter(|pair| pair.len() == 2).and_then(|pair| u8::from_str_radix(pair, 16).ok()));
    pairs.collect()
}

/// Opens a key in the old form: `DEK-Info: AES-256-CBC,<start value>`.
fn open_old(info: &str, body: &[u8], pass: &str) -> Option<Vec<u8>> {
    fn with<C: BlockDecryptMut + KeyIvInit>(key: &[u8], start: &[u8], body: &[u8]) -> Option<Vec<u8>> {
        C::new_from_slices(key, start).ok()?.decrypt_padded_vec_mut::<Pkcs7>(body).ok()
    }
    let (name, start) = info.split_once(',')?;
    let start = hex(start)?;
    let key = |length| Some(stretch(pass.as_bytes(), start.get(..8)?, length));
    match name.trim() {
        "AES-128-CBC" => with::<cbc::Decryptor<aes::Aes128>>(&key(16)?, &start, body),
        "AES-192-CBC" => with::<cbc::Decryptor<aes::Aes192>>(&key(24)?, &start, body),
        "AES-256-CBC" => with::<cbc::Decryptor<aes::Aes256>>(&key(32)?, &start, body),
        "DES-EDE3-CBC" => with::<cbc::Decryptor<des::TdesEde3>>(&key(24)?, &start, body),
        _ => None,
    }
}

/// The key in a PEM file. Messages never repeat anything of the file.
fn private_key(pem: &str, pass: Option<&str>) -> Result<RsaPrivateKey, String> {
    let kinds = ["RSA PRIVATE KEY", "ENCRYPTED PRIVATE KEY", "PRIVATE KEY"];
    let block = |kind: &str| {
        let (_, rest) = pem.split_once(&format!("-----BEGIN {kind}-----"))?;
        Some(rest.split_once(&format!("-----END {kind}-----"))?.0.to_owned())
    };
    let (kind, block) = kinds.iter().find_map(|kind| Some((*kind, block(kind)?))).ok_or("The key file holds no private key in PEM form.")?;
    let info = block.lines().find_map(|line| line.trim().strip_prefix("DEK-Info:")).map(str::to_owned);
    let body: String = block.lines().filter(|line| !line.contains(':')).flat_map(str::chars).filter(|c| !c.is_whitespace()).collect();
    let body = STANDARD.decode(body).map_err(|_| "The private key is damaged.")?;
    let locked = "The private key could not be opened with the pass_phrase of the profile DEFAULT.";
    let pass_phrase = || pass.ok_or("The private key has a passphrase, but the profile DEFAULT has no pass_phrase.");
    let key = match (kind, info) {
        ("RSA PRIVATE KEY", Some(info)) => {
            let open = open_old(&info, &body, pass_phrase()?).ok_or(locked)?;
            RsaPrivateKey::from_pkcs1_der(&open).map_err(|_| locked)?
        }
        ("RSA PRIVATE KEY", None) => RsaPrivateKey::from_pkcs1_der(&body).map_err(|_| "The private key is damaged.")?,
        ("ENCRYPTED PRIVATE KEY", _) => RsaPrivateKey::from_pkcs8_encrypted_der(&body, pass_phrase()?).map_err(|_| locked)?,
        _ => RsaPrivateKey::from_pkcs8_der(&body).map_err(|_| "The private key is not an RSA key.")?,
    };
    Ok(key)
}

pub fn digest(body: &[u8]) -> String {
    STANDARD.encode(Sha256::digest(body))
}

/// The value of `Authorization`. `headers` are the signed ones in their order.
pub fn authorization(account: &Account, headers: &[(&str, String)]) -> Result<String, Fault> {
    let lines: Vec<String> = headers.iter().map(|(name, value)| format!("{name}: {value}")).collect();
    let names: Vec<&str> = headers.iter().map(|(name, _)| *name).collect();
    let hash = Sha256::digest(lines.join("\n"));
    let signed = account.key.sign_with_rng(&mut rsa::rand_core::OsRng, Pkcs1v15Sign::new::<Sha256>(), &hash);
    let signature = STANDARD.encode(signed.map_err(|_| trouble("The private key cannot sign."))?);
    Ok(format!("Signature version=\"1\",keyId=\"{}\",algorithm=\"rsa-sha256\",headers=\"{}\",signature=\"{signature}\"", account.key_id, names.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The key and the signatures that Oracle publishes with the tests of its SDK for Go
    /// (`common/http_signer_test.go`). It belongs to no account.
    const KEY: &str = "-----BEGIN RSA PRIVATE KEY-----
MIICXgIBAAKBgQDCFENGw33yGihy92pDjZQhl0C36rPJj+CvfSC8+q28hxA161QF
NUd13wuCTUcq0Qd2qsBe/2hFyc2DCJJg0h1L78+6Z4UMR7EOcpfdUE9Hf3m/hs+F
UR45uBJeDK1HSFHD8bHKD6kv8FPGfJTotc+2xjJwoYi+1hqp1fIekaxsyQIDAQAB
AoGBAJR8ZkCUvx5kzv+utdl7T5MnordT1TvoXXJGXK7ZZ+UuvMNUCdN2QPc4sBiA
QWvLw1cSKt5DsKZ8UETpYPy8pPYnnDEz2dDYiaew9+xEpubyeW2oH4Zx71wqBtOK
kqwrXa/pzdpiucRRjk6vE6YY7EBBs/g7uanVpGibOVAEsqH1AkEA7DkjVH28WDUg
f1nqvfn2Kj6CT7nIcE3jGJsZZ7zlZmBmHFDONMLUrXR/Zm3pR5m0tCmBqa5RK95u
412jt1dPIwJBANJT3v8pnkth48bQo/fKel6uEYyboRtA5/uHuHkZ6FQF7OUkGogc
mSJluOdc5t6hI1VsLn0QZEjQZMEOWr+wKSMCQQCC4kXJEsHAve77oP6HtG/IiEn7
kpyUXRNvFsDE0czpJJBvL/aRFUJxuRK91jhjC68sA7NsKMGg5OXb5I5Jj36xAkEA
gIT7aFOYBFwGgQAQkWNKLvySgKbAZRTeLBacpHMuQdl1DfdntvAyqpAZ0lY0RKmW
G6aFKaqQfOXKCyWoUiVknQJAXrlgySFci/2ueKlIE1QqIiLSZ8V8OlpFLRnb1pzI
7U1yQXnTAEFYM560yJlzUpOb1V4cScGd365tiSMvxLOvTA==
-----END RSA PRIVATE KEY-----
OCI_API_KEY";

    fn example() -> Account {
        Account { tenancy: "t".into(), region: "r".into(), key_id: "t/u/f".into(), key: private_key(KEY, None).unwrap() }
    }

    fn signature(headers: &[(&str, &str)]) -> String {
        let headers: Vec<(&str, String)> = headers.iter().map(|(name, value)| (*name, (*value).to_owned())).collect();
        let made = authorization(&example(), &headers).unwrap();
        made.split_once("signature=\"").unwrap().1.trim_end_matches('"').to_owned()
    }

    #[test]
    fn signatures_match_the_published_examples() {
        let target = "get /20160918/instances?availabilityDomain=Pjwf%3A%20PHX-AD-1&compartmentId=ocid1.compartment.oc1..aaaaaaaam3we6vgnherjq5q2idnccdflvjsnog7mlr6rtdb25gilchfeyjxa&displayName=TeamXInstances&volumeId=ocid1.volume.oc1.phx.abyhqljrgvttnlx73nmrwfaux7kcvzfs3s66izvxf2h4lgvyndsdsnoiwr5q";
        let (date, host) = (("date", "Thu, 05 Jan 2014 21:31:40 GMT"), ("host", "iaas.us-phoenix-1.oraclecloud.com"));
        assert_eq!(signature(&[date, ("(request-target)", target), host]), "GBas7grhyrhSKHP6AVIj/h5/Vp8bd/peM79H9Wv8kjoaCivujVXlpbKLjMPeDUhxkFIWtTtLBj3sUzaFj34XE6YZAHc9r2DmE4pMwOAy/kiITcZxa1oHPOeRheC0jP2dqbTll8fmTZVwKZOKHYPtrLJIJQHJjNvxFWeHQjMaR7M=");
        let body = [("content-length", "316"), ("content-type", "application/json"), ("x-content-sha256", "V9Z20UJTvkvpJ50flBzKE32+6m2zJjweHpDMX/U4Uy0=")];
        let all = [&[date, ("(request-target)", "post /20160918/volumeAttachments"), host], &body[..]].concat();
        assert_eq!(signature(&all), "Mje8vIDPlwIHmD/cTDwRxE7HaAvBg16JnVcsuqaNRim23fFPgQfLoOOxae6WqKb1uPjYEl0qIdazWaBy/Ml8DRhqlocMwoSXv0fbukP8J5N80LCmzT/FFBvIvTB91XuXI3hYfP9Zt1l7S6ieVadHUfqBedWH0itrtPJBgKmrWso=");
        assert_eq!(digest(b""), "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=");
    }

    #[test]
    fn the_profile_default_is_read() {
        let raw = "# comment\nregion=none\n[OTHER]\nregion=a\n[DEFAULT]\n region = eu-frankfurt-1 \n#user=x\npass_phrase=a=b # c\nuser=\n[THIRD]\nregion=b\n";
        assert_eq!(value(raw, "region").as_deref(), Some("eu-frankfurt-1"));
        assert_eq!(value(raw, "pass_phrase").as_deref(), Some("a=b # c"));
        assert_eq!((value(raw, "user"), value("", "user")), (None, None));
    }

    #[test]
    fn keys_with_a_passphrase_open() {
        use aes::cipher::BlockEncryptMut;
        let plain = STANDARD.decode(KEY.lines().filter(|line| !line.contains("KEY")).collect::<String>()).unwrap();
        let start = [7u8; 16];
        let locked = cbc::Encryptor::<aes::Aes256>::new_from_slices(&stretch("пароль".as_bytes(), &start[..8], 32), &start).unwrap().encrypt_padded_vec_mut::<Pkcs7>(&plain);
        let pem = format!("-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-256-CBC,{}\n\n{}\n-----END RSA PRIVATE KEY-----\n", "07".repeat(16), STANDARD.encode(locked));
        assert!(private_key(&pem, Some("пароль")).is_ok());
        assert!(private_key(&pem, Some("wrong")).unwrap_err().contains("pass_phrase"));
        assert!(private_key(&pem, None).unwrap_err().contains("no pass_phrase"));
        for bad in ["", "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----", "-----BEGIN RSA PRIVATE KEY-----\n***\n-----END RSA PRIVATE KEY-----"] {
            assert!(private_key(bad, None).is_err());
        }
        // MD5(password, salt), then MD5(that, password, salt), worked out with another program.
        assert_eq!(Some(stretch(b"password", &[0; 8], 32)), hex("997e59f2fb2e4aa92cd02faa13646986767ae0a298d88132ae55806c2dfad95c"));
        assert_eq!((hex("0aFF"), hex("0"), hex("zz")), (Some(vec![10, 255]), None, None));
    }
}
