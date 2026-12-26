//! What a certificate says, as sections of titled values.
use super::der::{self, Item, Reader, Result, BITS, BYTES, INTEGER, OID, SEQUENCE};
use base64::engine::{general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD}, DecodePaddingMode};
use base64::{alphabet, Engine};
use ring::digest;
use std::net::{Ipv4Addr, Ipv6Addr};

/// Longer texts are not a certificate or a chain.
const LONGEST: usize = 4 * 1024 * 1024;
/// Of the certificates in one text.
const MOST: usize = 100;

pub struct Value {
    pub title: String,
    pub shown: String,
    /// What is copied, when it differs from what is shown.
    pub copied: Option<String>,
}

pub struct Section {
    pub title: String,
    pub values: Vec<Value>,
}

pub struct Certificate {
    pub subject: String,
    pub until: i64,
    pub sections: Vec<Section>,
}

fn value(title: &str, shown: impl Into<String>) -> Value {
    Value { title: title.into(), shown: shown.into(), copied: None }
}

fn yes(value: bool) -> &'static str {
    if value { "Yes" } else { "No" }
}

const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const END: &str = "-----END CERTIFICATE-----";

fn base64(raw: &str) -> Option<Vec<u8>> {
    let engine = GeneralPurpose::new(&alphabet::STANDARD, GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent).with_decode_allow_trailing_bits(true));
    // Also the letters of base64url.
    let raw: String = raw.chars().filter(|c| !c.is_whitespace()).map(|c| match c { '-' => '+', '_' => '/', c => c }).collect();
    engine.decode(raw).ok().filter(|bytes| !bytes.is_empty())
}

fn hex(raw: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = raw.replace("0x", "").chars().filter(|c| !c.is_whitespace() && *c != ':').map(|c| c.to_digit(16).map(|digit| digit as u8)).collect::<Option<_>>()?;
    let (pairs, rest) = digits.as_chunks::<2>();
    (rest.is_empty() && !pairs.is_empty()).then(|| pairs.iter().map(|[high, low]| high << 4 | low).collect())
}

/// The certificates in a text: every PEM block, or the whole text as base64 or hex. A block that
/// cannot be decoded is an empty one.
pub fn blocks(raw: &str) -> Result<Vec<Vec<u8>>> {
    if raw.len() > LONGEST {
        return Err("The text is too long for a certificate.".into());
    }
    let (mut found, mut rest) = (vec![], raw);
    while let Some((_, after)) = rest.split_once(BEGIN) {
        let Some((body, after)) = after.split_once(END) else { break };
        found.push(base64(body).unwrap_or_default());
        rest = after;
        if found.len() >= MOST {
            break;
        }
    }
    if found.is_empty() {
        // Hex comes first, because its digits are also letters of base64.
        let whole = hex(raw).or_else(|| base64(raw)).filter(|bytes| bytes[0] == SEQUENCE);
        found.push(whole.ok_or("The text holds no certificate in PEM, base64 or hex form.")?);
    }
    Ok(found)
}

pub fn pem(der: &[u8]) -> String {
    let encoded = STANDARD.encode(der);
    let lines: Vec<&str> = encoded.as_bytes().chunks(64).map(|line| std::str::from_utf8(line).unwrap_or_default()).collect();
    format!("{BEGIN}\n{}\n{END}\n", lines.join("\n"))
}

fn attribute(oid: &str) -> &str {
    match oid {
        "2.5.4.3" => "CN",
        "2.5.4.4" => "SN",
        "2.5.4.5" => "serialNumber",
        "2.5.4.6" => "C",
        "2.5.4.7" => "L",
        "2.5.4.8" => "ST",
        "2.5.4.9" => "street",
        "2.5.4.10" => "O",
        "2.5.4.11" => "OU",
        "2.5.4.12" => "title",
        "2.5.4.15" => "businessCategory",
        "2.5.4.17" => "postalCode",
        "2.5.4.42" => "GN",
        "2.5.4.97" => "organizationIdentifier",
        "0.9.2342.19200300.100.1.1" => "UID",
        "0.9.2342.19200300.100.1.25" => "DC",
        "1.2.840.113549.1.9.1" => "emailAddress",
        "1.3.6.1.4.1.311.60.2.1.1" => "jurisdictionL",
        "1.3.6.1.4.1.311.60.2.1.2" => "jurisdictionST",
        "1.3.6.1.4.1.311.60.2.1.3" => "jurisdictionC",
        other => other,
    }
}

