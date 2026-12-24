use super::*;

pub async fn handle(ctx: &ExtensionContext, operation: &str, payload: &Value) -> CoreResult {
    if operation != RUN {
        return Ok(sdk::unchanged());
    }
    let (address, inbox) = mailbox(pref(payload, "mailservice"), &random_mailbox()?)?;
    effect(ctx, "open", &inbox).await?;
    effect(ctx, "copy", &address).await?;
    Ok(sdk::no_view(&format!("Copied {address} to clipboard")))
}

fn random_mailbox() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|_| "Could not generate a mailbox name")?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut result = String::with_capacity(36);
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            result.push('-');
        }
        use std::fmt::Write;
        write!(result, "{byte:02x}").expect("writing to a String cannot fail");
    }
    Ok(result)
}

fn mailbox(service: &str, name: &str) -> Result<(String, String), String> {
    match service {
        "" | "maildrop.cc" => Ok((
            format!("{name}@maildrop.cc"),
            format!("https://maildrop.cc/inbox/?mailbox={name}"),
        )),
        "harakirimail.com" => Ok((
            format!("{name}@harakirimail.com"),
            format!("https://harakirimail.com/inbox/{name}"),
        )),
        _ => Err("Unknown temporary email provider".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_mailbox_is_uuid_v4() {
        let name = random_mailbox().unwrap();
        assert_eq!(name.len(), 36);
        assert_eq!(&name[14..15], "4");
        assert!("89ab".contains(&name[19..20]));
        assert_ne!(name, random_mailbox().unwrap());
        assert!(mailbox("example.test", &name).is_err());
    }
}
