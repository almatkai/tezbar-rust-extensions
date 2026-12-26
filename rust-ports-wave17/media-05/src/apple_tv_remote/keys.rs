//! The cryptography of pairing: the PIN proves itself with SRP, long-term keys sign, and every
//! connection gets fresh keys. HomeKit's scheme, which the Companion protocol uses as well.
use num_bigint::BigUint;
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305},
    agreement::{agree_ephemeral, EphemeralPrivateKey, UnparsedPublicKey as Point, X25519},
    digest::{digest, SHA512},
    hkdf::{KeyType, Salt, HKDF_SHA512},
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519},
};

pub const METHOD: u8 = 0;
pub const NAME: u8 = 1;
pub const SALT: u8 = 2;
pub const PUBLIC: u8 = 3;
pub const PROOF: u8 = 4;
pub const SEALED: u8 = 5;
pub const STEP: u8 = 6;
pub const ERROR: u8 = 7;
pub const SIGNATURE: u8 = 10;
const LABEL: u8 = 17;

const RANDOM: &str = "This computer gave no random numbers";

/// The 3072-bit group of RFC 5054. Its generator is 5.
const PRIME: &str = "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF0598DA48361C55D39A69163FA8FD24CF5F83655D23DCA3AD961C62F356208552BB9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E462E36CE3BE39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF6955817183995497CEA956AE515D2261898FA051015728E5A8AAAC42DAD33170D04507A33A85521ABDF1CBA64ECFB850458DBEF0A8AEA71575D060C7DB3970F85A6E1E4C7ABF5AE8CDB0933D71E8C94E04A25619DCEE3D2261AD2EE6BF12FFA06D98A0864D87602733EC86A64521F2B18177B200CBBE117577A615D6C770988C0BAD946E208E24FA074E5AB3143DB5BFCE0FD108E4B82D120A93AD2CAFFFFFFFFFFFFFFFF";
const WIDTH: usize = 384;

/// Tagged values one after another; longer ones are cut into pieces of 255 bytes.
pub fn write(entries: &[(u8, &[u8])]) -> Vec<u8> {
    let mut out = vec![];
    for (tag, value) in entries {
        for piece in value.chunks(255) {
            out.extend([*tag, u8::try_from(piece.len()).unwrap_or(255)]);
            out.extend(piece);
        }
    }
    out
}

/// The value of a tag, put together again.
pub fn read(bytes: &[u8], wanted: u8) -> Option<Vec<u8>> {
    let (mut rest, mut found) = (bytes, None);
    while let [tag, length, after @ ..] = rest {
        let value = after.get(..usize::from(*length))?;
        if *tag == wanted {
            found.get_or_insert_with(Vec::new).extend(value);
        }
        rest = after.get(value.len()..)?;
    }
    found
}

pub fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| RANDOM)?;
    Ok(bytes)
}

struct Width;

impl KeyType for Width {
    fn len(&self) -> usize {
        32
    }
}

/// A key for one purpose, from a shared secret.
pub fn derive(secret: &[u8], salt: &str, info: &str) -> [u8; 32] {
    let mut key = [0; 32];
    let info = [info.as_bytes()];
    let made = Salt::new(HKDF_SHA512, salt.as_bytes()).extract(secret);
    // 32 bytes are always within the limit, so this cannot fail.
    let _ = made.expand(&info, Width).and_then(|made| made.fill(&mut key));
    key
}

pub struct Cipher(LessSafeKey);

impl Cipher {
    pub fn new(key: &[u8; 32]) -> Result<Self, String> {
        UnboundKey::new(&CHACHA20_POLY1305, key).map(|key| Self(LessSafeKey::new(key))).map_err(|_| "The keys cannot be used".into())
    }

    pub fn seal(&self, nonce: [u8; 12], extra: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
        let mut data = data.to_vec();
        self.0.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(extra), &mut data).map_err(|_| "The message could not be encrypted")?;
        Ok(data)
    }

    pub fn open(&self, nonce: [u8; 12], extra: &[u8], data: &[u8]) -> Option<Vec<u8>> {
        let mut data = data.to_vec();
        let length = self.0.open_in_place(Nonce::assume_unique_for_key(nonce), Aad::from(extra), &mut data).ok()?.len();
        data.truncate(length);
        Some(data)
    }
}

/// The nonce of one step of pairing: its name.
fn step(name: &[u8; 8]) -> [u8; 12] {
    let mut nonce = [0; 12];
    nonce[4..].copy_from_slice(name);
    nonce
}

/// The nonce of the n-th message on a connection.
pub fn count(number: u64) -> [u8; 12] {
    let mut nonce = [0; 12];
    nonce[..8].copy_from_slice(&number.to_le_bytes());
    nonce
}