/// The parts of one step of a name. A comma or line break in a part cannot fake another part.
fn step(set: Item) -> Result<String> {
    let mut parts = vec![];
    for pair in set.inside().all()? {
        let mut pair = pair.inside();
        let (kind, value) = (pair.take(OID)?.oid()?, pair.next()?.ok_or("a name in it is damaged")?);
        let text: String = value.text().chars().flat_map(|c| match c {
            ',' | '+' | '=' | '\\' => vec!['\\', c],
            c if c.is_control() => vec!['\u{fffd}'],
            c => vec![c],
        }).collect();
        parts.push(format!("{}={text}", attribute(&kind)));
    }
    Ok(parts.join(" + "))
}

fn name(item: Item) -> Result<String> {
    let steps: Result<Vec<String>> = item.inside().all()?.into_iter().map(step).collect();
    Ok(steps?.join(", "))
}

fn address(bytes: &[u8]) -> String {
    match bytes.len() {
        4 => <[u8; 4]>::try_from(bytes).map(|ip| Ipv4Addr::from(ip).to_string()).unwrap_or_default(),
        16 => <[u8; 16]>::try_from(bytes).map(|ip| Ipv6Addr::from(ip).to_string()).unwrap_or_default(),
        _ => der::hex(bytes),
    }
}

/// Kind and value of a GeneralName.
fn general(item: &Item) -> Result<(&'static str, String)> {
    Ok(match item.tag {
        0xa0 => {
            let mut inside = item.inside();
            let (kind, value) = (inside.take(OID)?.oid()?, inside.next()?.and_then(|outer| outer.inside().next().ok().flatten()));
            ("Other Name", format!("{kind}: {}", value.map(|value| value.text()).unwrap_or_default()))
        }
        0x81 => ("Email", item.text()),
        0x82 => ("DNS", item.text()),
        0xa4 => ("Directory Name", name(item.inside().take(SEQUENCE)?)?),
        0x86 => ("URI", item.text()),
        0x87 => ("IP", address(item.body)),
        0x88 => ("Registered ID", item.oid()?),
        _ => ("Other", der::hex(item.body)),
    })
}

fn names(reader: Reader) -> Result<Vec<String>> {
    reader.all()?.iter().map(|item| general(item).map(|(kind, value)| format!("{kind}: {value}"))).collect()
}

/// Name and hash of a signature algorithm.
fn signature_algorithm(oid: &str) -> (&str, &str) {
    match oid {
        "1.2.840.113549.1.1.4" => ("RSA", "MD5"),
        "1.2.840.113549.1.1.5" => ("RSA", "SHA-1"),
        "1.2.840.113549.1.1.10" => ("RSA-PSS", ""),
        "1.2.840.113549.1.1.11" => ("RSA", "SHA-256"),
        "1.2.840.113549.1.1.12" => ("RSA", "SHA-384"),
        "1.2.840.113549.1.1.13" => ("RSA", "SHA-512"),
        "1.2.840.113549.1.1.14" => ("RSA", "SHA-224"),
        "1.2.840.10045.4.1" => ("ECDSA", "SHA-1"),
        "1.2.840.10045.4.3.1" => ("ECDSA", "SHA-224"),
        "1.2.840.10045.4.3.2" => ("ECDSA", "SHA-256"),
        "1.2.840.10045.4.3.3" => ("ECDSA", "SHA-384"),
        "1.2.840.10045.4.3.4" => ("ECDSA", "SHA-512"),
        "1.2.840.10040.4.3" => ("DSA", "SHA-1"),
        "1.3.101.112" => ("Ed25519", ""),
        "1.3.101.113" => ("Ed448", ""),
        "2.16.840.1.101.3.4.3.17" => ("ML-DSA-44", ""),
        "2.16.840.1.101.3.4.3.18" => ("ML-DSA-65", ""),
        "2.16.840.1.101.3.4.3.19" => ("ML-DSA-87", ""),
        other => (other, ""),
    }
}

fn hash_name(oid: &str) -> &str {
    match oid {
        "1.3.14.3.2.26" => "SHA-1",
        "2.16.840.1.101.3.4.2.1" => "SHA-256",
        "2.16.840.1.101.3.4.2.2" => "SHA-384",
        "2.16.840.1.101.3.4.2.3" => "SHA-512",
        other => other,
    }
}

