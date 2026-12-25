//! Address templates such as `https://example.com/{profile}` and the names that go into them.
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::web;
use url::Url;

pub const MARK: &str = "{profile}";

/// The template as an address, with a word in the place of the profile that is nowhere else in it.
fn parse(template: &str) -> Option<(Url, String)> {
    let mut word = "zzprofilezz".to_owned();
    while template.to_lowercase().contains(&word) {
        word.push('z');
    }
    Some((Url::parse(template.trim().replace(MARK, &word).as_str()).ok()?, word))
}

fn bare(host: &str) -> &str {
    ["www.", "m.", "app."].iter().find_map(|prefix| host.strip_prefix(prefix)).unwrap_or(host)
}

/// A profile without spaces around it and without the leading @.
pub fn clean(profile: &str) -> &str {
    profile.trim().trim_start_matches('@').trim()
}

/// On the AT Protocol a bare name is short for a name on the app's server.
pub fn complete(domain: Option<&str>, profile: &str) -> String {
    let name = clean(profile);
    match domain {
        Some(domain) if !name.is_empty() && !name.contains('.') => format!("{name}.{domain}"),
        _ => name.to_owned(),
    }
}

/// The address of a profile.
pub fn build(template: &str, profile: &str) -> Result<String, String> {
    let name = clean(profile);
    if name.is_empty() {
        return Err("Enter a profile".into());
    }
    web::safe_link(&template.trim().replace(MARK, &sdk::encode_component(name))).ok_or_else(|| "This profile does not make a valid address".into())
}

/// What is wrong with a template.
pub fn problem(template: &str) -> Option<&'static str> {
    if template.trim().is_empty() {
        return Some("Enter the URL template");
    }
    if !template.contains(MARK) {
        return Some("The URL template needs {profile} in the place of the username");
    }
    match parse(template) {
        None => Some("This is not a valid address. Example: https://example.com/{profile}"),
        Some((url, _)) if !matches!(url.scheme(), "http" | "https") => Some("The URL template has to start with http:// or https://"),
        Some(_) if build(template, "x").is_err() => Some("The URL template cannot contain a username or a password for the site"),
        Some(_) => None,
    }
}

/// The host whose icon stands for the site: `https://{profile}.substack.com` gives `substack.com`.
pub fn icon_host(template: &str) -> String {
    let Some((url, word)) = parse(template) else { return String::new() };
    let labels: Vec<&str> = url.host_str().unwrap_or_default().split('.').filter(|label| !label.contains(&word)).collect();
    let host = labels.join(".");
    host.strip_prefix("www.").unwrap_or(&host).to_owned()
}

/// Two templates with the same result here open the same profiles.
pub fn comparable(template: &str) -> String {
    let Some((url, word)) = parse(template) else { return template.trim().to_lowercase() };
    let mut path = url.path().to_owned();
    while path.contains("//") {
        path = path.replace("//", "/");
    }
    let port = url.port().map(|port| format!(":{port}")).unwrap_or_default();
    let query = url.query().map(|query| format!("?{query}")).unwrap_or_default();
    // Some sites keep the profile behind the #.
    let fragment = url.fragment().map(|fragment| format!("#{fragment}")).unwrap_or_default();
    let host = bare(url.host_str().unwrap_or_default());
    format!("https://{host}{port}{}{query}{fragment}", path.strip_suffix('/').unwrap_or(&path)).replace(&word, MARK)
}

/// Words joined by hyphens.
pub fn slug(text: &str) -> String {
    let words: Vec<String> = text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).map(str::to_ascii_lowercase).collect();
    words.join("-")
}

/// The id of a new app: its host and the first fixed part of the path.
/// `https://www.reddit.com/user/{profile}` gives `reddit-com-user`.
pub fn app_id(template: &str) -> String {
    let Some((url, word)) = parse(template) else { return String::new() };
    let host = bare(url.host_str().unwrap_or_default());
    let labels = host.split('.').filter(|label| !label.contains(&word));
    let first = url.path().split('/').find(|part| !part.is_empty() && !part.contains(&word));
    slug(&labels.chain(first).collect::<Vec<_>>().join("-"))
}

pub fn is_domain(value: &str) -> bool {
    let label = |label: &str| !label.is_empty() && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    value.contains('.') && value.split('.').all(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_become_addresses() {
        assert_eq!(build("https://www.threads.net/@{profile}", " @@anna "), Ok("https://www.threads.net/@anna".into()));
        assert_eq!(build("https://x.com/{profile}", "a/../b?c#д"), Ok("https://x.com/a%2F..%2Fb%3Fc%23%D0%B4".into()));
        for (template, name) in [("https://x.com/{profile}", " @ "), ("javascript:{profile}", "a"), ("https://{profile}.example.com", "a b"), ("x", "a")] {
            assert!(build(template, name).is_err(), "{template}");
        }
        let domain = Some("bsky.social");
        assert_eq!([complete(domain, "@anna"), complete(domain, "a.example"), complete(domain, " "), complete(None, "anna")], ["anna.bsky.social", "a.example", "", "anna"]);
    }

    #[test]
    fn templates_are_compared_and_named() {
        let same = comparable("https://example.com/{profile}");
        assert_eq!(same, "https://example.com/{profile}");
        for other in ["http://www.example.com//{profile}/", " https://m.example.com/{profile}"] {
            assert_eq!(comparable(other), same);
        }
        for other in ["https://example.com:81/{profile}", "https://example.com/?u={profile}", "https://example.com/#/u/{profile}"] {
            assert_ne!(comparable(other), same, "{other}");
        }
        assert_eq!(app_id("https://www.reddit.com/user/{profile}"), "reddit-com-user");
        assert_eq!(app_id("https://www.producthunt.com/@{profile}"), "producthunt-com");
        assert_eq!(app_id("https://{profile}.substack.com/"), "substack-com");
        assert_eq!((icon_host("https://{profile}.substack.com/"), icon_host("https://www.x.com/{profile}"), icon_host("?")), ("substack.com".into(), "x.com".into(), String::new()));
    }

    #[test]
    fn templates_are_checked() {
        for good in ["https://example.com/{profile}", "http://{profile}.example.com", "http://127.0.0.1:8080/u/{profile}"] {
            assert_eq!(problem(good), None, "{good}");
        }
        for bad in ["", "https://example.com/", "example.com/{profile}", "ftp://example.com/{profile}", "https://a:b@example.com/{profile}"] {
            assert!(problem(bad).is_some(), "{bad}");
        }
        assert!(is_domain("bsky.social") && !is_domain("social") && !is_domain("a..b") && !is_domain("a b.c") && !is_domain("пример.рф"));
    }
}