/// What pairing leaves behind: the key of the Apple TV, our own, and the names of both.
#[derive(Clone, PartialEq)]
pub struct Pairing {
    theirs: Vec<u8>,
    seed: Vec<u8>,
    device: Vec<u8>,
    pub client: Vec<u8>,
}

impl Pairing {
    pub fn text(&self) -> String {
        [&self.theirs, &self.seed, &self.device, &self.client].map(|part| crate::kit::hex(part)).join(":")
    }

    pub fn parse(text: &str) -> Option<Self> {
        let bytes = |part: &str| -> Option<Vec<u8>> {
            let digits: Option<Vec<u8>> = part.chars().map(|digit| digit.to_digit(16).and_then(|digit| u8::try_from(digit).ok())).collect();
            Some(digits?.chunks(2).map(|pair| pair.iter().fold(0, |sum, digit| (sum << 4) | digit)).collect())
        };
        let mut parts = text.split(':').map(bytes);
        let mut next = || parts.next().flatten();
        let pairing = Self { theirs: next()?, seed: next()?, device: next()?, client: next()? };
        (pairing.theirs.len() == 32 && pairing.seed.len() == 32).then_some(pairing)
    }
}

fn hash(parts: &[&[u8]]) -> Vec<u8> {
    digest(&SHA512, &parts.concat()).as_ref().to_vec()
}

/// A number as wide as the prime.
fn wide(number: &BigUint) -> Vec<u8> {
    let bytes = number.to_bytes_be();
    [vec![0; WIDTH.saturating_sub(bytes.len())], bytes].concat()
}

fn signer(seed: &[u8]) -> Result<Ed25519KeyPair, String> {
    Ed25519KeyPair::from_seed_unchecked(seed).map_err(|_| "The saved keys are damaged".into())
}

/// Pairing with a PIN, on our side.
pub struct Setup {
    /// Our public number, and the proof that we know the PIN.
    pub public: Vec<u8>,
    pub proof: Vec<u8>,
    /// Our name and key, encrypted. They are sent once the Apple TV accepted the proof.
    pub introduction: Vec<u8>,
    seed: [u8; 32],
    client: Vec<u8>,
    session: [u8; 32],
}

impl Setup {
    /// The answer to the salt and the public number of the Apple TV.
    pub fn prove(pin: &str, salt: &[u8], theirs: &[u8]) -> Result<Self, String> {
        let prime = BigUint::parse_bytes(PRIME.as_bytes(), 16).ok_or("The prime is damaged")?;
        let five = BigUint::from(5u8);
        let b = BigUint::from_bytes_be(theirs);
        if theirs.len() > WIDTH || &b % &prime == BigUint::default() || b >= prime {
            return Err("The Apple TV sent a number that cannot be right".into());
        }
        let theirs = wide(&b);
        let (mut secret, mut ours) = ([0u8; 32], vec![0u8]);
        // Devices disagree about leading zeros in this number, so one without them is used.
        while ours[0] == 0 {
            secret = random()?;
            ours = wide(&five.modpow(&BigUint::from_bytes_be(&secret), &prime));
        }
        let user = "Pair-Setup";
        let x = BigUint::from_bytes_be(&hash(&[salt, &hash(&[user.as_bytes(), b":", pin.as_bytes()])]));
        let k = BigUint::from_bytes_be(&hash(&[&wide(&prime), &wide(&five)]));
        let u = BigUint::from_bytes_be(&hash(&[&ours, &theirs]));
        let known = k * five.modpow(&x, &prime) % &prime;
        let shared = (b + &prime - known).modpow(&(BigUint::from_bytes_be(&secret) + u * x), &prime);
        let key = hash(&[&wide(&shared)]);
        let mixed: Vec<u8> = hash(&[&prime.to_bytes_be()]).iter().zip(hash(&[&[5]])).map(|(n, g)| n ^ g).collect();
        let proof = hash(&[&mixed, &hash(&[user.as_bytes()]), salt, &ours, &theirs, &key]);
        let (seed, client) = (random::<32>()?, uuid(random()?).into_bytes());
        let session = derive(&key, "Pair-Setup-Encrypt-Salt", "Pair-Setup-Encrypt-Info");
        let signing = derive(&key, "Pair-Setup-Controller-Sign-Salt", "Pair-Setup-Controller-Sign-Info");
        let pair = signer(&seed)?;
        let public = pair.public_key().as_ref();
        let signature = pair.sign(&[&signing[..], &client, public].concat());
        let label = super::opack::Op::map([("name", "Tezbar".into())]).encode();
        let whole = write(&[(NAME, &client), (PUBLIC, public), (SIGNATURE, signature.as_ref()), (LABEL, &label)]);
        let introduction = Cipher::new(&session)?.seal(step(b"PS-Msg05"), &[], &whole)?;
        Ok(Self { public: ours, proof, introduction, seed, client, session })
    }