fn signature(algorithm: Item, bits: Item) -> Result<Section> {
    let mut inside = algorithm.inside();
    let oid = inside.take(OID)?.oid()?;
    let (kind, hash) = signature_algorithm(&oid);
    let mut hash = hash.to_owned();
    if kind == "RSA-PSS" {
        // The hash is a parameter there; without one it is SHA-1.
        let found = inside.maybe(SEQUENCE)?.map(|given| given.inside().maybe(0xa0)).transpose()?.flatten();
        let found = found.map(|outer| outer.inside().take(SEQUENCE)?.inside().take(OID)?.oid()).transpose()?;
        hash = hash_name(found.as_deref().unwrap_or("1.3.14.3.2.26")).to_owned();
    }
    let mut values = vec![value("Algorithm", kind)];
    if !hash.is_empty() {
        values.push(value("Hash", hash));
    }
    values.push(value("Signature Value", der::hex(bits.bits()?.0)));
    Ok(Section { title: "Signature".into(), values })
}

fn curve(oid: &str) -> &str {
    match oid {
        "1.2.840.10045.3.1.7" => "P-256",
        "1.3.132.0.34" => "P-384",
        "1.3.132.0.35" => "P-521",
        "1.3.132.0.10" => "K-256",
        "1.3.36.3.3.2.8.1.1.7" => "brainpoolP256r1",
        "1.3.36.3.3.2.8.1.1.11" => "brainpoolP384r1",
        "1.3.36.3.3.2.8.1.1.13" => "brainpoolP512r1",
        other => other,
    }
}

fn public_key(info: Item) -> Result<Section> {
    let mut inside = info.inside();
    let (mut algorithm, bits) = (inside.take(SEQUENCE)?.inside(), inside.take(BITS)?.bits()?.0);
    let oid = algorithm.take(OID)?.oid()?;
    let mut values = vec![];
    match oid.as_str() {
        "1.2.840.113549.1.1.1" => {
            let mut key = Reader(bits).take(SEQUENCE)?.inside();
            let (modulus, exponent) = (key.take(INTEGER)?.number(), key.take(INTEGER)?.number());
            let length = modulus.first().map_or(0, |first| modulus.len() * 8 - first.leading_zeros() as usize);
            values.push(value("Algorithm", "RSA"));
            values.push(value("Modulus Length", format!("{length} bits")));
            let hexed = der::hex(exponent).replace(':', "");
            let hexed = format!("0x{}", if hexed.trim_start_matches('0').is_empty() { "0" } else { hexed.trim_start_matches('0') });
            values.push(value("Exponent", der::decimal(exponent).map_or(hexed.clone(), |number| format!("{number} ({hexed})"))));
        }
        "1.2.840.10045.2.1" => {
            values.push(value("Algorithm", "EC"));
            values.push(match algorithm.maybe(OID)? {
                Some(named) => value("Named Curve", curve(&named.oid()?)),
                None => value("Named Curve", "None: the curve has its own parameters"),
            });
        }
        other => values.push(value("Algorithm", signature_algorithm(other).0)),
    }
    values.push(value("Raw Key", der::hex(info.whole)));
    Ok(Section { title: "Public Key".into(), values })
}

fn extension_name(oid: &str) -> &str {
    match oid {
        "2.5.29.14" => "Subject Key Identifier",
        "2.5.29.15" => "Key Usage",
        "2.5.29.17" => "Subject Alternative Name",
        "2.5.29.18" => "Issuer Alternative Name",
        "2.5.29.19" => "Basic Constraints",
        "2.5.29.30" => "Name Constraints",
        "2.5.29.31" => "CRL Distribution Points",
        "2.5.29.32" => "Certificate Policies",
        "2.5.29.35" => "Authority Key Identifier",
        "2.5.29.37" => "Extended Key Usage",
        "1.3.6.1.5.5.7.1.1" => "Authority Information Access",
        "1.3.6.1.5.5.7.1.24" => "TLS Feature",
        "1.3.6.1.4.1.11129.2.4.2" => "Signed Certificate Timestamps",
        _ => "Unknown Extension",
    }
}

