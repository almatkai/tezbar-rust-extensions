use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD},
    Engine,
};
use jsonwebtoken::{crypto, Algorithm, DecodingKey, EncodingKey};
use serde_json::Value;

const MAX_SEGMENT: usize = 128 * 1024;

pub struct Token<'a> {
    pub header: Value,
    pub payload: Value,
    message: &'a str,
    signature: &'a str,
}

fn object(bytes: &[u8], label: &str) -> Result<Value, String> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|_| format!("{label} is not valid JSON"))?;
    if !value.is_object() {
        return Err(format!("{label} must be a JSON object"));
    }
    Ok(value)
}

pub fn from_compact(input: &str) -> Result<Token<'_>, String> {
    let input = input.trim();
    let (message, signature) = input
        .rsplit_once('.')
        .ok_or("Expected three JWT segments")?;
    let (header, payload) = message
        .split_once('.')
        .ok_or("Expected three JWT segments")?;
    if header.len() > MAX_SEGMENT || payload.len() > MAX_SEGMENT || signature.len() > 8192 {
        return Err("JWT is too large".into());
    }
    let decode = |segment, label| {
        URL_SAFE_NO_PAD
            .decode(segment)
            .map_err(|_| format!("{label} is not Base64URL"))
            .and_then(|bytes| object(&bytes, label))
    };
    if !signature
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
    {
        return Err("Signature is not Base64URL".into());
    }
    Ok(Token {
        header: decode(header, "Header")?,
        payload: decode(payload, "Payload")?,
        message,
        signature,
    })
}

fn algorithm(header: &Value) -> Result<Option<Algorithm>, String> {
    if header["b64"] == false || !header["crit"].is_null() {
        return Err("Critical headers and detached payloads are unsupported".into());
    }
    let name = header["alg"].as_str().ok_or("Header must specify alg")?;
    if name == "none" {
        return Ok(None);
    }
    let algorithm: Algorithm = name
        .parse()
        .map_err(|_| "Unsupported signature algorithm")?;
    if algorithm == Algorithm::EdDSA {
        return Err("Unsupported signature algorithm".into());
    }
    Ok(Some(algorithm))
}

fn secret(value: &str, base64: bool, algorithm: Algorithm) -> Result<Vec<u8>, String> {
    if value.len() > 64 * 1024 {
        return Err("The HMAC secret is too large".into());
    }
    let bytes = if base64 {
        STANDARD
            .decode(value.trim())
            .or_else(|_| URL_SAFE.decode(value.trim()))
            .or_else(|_| URL_SAFE_NO_PAD.decode(value.trim()))
            .map_err(|_| "The HMAC secret is not valid Base64")?
    } else {
        value.as_bytes().to_vec()
    };
    let length = match algorithm {
        Algorithm::HS256 => 32,
        Algorithm::HS384 => 48,
        Algorithm::HS512 => 64,
        _ => unreachable!(),
    };
    if bytes.len() < length {
        return Err(format!(
            "The selected HMAC algorithm needs at least {length} key bytes"
        ));
    }
    Ok(bytes)
}

fn hmac(algorithm: Algorithm) -> bool {
    matches!(
        algorithm,
        Algorithm::HS256 | Algorithm::HS384 | Algorithm::HS512
    )
}

fn elliptic(algorithm: Algorithm) -> bool {
    matches!(algorithm, Algorithm::ES256 | Algorithm::ES384)
}

pub fn verify(token: &Token<'_>, data: &Value) -> Result<&'static str, String> {
    let Some(algorithm) = algorithm(&token.header)? else {
        return if token.signature.is_empty() {
            Ok("Unsigned token")
        } else {
            Err("An unsigned JWT has a signature".into())
        };
    };
    if token.signature.is_empty() {
        return Err("JWT is missing its signature".into());
    }
    let secret_text = data["secret"].as_str().unwrap_or_default();
    let pem = data["publicKey"].as_str().unwrap_or_default().trim();
    let key = if hmac(algorithm) {
        if secret_text.is_empty() {
            return Ok("Signature unchecked. Enter an HMAC secret.");
        }
        DecodingKey::from_secret(&secret(
            secret_text,
            data["secretBase64"] == true,
            algorithm,
        )?)
    } else if pem.is_empty() {
        return Ok("Signature unchecked. Enter a PEM public key.");
    } else {
        let result = if elliptic(algorithm) {
            DecodingKey::from_ec_pem(pem.as_bytes())
        } else {
            DecodingKey::from_rsa_pem(pem.as_bytes())
        };
        result.map_err(|_| "Could not read the PEM public key for this algorithm")?
    };
    match crypto::verify(token.signature, token.message.as_bytes(), &key, algorithm) {
        Ok(true) => Ok("Signature valid"),
        _ => Ok("Signature invalid"),
    }
}

pub fn sign(header_text: &str, payload_text: &str, data: &Value) -> Result<String, String> {
    if header_text.len() > MAX_SEGMENT / 2 || payload_text.len() > MAX_SEGMENT / 2 {
        return Err("JWT input is too large".into());
    }
    let header = object(header_text.as_bytes(), "Header")?;
    let payload = object(payload_text.as_bytes(), "Payload")?;
    let message = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(payload.to_string())
    );
    let Some(algorithm) = algorithm(&header)? else {
        return Ok(format!("{message}."));
    };
    let key = if hmac(algorithm) {
        let secret_text = data["secret"].as_str().unwrap_or_default();
        EncodingKey::from_secret(&secret(
            secret_text,
            data["secretBase64"] == true,
            algorithm,
        )?)
    } else {
        let pem = data["privateKey"].as_str().unwrap_or_default().trim();
        if pem.is_empty() {
            return Err("Enter a PEM private key to sign this algorithm".into());
        }
        let result = if elliptic(algorithm) {
            EncodingKey::from_ec_pem(pem.as_bytes())
        } else {
            EncodingKey::from_rsa_pem(pem.as_bytes())
        };
        result.map_err(|_| "Could not read the PEM private key for this algorithm")?
    };
    let signature = crypto::sign(message.as_bytes(), &key, algorithm)
        .map_err(|_| "Could not sign the JWT with this key")?;
    Ok(format!("{message}.{signature}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn signs_with_the_header_algorithm_and_validates_integrity() {
        let keys = json!({"secret":"x".repeat(64)});
        for algorithm in ["HS256", "HS384", "HS512"] {
            let header = json!({"alg":algorithm,"custom":"kept"});
            let raw = sign(&header.to_string(), r#"{"sub":"fixture"}"#, &keys).unwrap();
            let decoded = from_compact(&raw).unwrap();
            assert_eq!(decoded.header, header);
            assert_eq!(decoded.payload["sub"], "fixture");
            assert_eq!(verify(&decoded, &keys).unwrap(), "Signature valid");
            assert_eq!(
                verify(&decoded, &json!({"secret":"y".repeat(64)})).unwrap(),
                "Signature invalid"
            );
        }
    }

    #[test]
    fn unsigned_is_explicit_and_critical_headers_are_rejected() {
        let raw = sign(r#"{"alg":"none"}"#, r#"{"sub":"fixture"}"#, &Value::Null).unwrap();
        assert_eq!(
            verify(&from_compact(&raw).unwrap(), &Value::Null).unwrap(),
            "Unsigned token"
        );
        assert!(sign(
            r#"{"alg":"HS256","crit":["b64"],"b64":false}"#,
            "{}",
            &Value::Null
        )
        .is_err());
        assert!(from_compact("a.b.c.d").is_err());
        assert!(sign(r#"{"alg":"HS256"}"#, "{}", &json!({"secret":"short"})).is_err());
    }
}