    /// Reads the name and the key of the Apple TV from its last answer.
    pub fn finish(self, sealed: &[u8]) -> Result<Pairing, String> {
        let whole = Cipher::new(&self.session)?.open(step(b"PS-Msg06"), &[], sealed).ok_or("The last answer of the Apple TV could not be read")?;
        match (read(&whole, PUBLIC), read(&whole, NAME)) {
            (Some(theirs), Some(device)) if theirs.len() == 32 => Ok(Pairing { theirs, seed: self.seed.to_vec(), device, client: self.client }),
            _ => Err("The Apple TV did not send its key".into()),
        }
    }
}

fn uuid(mut bytes: [u8; 16]) -> String {
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = crate::kit::hex(&bytes);
    [&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-")
}

/// Proving on a new connection that both sides still have the keys from pairing.
pub struct Verify {
    secret: EphemeralPrivateKey,
    pub public: Vec<u8>,
}

/// The keys of one connection, and the message that proves who we are.
pub struct Verified {
    pub message: Vec<u8>,
    pub outgoing: Cipher,
    pub incoming: Cipher,
}

impl Verify {
    pub fn new() -> Result<Self, String> {
        let secret = EphemeralPrivateKey::generate(&X25519, &SystemRandom::new()).map_err(|_| RANDOM)?;
        let public = secret.compute_public_key().map_err(|_| RANDOM)?.as_ref().to_vec();
        Ok(Self { secret, public })
    }

    /// `None` when the device is not the one that was paired, or no longer knows us.
    pub fn answer(self, pairing: &Pairing, theirs: &[u8], sealed: &[u8]) -> Option<Verified> {
        let point = Point::new(&X25519, theirs);
        let secret = agree_ephemeral(self.secret, &point, <[u8]>::to_vec).ok()?;
        let cipher = Cipher::new(&derive(&secret, "Pair-Verify-Encrypt-Salt", "Pair-Verify-Encrypt-Info")).ok()?;
        let whole = cipher.open(step(b"PV-Msg02"), &[], sealed)?;
        let device = read(&whole, NAME)?;
        if device != pairing.device {
            return None;
        }
        let signed = [theirs, &device, &self.public].concat();
        UnparsedPublicKey::new(&ED25519, &pairing.theirs).verify(&signed, &read(&whole, SIGNATURE)?).ok()?;
        let signature = signer(&pairing.seed).ok()?.sign(&[&self.public[..], &pairing.client, theirs].concat());
        let message = cipher.seal(step(b"PV-Msg03"), &[], &write(&[(NAME, &pairing.client), (SIGNATURE, signature.as_ref())])).ok()?;
        let key = |info| Cipher::new(&derive(&secret, "", info)).ok();
        Some(Verified { message, outgoing: key("ClientEncrypt-main")?, incoming: key("ServerEncrypt-main")? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_values_are_cut_and_joined() {
        let long = vec![7; 384];
        let bytes = write(&[(STEP, &[3]), (PUBLIC, &long), (PROOF, &[1, 2])]);
        assert_eq!((bytes.len(), bytes[4]), (3 + 2 + 255 + 2 + 129 + 4, 255));
        assert_eq!((read(&bytes, PUBLIC), read(&bytes, PROOF), read(&bytes, ERROR)), (Some(long), Some(vec![1, 2]), None));
        assert_eq!(read(&bytes[..100], PUBLIC), None);
    }

    #[test]
    fn numbers_that_cannot_be_right_are_refused() {
        let prime = BigUint::parse_bytes(PRIME.as_bytes(), 16).unwrap();
        assert_eq!(prime.bits(), 3072);
        for bad in [vec![], vec![0; 384], prime.to_bytes_be(), vec![255; 500]] {
            assert!(Setup::prove("1234", &[1; 16], &bad).is_err());
        }
    }

    #[test]
    fn a_pairing_survives_being_saved() {
        let pairing = Pairing { theirs: vec![1; 32], seed: vec![0xab; 32], device: b"\xd0\x94-1".to_vec(), client: b"id".to_vec() };
        assert!(Pairing::parse(&pairing.text()).unwrap() == pairing);
        for bad in ["", "ab", "ab:cd:ef:01", &pairing.text().replace("ab", "zz"), &pairing.text().replace(':', "")] {
            assert!(Pairing::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn ids_have_the_usual_shape() {
        assert_eq!(uuid([0xff; 16]), "ffffffff-ffff-4fff-bfff-ffffffffffff");
    }
}