fn purpose(oid: &str) -> &str {
    match oid {
        "1.3.6.1.5.5.7.3.1" => "Server Authentication",
        "1.3.6.1.5.5.7.3.2" => "Client Authentication",
        "1.3.6.1.5.5.7.3.3" => "Code Signing",
        "1.3.6.1.5.5.7.3.4" => "Email Protection",
        "1.3.6.1.5.5.7.3.5" => "IPsec End System",
        "1.3.6.1.5.5.7.3.6" => "IPsec Tunnel",
        "1.3.6.1.5.5.7.3.7" => "IPsec User",
        "1.3.6.1.5.5.7.3.8" => "Time Stamping",
        "1.3.6.1.5.5.7.3.9" => "OCSP Signing",
        "2.5.29.37.0" => "Any Purpose",
        other => other,
    }
}

const USAGES: [&str; 9] = ["Digital Signature", "Non Repudiation", "Key Encipherment", "Data Encipherment", "Key Agreement", "Certificate Signing", "CRL Signing", "Encipher Only", "Decipher Only"];
const REASONS: [&str; 9] = ["Unused", "Key Compromise", "CA Compromise", "Affiliation Changed", "Superseded", "Cessation of Operation", "Certificate Hold", "Privilege Withdrawn", "AA Compromise"];

/// The names of the bits that are set.
fn flags(item: Item, names: &[&str]) -> Result<Vec<String>> {
    let (bytes, _) = item.bits()?;
    let set = |index: &usize| bytes.get(index / 8).is_some_and(|byte| byte & (0x80 >> (index % 8)) != 0);
    Ok((0..names.len()).filter(set).map(|index| names[index].to_owned()).collect())
}

fn distribution_point(point: Item, values: &mut Vec<Value>) -> Result<()> {
    for part in point.inside().all()? {
        match part.tag {
            0xa0 => {
                for inner in part.inside().all()? {
                    match inner.tag {
                        0xa0 => values.extend(names(inner.inside())?.into_iter().map(|name| value("Full Name", name))),
                        0xa1 => values.push(value("Relative Name", step(inner)?)),
                        _ => {}
                    }
                }
            }
            0x81 => {
                let reasons = Item { tag: BITS, ..part };
                values.push(value("Reasons", flags(reasons, &REASONS)?.join(", ")));
            }
            0xa2 => values.extend(names(part.inside())?.into_iter().map(|name| value("CRL Issuer", name))),
            _ => {}
        }
    }
    Ok(())
}

/// The content of an extension. `None` for one that is not known here.
fn content(oid: &str, body: &[u8]) -> Result<Option<Vec<Value>>> {
    let mut reader = Reader(body);
    let mut values = vec![];
    match oid {
        "2.5.29.14" => values.push(value("Key Identifier", der::hex(reader.take(BYTES)?.body))),
        "2.5.29.15" => {
            let item = reader.take(BITS)?;
            values.push(value("Usages", flags(item, &USAGES)?.join(", ")));
            values.push(value("Raw Value", der::hex(item.bits()?.0)));
        }
        "2.5.29.17" | "2.5.29.18" => {
            for item in reader.take(SEQUENCE)?.inside().all()? {
                let (kind, text) = general(&item)?;
                values.push(Value { copied: Some(text.clone()), ..value(kind, text) });
            }
        }
        "2.5.29.19" => {
            let mut inside = reader.take(SEQUENCE)?.inside();
            let authority = inside.maybe(1)?.is_some_and(|flag| flag.body.iter().any(|byte| *byte != 0));
            values.push(value("Certificate Authority", yes(authority)));
            if let Some(length) = inside.maybe(INTEGER)?.and_then(|item| item.small()) {
                values.push(value("Path Length", length.to_string()));
            }
        }
        "2.5.29.31" => {
            for point in reader.take(SEQUENCE)?.inside().all()? {
                distribution_point(point, &mut values)?;
            }
        }
        "2.5.29.32" => {
            for policy in reader.take(SEQUENCE)?.inside().all()? {
                values.push(value("Policy", policy.inside().take(OID)?.oid()?));
            }
        }
        "2.5.29.35" => {
            for part in reader.take(SEQUENCE)?.inside().all()? {
                match part.tag {
                    0x80 => values.push(value("Key Identifier", der::hex(part.body))),
                    0xa1 => values.extend(names(part.inside())?.into_iter().map(|name| value("Issuer", name))),
                    0x82 => values.push(value("Serial Number", der::hex(part.body))),
                    _ => {}
                }
            }
        }
        "2.5.29.37" => {
            for item in reader.take(SEQUENCE)?.inside().all()? {
                let oid = item.oid()?;
                values.push(Value { copied: Some(oid.clone()), ..value("Purpose", purpose(&oid)) });
            }
        }
        "1.3.6.1.5.5.7.1.1" => {
            for access in reader.take(SEQUENCE)?.inside().all()? {
                let mut access = access.inside();
                let method = access.take(OID)?.oid()?;
                let title = match method.as_str() {
                    "1.3.6.1.5.5.7.48.1" => "OCSP",
                    "1.3.6.1.5.5.7.48.2" => "CA Issuers",
                    "1.3.6.1.5.5.7.48.3" => "Time Stamping",
                    "1.3.6.1.5.5.7.48.5" => "CA Repository",
                    other => other,
                };
                let (_, place) = general(&access.next()?.ok_or("a part of it is missing")?)?;
                values.push(value(title, place));
            }
        }
        _ => return Ok(None),
    }
    Ok(Some(values))
}

