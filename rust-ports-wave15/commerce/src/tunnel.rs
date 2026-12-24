//! The encrypted tunnel in front of the Subnoto API.
//!
//! The server speaks Oak's session protocol: two protobuf messages open a Noise `NN` session with
//! P-256, AES-256-GCM and SHA-256, then every request and answer travels as one encrypted message.
//! Requests are also signed with the user's key (RFC 9421, HMAC-SHA256).
//!
//! The server's proof that it runs in a hardware enclave is NOT checked here. The connection is
//! still protected by TLS and by the tunnel.
use crate::kit::{self, Fault};
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::{aead, agreement, digest, hmac, rand::SystemRandom};
use serde_json::Value;
use tezbar_port_kit::web;
use tokio::sync::Mutex;

const HOST: &str = "enclave.subnoto.com";
const PROTOCOL: &[u8] = b"Noise_NN_P256_AESGCM_SHA256";
const BLOCK: usize = 32;
const BROKEN: &str = "The secure connection to Subnoto could not be set up. Try again later.";

/// The open session is kept while the command runs.
static SESSION: Mutex<Option<Session>> = Mutex::const_new(None);

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    out.copy_from_slice(digest::digest(&digest::SHA256, data).as_ref());
    out
}

fn mac(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    out.copy_from_slice(hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data).as_ref());
    out
}

/// HKDF-SHA256 without info, giving two keys.
fn derive(salt: &[u8], input: &[u8]) -> ([u8; 32], [u8; 32]) {
    let secret = mac(salt, input);
    let first = mac(&secret, &[1]);
    let mut next = first.to_vec();
    next.push(2);
    (first, mac(&secret, &next))
}

fn cipher(key: &[u8; 32]) -> Option<aead::LessSafeKey> {
    Some(aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, key).ok()?))
}

fn seal(key: &[u8; 32], nonce: [u8; 12], context: &[u8], text: &[u8]) -> Option<Vec<u8>> {
    let mut data = text.to_vec();
    cipher(key)?.seal_in_place_append_tag(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::from(context), &mut data).ok()?;
    Some(data)
}

fn unseal(key: &[u8; 32], nonce: [u8; 12], context: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    let mut data = data.to_vec();
    let length = cipher(key)?.open_in_place(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::from(context), &mut data).ok()?.len();
    data.truncate(length);
    Some(data)
}

/// The state both sides mix their messages into.
struct Noise {
    hash: [u8; 32],
    chain: [u8; 32],
    key: [u8; 32],
    count: u32,
}

impl Noise {
    fn new() -> Self {
        let mut start = [0; 32];
        start[..PROTOCOL.len()].copy_from_slice(PROTOCOL);
        Self { hash: start, chain: start, key: [0; 32], count: 0 }
    }

    fn mix_hash(&mut self, data: &[u8]) {
        self.hash = sha256(&[&self.hash, data].concat());
    }

    fn mix_key(&mut self, data: &[u8]) {
        (self.chain, self.key) = derive(&self.chain, data);
        self.count = 0;
    }

    fn nonce(&mut self) -> [u8; 12] {
        let mut nonce = [0; 12];
        nonce[..4].copy_from_slice(&self.count.to_be_bytes());
        self.count += 1;
        nonce
    }

    fn encrypt(&mut self, text: &[u8]) -> Option<Vec<u8>> {
        let nonce = self.nonce();
        let sealed = seal(&self.key, nonce, &self.hash, text)?;
        self.mix_hash(&sealed);
        Some(sealed)
    }

    fn decrypt(&mut self, data: &[u8]) -> Option<Vec<u8>> {
        let nonce = self.nonce();
        let text = unseal(&self.key, nonce, &self.hash, data)?;
        self.mix_hash(data);
        Some(text)
    }
}

/// One protobuf field that holds bytes or another message.
fn field(number: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![number << 3 | 2];
    let mut length = body.len();
    while length > 127 {
        out.push((length & 127) as u8 | 128);
        length >>= 7;
    }
    out.push(length as u8);
    out.extend_from_slice(body);
    out
}

fn varint(data: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (first, rest) = data.split_first()?;
        *data = rest;
        value |= u64::from(first & 127) << shift;
        if first & 128 == 0 {
            return Some(value);
        }
    }
    None
}