fn extension(item: Item) -> Result<Section> {
    let mut inside = item.inside();
    let oid = inside.take(OID)?.oid()?;
    let critical = inside.maybe(1)?.is_some_and(|flag| flag.body.iter().any(|byte| *byte != 0));
    let body = inside.take(BYTES)?.body;
    let mut values = vec![value("Critical", yes(critical))];
    match content(&oid, body) {
        Ok(Some(found)) => values.extend(found),
        Ok(None) => values.push(Value { copied: Some(der::hex(body)), ..value("Content", "This extension is not decoded here. Copy gives its raw value.") }),
        // A damaged extension does not hide the rest of the certificate.
        Err(error) => values.push(Value { copied: Some(der::hex(body)), ..value("Content", format!("This extension cannot be read: {error}. Copy gives its raw value.")) }),
    }
    Ok(Section { title: format!("{} ({oid})", extension_name(&oid)), values })
}

fn moment(title: &str, at: i64) -> Value {
    let iso = chrono::DateTime::from_timestamp_millis(at).map(|at| at.format("%Y-%m-%dT%H:%M:%S.000Z").to_string());
    Value { copied: iso, ..value(title, crate::kit::clock(at)) }
}

fn read(der: &[u8]) -> Result<Certificate> {
    if der.is_empty() || der.len() > der::LARGEST {
        return Err("its content is not base64 or is too large".into());
    }
    let mut outer = Reader(der);
    let certificate = outer.take(SEQUENCE)?;
    let mut parts = certificate.inside();
    let (body, algorithm, bits) = (parts.take(SEQUENCE)?, parts.take(SEQUENCE)?, parts.take(BITS)?);
    let mut inside = body.inside();
    inside.maybe(0xa0)?;
    let serial = inside.take(INTEGER)?;
    inside.take(SEQUENCE)?;
    let issuer = name(inside.take(SEQUENCE)?)?;
    let mut validity = inside.take(SEQUENCE)?.inside();
    let mut time = || validity.next()?.ok_or("a part of it is missing")?.time();
    let (from, until) = (time()?, time()?);
    let subject = name(inside.take(SEQUENCE)?)?;
    let key = inside.take(SEQUENCE)?;
    let fingerprint = |how| der::hex(digest::digest(how, certificate.whole).as_ref());
    let general = vec![
        value("Subject", subject.as_str()),
        value("Issuer", issuer),
        value("Serial Number", der::hex(serial.body)),
        moment("Not Before", from),
        moment("Not After", until),
        value("SHA-1 Fingerprint", fingerprint(&digest::SHA1_FOR_LEGACY_USE_ONLY)),
        value("SHA-256 Fingerprint", fingerprint(&digest::SHA256)),
    ];
    let mut sections = vec![Section { title: "General".into(), values: general }, signature(algorithm, bits)?, public_key(key)?];
    let extensions = inside.all()?.into_iter().find(|item| item.tag == 0xa3);
    let extensions = extensions.map(|item| item.inside().take(SEQUENCE)?.inside().all()).transpose()?.unwrap_or_default();
    for item in &extensions {
        sections.push(extension(*item)?);
    }
    if extensions.is_empty() {
        sections.push(Section { title: "Extensions".into(), values: vec![value("Extensions", "No extensions found")] });
    }
    Ok(Certificate { subject, until, sections })
}

/// Reads one certificate.
pub fn parse(der: &[u8]) -> Result<Certificate> {
    read(der).map_err(|error| format!("The certificate cannot be read: {error}."))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SET: u8 = 0x31;

    fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        match body.len() {
            n @ 0..=127 => out.push(n as u8),
            n => out.extend([0x82, (n >> 8) as u8, n as u8]),
        }
        out.extend(body);
        out
    }

    fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
        tlv(SEQUENCE, &parts.concat())
    }

    fn oid(raw: &str) -> Vec<u8> {
        let numbers: Vec<u64> = raw.split('.').map(|part| part.parse().unwrap()).collect();
        let mut body = vec![];
        for number in std::iter::once(numbers[0] * 40 + numbers[1]).chain(numbers[2..].iter().copied()) {
            let mut group = vec![(number & 0x7f) as u8];
            let mut rest = number >> 7;
            while rest > 0 {
                group.push((rest & 0x7f) as u8 | 0x80);
                rest >>= 7;
            }
            group.reverse();
            body.extend(group);
        }
        tlv(OID, &body)
    }

    fn named(name: &str) -> Vec<u8> {
        seq(&[tlv(SET, &seq(&[oid("2.5.4.3"), tlv(0x0c, name.as_bytes())])), tlv(SET, &seq(&[oid("1.2.3.4"), tlv(0x13, b"x")]))])
    }

    fn ext(id: &str, critical: bool, body: Vec<u8>) -> Vec<u8> {
        let mut parts = vec![oid(id)];
        if critical {
            parts.push(tlv(1, &[0xff]));
        }
        parts.push(tlv(BYTES, &body));
        seq(&parts)
    }

    fn certificate(extensions: &[Vec<u8>]) -> Vec<u8> {
        let algorithm = seq(&[oid("1.2.840.113549.1.1.11"), tlv(5, &[])]);
        let rsa = seq(&[tlv(INTEGER, &[&[0, 0x80][..], &[1; 127]].concat()), tlv(INTEGER, &[1, 0, 1])]);
        let key = seq(&[seq(&[oid("1.2.840.113549.1.1.1"), tlv(5, &[])]), tlv(BITS, &[&[0][..], &rsa].concat())]);
        let mut parts = vec![
            tlv(0xa0, &tlv(INTEGER, &[2])),
            tlv(INTEGER, &[0, 0xab, 1]),
            algorithm.clone(),
            named("Издатель, CN=fake\n"),
            seq(&[tlv(0x17, b"260305120000Z"), tlv(0x18, b"20510305120000Z")]),
            named("a.example"),
            key,
        ];
        if !extensions.is_empty() {
            parts.push(tlv(0xa3, &seq(extensions)));
        }
        seq(&[seq(&parts), algorithm, tlv(BITS, &[0, 0xde, 0xad])])
    }

    fn rich() -> Vec<u8> {
        certificate(&[
            ext("2.5.29.19", true, seq(&[tlv(1, &[0xff]), tlv(INTEGER, &[3])])),
            ext("2.5.29.15", true, tlv(BITS, &[1, 0x86])),
            ext("2.5.29.37", false, seq(&[oid("1.3.6.1.5.5.7.3.1"), oid("2.5.29.37.0"), oid("1.2.3")])),
            ext("2.5.29.14", false, tlv(BYTES, &[1, 2])),
            ext("2.5.29.35", false, seq(&[tlv(0x80, &[3, 4]), tlv(0xa1, &tlv(0xa4, &named("Корень"))), tlv(0x82, &[9])])),
            ext("2.5.29.17", false, seq(&[tlv(0x82, b"a.example"), tlv(0x87, &[127, 0, 0, 1]), tlv(0x87, &[0; 16]), tlv(0x81, b"x@a.example"), tlv(0xa0, &[oid("1.2.3"), tlv(0xa0, &tlv(0x0c, b"other"))].concat())])),
            ext("2.5.29.32", false, seq(&[seq(&[oid("2.23.140.1.2.1")])])),
            ext("2.5.29.31", false, seq(&[seq(&[tlv(0xa0, &tlv(0xa0, &tlv(0x86, b"http://crl.example/a"))), tlv(0x81, &[0, 0x60]), tlv(0xa2, &tlv(0x82, b"crl.example"))])])),
            ext("1.3.6.1.5.5.7.1.1", false, seq(&[seq(&[oid("1.3.6.1.5.5.7.48.1"), tlv(0x86, b"http://ocsp.example")])])),
            ext("1.3.6.1.4.1.11129.2.4.2", false, tlv(BYTES, &[1])),
            ext("2.5.29.30", false, vec![0x30, 0x55]),
            ext("2.5.29.14", false, vec![0x30, 0x55]),
        ])
    }

    fn found<'a>(certificate: &'a Certificate, section: &str, title: &str) -> Vec<&'a str> {
        let sections = certificate.sections.iter().filter(|one| one.title.starts_with(section));
        sections.flat_map(|one| &one.values).filter(|value| value.title == title).map(|value| value.shown.as_str()).collect()
    }

    #[test]
    fn every_part_is_found() {
        let read = parse(&rich()).unwrap();
        assert_eq!(read.subject, "CN=a.example, 1.2.3.4=x");
        for (section, title, wanted) in [
            ("General", "Issuer", vec!["CN=Издатель\\, CN\\=fake\u{fffd}, 1.2.3.4=x"]),
            ("General", "Serial Number", vec!["00:AB:01"]),
            ("Signature", "Hash", vec!["SHA-256"]),
            ("Signature", "Signature Value", vec!["DE:AD"]),
            ("Public Key", "Modulus Length", vec!["1024 bits"]),
            ("Public Key", "Exponent", vec!["65537 (0x10001)"]),
            ("Basic", "Critical", vec!["Yes"]),
            ("Basic", "Certificate Authority", vec!["Yes"]),
            ("Basic", "Path Length", vec!["3"]),
            ("Key Usage", "Usages", vec!["Digital Signature, Certificate Signing, CRL Signing"]),
            ("Extended", "Purpose", vec!["Server Authentication", "Any Purpose", "1.2.3"]),
            ("Authority Key", "Issuer", vec!["Directory Name: CN=Корень, 1.2.3.4=x"]),
            ("Authority Key", "Serial Number", vec!["09"]),
            ("Subject Alt", "DNS", vec!["a.example"]),
            ("Subject Alt", "IP", vec!["127.0.0.1", "::"]),
            ("Subject Alt", "Other Name", vec!["1.2.3: other"]),
            ("Certificate Pol", "Policy", vec!["2.23.140.1.2.1"]),
            ("CRL", "Full Name", vec!["URI: http://crl.example/a"]),
            ("CRL", "Reasons", vec!["Key Compromise, CA Compromise"]),
            ("CRL", "CRL Issuer", vec!["DNS: crl.example"]),
            ("Authority Info", "OCSP", vec!["http://ocsp.example"]),
            ("Signed Cert", "Content", vec!["This extension is not decoded here. Copy gives its raw value."]),
        ] {
            assert_eq!(found(&read, section, title), wanted, "{section} {title}");
        }
        assert!(found(&read, "Subject Key", "Content")[0].contains("cannot be read"));
        assert_eq!(found(&parse(&certificate(&[])).unwrap(), "Extensions", "Extensions"), ["No extensions found"]);
    }

    #[test]
    fn damaged_certificates_are_refused_without_a_panic() {
        let good = rich();
        for end in 0..good.len() {
            assert!(parse(&good[..end]).is_err(), "{end}");
        }
        for place in 0..good.len() {
            for byte in [0x00, 0x1f, 0x30, 0x80, 0x84, 0xff] {
                let mut bad = good.clone();
                bad[place] = byte;
                let _ = parse(&bad);
            }
        }
        assert!(parse(&vec![0x30; der::LARGEST + 1]).is_err());
    }

    #[test]
    fn certificates_are_found_in_any_text() {
        let der = certificate(&[]);
        let armored = pem(&der);
        assert!(armored.lines().all(|line| line.len() <= 64));
        assert_eq!(blocks(&format!("before {armored} between\n{} after", armored.replace('\n', "\r\n"))).unwrap(), [der.clone(), der.clone()]);
        let body: String = armored.lines().filter(|line| !line.starts_with('-')).collect();
        let url = body.replace('+', "-").replace('/', "_");
        for whole in [body.clone(), url.trim_end_matches('=').into(), der::hex(&der), der::hex(&der).replace(':', "").to_lowercase()] {
            assert_eq!(blocks(&whole).unwrap(), [der.clone()], "{}", &whole[..20]);
        }
        assert_eq!(blocks("-----BEGIN CERTIFICATE-----\n!!\n-----END CERTIFICATE-----").unwrap(), [Vec::<u8>::new()]);
        for bad in ["", "Привет", "abcd", "-----BEGIN CERTIFICATE-----"] {
            assert!(blocks(bad).is_err(), "{bad}");
        }
    }
}