/// The last field `number` that holds bytes, as protobuf wants it.
fn pick(mut data: &[u8], number: u64) -> Option<&[u8]> {
    let mut found = None;
    while !data.is_empty() {
        let tag = varint(&mut data)?;
        let length = match tag & 7 {
            0 => {
                varint(&mut data)?;
                continue;
            }
            1 => 8,
            2 => usize::try_from(varint(&mut data)?).ok()?,
            5 => 4,
            _ => return None,
        };
        let (body, rest) = data.split_at_checked(length)?;
        data = rest;
        if tag >> 3 == number && tag & 7 == 2 {
            found = Some(body);
        }
    }
    found
}

/// Zeros up to a multiple of 32, the last byte saying how many zeros came before it.
fn pad(text: &[u8]) -> Vec<u8> {
    let mut out = text.to_vec();
    out.resize((text.len() + 1).div_ceil(BLOCK) * BLOCK, 0);
    if let Some(last) = out.last_mut() {
        *last = ((BLOCK - 1) - text.len() % BLOCK) as u8;
    }
    out
}

fn unpad(mut data: Vec<u8>) -> Option<Vec<u8>> {
    let zeros = usize::from(*data.last()?);
    data.truncate(data.len().checked_sub(zeros + 1)?);
    Some(data)
}

struct Session {
    id: String,
    cookies: String,
    write: [u8; 32],
    read: [u8; 32],
    sent: u32,
}

/// The first message of a handshake, and what is needed to read the answer.
fn hello() -> Option<(Noise, agreement::EphemeralPrivateKey, Vec<u8>)> {
    let own = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &SystemRandom::new()).ok()?;
    let public = own.compute_public_key().ok()?;
    let mut noise = Noise::new();
    noise.mix_hash(&[0]);
    noise.mix_hash(public.as_ref());
    noise.mix_key(public.as_ref());
    let proof = noise.encrypt(&[])?;
    let message = [field(1, public.as_ref()), field(3, &proof)].concat();
    Some((noise, own, field(2, &field(1, &message))))
}

/// The keys to write and to read with.
fn finish(mut noise: Noise, own: agreement::EphemeralPrivateKey, answer: &[u8]) -> Option<([u8; 32], [u8; 32])> {
    let message = pick(pick(answer, 2)?, 1)?;
    let theirs = pick(message, 1)?;
    noise.mix_hash(theirs);
    noise.mix_key(theirs);
    let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, theirs);
    agreement::agree_ephemeral(own, &peer, |shared| noise.mix_key(shared)).ok()?;
    noise.decrypt(pick(message, 3)?)?.is_empty().then(|| derive(&noise.chain, &[]))
}

impl Session {
    async fn open() -> Result<Self, Fault> {
        let broken = || Fault::titled("No Secure Connection", BROKEN);
        let mut session = Self { id: String::new(), cookies: String::new(), write: [0; 32], read: [0; 32], sent: 0 };
        // Nothing is asked about the enclave and nothing is claimed about this side.
        let first = session.step(field(1, &[])).await?;
        if session.id.is_empty() || pick(&first, 1).is_none() {
            return Err(broken());
        }
        let (noise, own, message) = hello().ok_or_else(broken)?;
        let second = session.step(message).await?;
        (session.write, session.read) = finish(noise, own, &second).ok_or_else(broken)?;
        Ok(session)
    }

    async fn step(&mut self, message: Vec<u8>) -> Result<Vec<u8>, Fault> {
        let mut request = web::Request::new(reqwest::Method::POST, format!("https://{HOST}/tunnel/session")).body(web::Body::Bytes(message, "application/octet-stream".into()));
        if !self.id.is_empty() {
            request = request.header("X-Session-Id", self.id.as_str());
        }
        if !self.cookies.is_empty() {
            request = request.header("Cookie", self.cookies.as_str());
        }
        let reply = request.send().await?;
        if !reply.ok() {
            let title = if reply.status == 429 { "Too Many Requests" } else { "Subnoto Is Having Problems" };
            return Err(Fault::titled(title, format!("The secure connection was refused with HTTP {}. Try again later.", reply.status)));
        }
        if self.id.is_empty() {
            self.id = reply.header("x-session-id").unwrap_or_default().to_owned();
        }
        let fresh: Vec<&str> = reply.headers.get_all("set-cookie").iter().filter_map(|c| c.to_str().ok()?.split(';').next()).collect();
        if !fresh.is_empty() {
            self.cookies = fresh.join("; ");
        }
        Ok(reply.body)
    }

    fn seal(&mut self, text: &[u8]) -> Option<Vec<u8>> {
        // Zero is never used for a message.
        self.sent += 1;
        let mut nonce = [0; 12];
        nonce[8..].copy_from_slice(&self.sent.to_be_bytes());
        let sealed = seal(&self.write, nonce, &[], &pad(text))?;
        Some(field(3, &[field(1, &sealed), field(3, &nonce)].concat()))
    }

    fn unseal(&self, body: &[u8]) -> Option<Vec<u8>> {
        let message = pick(body, 3)?;
        let nonce = pick(message, 3)?.try_into().ok()?;
        unpad(unseal(&self.read, nonce, &[], pick(message, 1)?)?)
    }
}

pub struct Keys {
    access: String,
    secret: Vec<u8>,
}

impl Keys {
    pub fn new(access: &str, secret: &str) -> Result<Self, Fault> {
        let (access, secret) = (access.trim(), secret.trim());
        if access.is_empty() || secret.is_empty() {
            return Err(Fault::setup("Add Your API Keys", "Create an API key in the Subnoto settings and set its access key and secret key in the extension settings.", None));
        }
        // The key becomes part of a quoted header.
        let clean = access.bytes().all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\');
        let secret = decode_hex(secret).filter(|_| clean);
        let secret = secret.ok_or_else(|| Fault::setup("Check Your API Keys", "One of the Subnoto keys has the wrong form. Copy both again into the extension settings.", None))?;
        Ok(Self { access: access.to_owned(), secret })
    }

    fn sign(&self, body: &[u8], now: i64) -> Vec<(&'static str, String)> {
        let hash = STANDARD.encode(sha256(body));
        let content = format!("sha-256=:{hash}:");
        let params = format!(
            r#"("x-timestamp" "@authority" "content-type" "content-digest" "content-length");created={};keyid="{}";alg="hmac-sha256""#,
            now / 1000,
            self.access
        );
        let base = format!(
            "\"x-timestamp\": {now}\n\"@authority\": {HOST}\n\"content-type\": application/octet-stream\n\"content-digest\": {content}\n\"content-length\": {}\n\"@signature-params\": {params}",
            body.len()
        );
        vec![
            ("X-Timestamp", now.to_string()),
            ("Digest", format!("SHA-256={hash}")),
            ("Content-Digest", content),
            ("Signature-Input", format!("team={params}")),
            ("Signature", format!("team=:{}:", STANDARD.encode(mac(&self.secret, base.as_bytes())))),
        ]
    }

    /// Sends `body` through the tunnel. `mime` is set for anything but JSON. `change` marks a
    /// request that must not be repeated blindly.
    pub async fn post(&self, path: &str, body: &[u8], mime: Option<&str>, change: bool) -> Result<Value, Fault> {
        let mut slot = SESSION.lock().await;
        for attempt in 0..3 {
            // Taken out, so that a failure leaves no half-used session behind.
            let mut session = match slot.take() {
                Some(session) => session,
                None => Session::open().await?,
            };
            let sealed = session.seal(body).ok_or(BROKEN)?;
            let mut request = web::Request::new(reqwest::Method::POST, format!("https://{HOST}{path}")).header("X-Session-Id", session.id.as_str());
            for (name, value) in self.sign(&sealed, chrono::Utc::now().timestamp_millis()) {
                request = request.header(name, value);
            }
            if let Some(mime) = mime {
                request = request.header("X-Original-Content-Type", mime);
            }
            if !session.cookies.is_empty() {
                request = request.header("Cookie", session.cookies.as_str());
            }
            let request = request.body(web::Body::Bytes(sealed, "application/octet-stream".into())).timeout(if change { 180 } else { 20 });
            let mut reply = if change { kit::write(request).await? } else { request.send().await? };
            if reply.header("x-subnoto-encrypted-response") == Some("true") {
                reply.body = session.unseal(&reply.body).ok_or_else(|| Fault::titled("Unreadable Answer", "The answer from Subnoto could not be decrypted. Refresh and look before trying again."))?;
            }
            if reply.status == 401 && attempt < 2 {
                let said = reply.json().unwrap_or_default();
                let code = said["error"]["code"].as_str().or(said["code"].as_str()).unwrap_or_default();
                if code.starts_with("TUNNEL_") {
                    // The server forgot the session and did nothing. A new one is opened.
                    continue;
                }
            }
            *slot = Some(session);
            return kit::answer(reply, "Subnoto", "Check the access key and the secret key in the extension settings.");
        }
        Err(Fault::titled("No Secure Connection", BROKEN))
    }
}

fn decode_hex(raw: &str) -> Option<Vec<u8>> {
    if !raw.len().is_multiple_of(2) || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..raw.len()).step_by(2).map(|at| u8::from_str_radix(raw.get(at..at + 2)?, 16).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Values from the tests of the Oak project.
    #[test]
    fn noise_agrees_with_oak() {
        let mut noise = Noise::new();
        noise.mix_key(b"encryptAndHash");
        assert_eq!(noise.encrypt(b"plaintext").map(|c| hex(&c)).as_deref(), Some("7134cc2910f616a55807c422a682fa615382ca6ed049b8755d"));
        assert_eq!(hex(&noise.hash), "13334c68c25a7ccfc252a6b924d913390f9de381f3c1b3a2482ef15e5a1a69fc");
    }

    #[test]
    fn both_sides_get_the_same_keys() {
        let (noise, own, message) = hello().expect("a handshake");
        let theirs = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &SystemRandom::new()).expect("a key");
        let public = theirs.compute_public_key().expect("a public key");
        let client = pick(pick(pick(&message, 2).unwrap_or_default(), 1).unwrap_or_default(), 1).unwrap_or_default().to_vec();
        let mut server = Noise::new();
        for part in [&[0u8][..], &client] {
            server.mix_hash(part);
        }
        server.mix_key(&client);
        let proof = pick(pick(pick(&message, 2).unwrap_or_default(), 1).unwrap_or_default(), 3).unwrap_or_default().to_vec();
        assert_eq!(server.decrypt(&proof), Some(vec![]));
        server.mix_hash(public.as_ref());
        server.mix_key(public.as_ref());
        let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, client);
        agreement::agree_ephemeral(theirs, &peer, |shared| server.mix_key(shared)).expect("a shared secret");
        let sealed = server.encrypt(&[]).expect("a proof");
        let answer = field(2, &field(1, &[field(1, public.as_ref()), field(3, &sealed)].concat()));
        assert_eq!(finish(noise, own, &answer), Some(derive(&server.chain, &[])));
    }

    #[test]
    fn damaged_messages_are_refused() {
        let (noise, own, _) = hello().expect("a handshake");
        assert_eq!(finish(noise, own, &field(2, &field(1, &field(1, &[4; 65])))), None);
        for bad in [&[0x0a, 0xff][..], &[0x0a, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01], &[0x80], &[0x0b]] {
            assert_eq!(pick(bad, 1), None);
        }
        assert_eq!((unpad(vec![]), unpad(vec![9]), unpad(vec![0])), (None, None, Some(vec![])));
    }

    #[test]
    fn messages_survive_the_round_trip() {
        for size in [0, 1, 30, 31, 32, 63, 1000] {
            let text = vec![7; size];
            let padded = pad(&text);
            assert!(padded.len().is_multiple_of(BLOCK) && padded.len() > size);
            assert_eq!(unpad(padded).as_ref(), Some(&text));
            assert_eq!(pick(&[field(1, b"x"), field(3, &text)].concat(), 3), Some(&text[..]));
        }
        let mut session = Session { id: String::new(), cookies: String::new(), write: [1; 32], read: [1; 32], sent: 0 };
        let first = session.seal("привет".as_bytes()).unwrap_or_default();
        let second = session.seal("привет".as_bytes()).unwrap_or_default();
        assert_ne!(first, second);
        assert_eq!(session.unseal(&second).as_deref(), Some("привет".as_bytes()));
        assert_eq!(session.unseal(&first[..first.len() - 1]), None);
    }

    #[test]
    fn keys_are_checked() {
        assert!(Keys::new("access", "00ff").is_ok_and(|keys| keys.secret == [0, 255]));
        for (access, secret) in [("", "00"), ("a", ""), ("a", "0"), ("a", "zz"), ("a\"b", "00"), ("a", "яя")] {
            assert!(Keys::new(access, secret).is_err_and(|fault| fault.settings));
        }
    }
}
