//! People in the Windows domain (Active Directory) of the signed-in user.
//!
//! Windows' own PowerShell asks the directory. The script never changes: what to look for goes
//! in through an environment variable, escaped for the directory's filter language.
use crate::process::Call;
use crate::{kit, places};
use base64::Engine;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const FILTER: &str = "TEZBAR_DOMAIN_FILTER";
const LEAST: usize = 3;
/// Photos are sent inside the view, which has a size limit.
const PHOTO_ROOM: usize = 1_200_000;
const NOT_JOINED: &str = "not joined";

const SCRIPT: &str = r#"
$ProgressPreference = 'SilentlyContinue'
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false
try { $domain = [System.DirectoryServices.ActiveDirectory.Domain]::GetCurrentDomain() }
catch { '{"error":"not joined"}'; exit 0 }
try {
  $root = New-Object System.DirectoryServices.DirectoryEntry("LDAP://$($domain.PdcRoleOwner.Name)")
  $filter = $env:TEZBAR_DOMAIN_FILTER
  if (-not $filter) {
    $me = [Environment]::UserName.Replace('\', '\5c').Replace('*', '\2a').Replace('(', '\28').Replace(')', '\29')
    $filter = "(&(objectCategory=person)(objectClass=user)(samaccountname=$me))"
  }
  $search = New-Object System.DirectoryServices.DirectorySearcher($root, $filter)
  $search.SizeLimit = 100
  $search.ClientTimeout = [TimeSpan]::FromSeconds(40)
  $fields = 'displayname','mail','telephonenumber','samaccountname','department','title','employeenumber','mobile','company',
            'pwdlastset','thumbnailphoto','whencreated','useraccountcontrol','msds-userpasswordexpirytimecomputed'
  foreach ($field in $fields) { [void]$search.PropertiesToLoad.Add($field) }
  $people = @(foreach ($found in $search.FindAll()) {
    $person = @{ path = $found.Path }
    foreach ($field in $fields) {
      $values = $found.Properties[$field]
      if ($values -and $values.Count -gt 0) {
        $value = $values[0]
        if ($value -is [byte[]]) { $value = [Convert]::ToBase64String($value) }
        elseif ($value -is [DateTime]) { $value = ([DateTimeOffset]$value).ToUnixTimeSeconds() }
        $person[$field.Replace('msds-userpasswordexpirytimecomputed', 'expires')] = "$value"
      }
    }
    $person
  })
  $age = ''
  try {
    $policy = New-Object System.DirectoryServices.DirectorySearcher($root, '(objectClass=domainDNS)')
    $policy.SearchScope = 'Base'
    [void]$policy.PropertiesToLoad.Add('maxpwdage')
    $age = "$($policy.FindOne().Properties['maxpwdage'][0])"
  } catch { }
  ConvertTo-Json -Compress -Depth 4 @{ people = $people; maxage = $age }
} catch {
  ConvertTo-Json -Compress @{ error = "$($_.Exception.Message)" }
}
"#;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
struct Person {
    path: String,
    displayname: String,
    mail: String,
    telephonenumber: String,
    samaccountname: String,
    department: String,
    title: String,
    employeenumber: String,
    mobile: String,
    company: String,
    pwdlastset: String,
    thumbnailphoto: String,
    whencreated: String,
    useraccountcontrol: String,
    expires: String,
}

/// Text inside a directory filter (RFC 4515), so that it cannot end the filter it is part of.
fn escaped(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\5c"),
            '*' => out.push_str("\\2a"),
            '(' => out.push_str("\\28"),
            ')' => out.push_str("\\29"),
            '\0' => out.push_str("\\00"),
            c => out.push(c),
        }
    }
    out
}

/// People with a mail address and an active account whose name, user name or address matches.
fn search_filter(query: &str) -> String {
    let word = escaped(query);
    format!(
        "(&(objectCategory=person)(objectClass=user)(mail=*)(!(userAccountControl:1.2.840.113556.1.4.803:=2))\
         (|(cn=*{word}*)(displayName=*{word}*)(samaccountname=*{word}*)(mail=*{word}*)))"
    )
}

fn answer(text: &str) -> Result<(Vec<Person>, i64), String> {
    let start = text.find('{').ok_or("Windows did not answer the question about the domain")?;
    let reply: Value = serde_json::from_str(text[start..].trim()).map_err(|_| "The answer of the domain could not be read")?;
    if let Some(reason) = reply["error"].as_str() {
        return Err(if reason == NOT_JOINED { NOT_JOINED.into() } else { ui::clean_line(reason, 300) });
    }
    // PowerShell writes a list of one as the thing itself.
    let list = match &reply["people"] {
        Value::Array(list) => list.clone(),
        one @ Value::Object(_) => vec![one.clone()],
        _ => vec![],
    };
    let people = list.into_iter().filter_map(|person| serde_json::from_value(person).ok()).collect();
    Ok((people, ui::text(&reply, "maxage").trim().parse().unwrap_or(0)))
}

async fn ask(filter: &str) -> Result<(Vec<Person>, i64), String> {
    let program = places::program("powershell").ok_or("Windows PowerShell was not found")?;
    let bytes: Vec<u8> = SCRIPT.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let script = base64::engine::general_purpose::STANDARD.encode(bytes);
    let call = Call::new(&program, ["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand", &script]);
    let done = call.variable(FILTER, filter).seconds(60).keep(24 * 1024 * 1024).run().await?;
    if !done.success {
        return Err("Windows PowerShell could not ask the domain".into());
    }
    answer(&done.text())
}

/// A moment that Windows counts in steps of 100 ns since 1601. Zero and the largest number mean
/// "never".
fn moment(ticks: &str) -> Option<DateTime<Utc>> {
    let ticks: i64 = ticks.trim().parse().ok()?;
    if ticks <= 0 || ticks == i64::MAX {
        return None;
    }
    DateTime::from_timestamp_millis((ticks - 116_444_736_000_000_000) / 10_000)
}

#[derive(Debug, PartialEq)]
enum Expiry {
    Unknown,
    Never,
    AtNextSignIn,
    On(DateTime<Utc>),
}

/// When the password ends: the directory's own answer, or the date it was set plus the
/// domain's longest age, which is a negative number of 100 ns steps.
fn expiry(person: &Person, longest: i64) -> Expiry {
    let control: u64 = person.useraccountcontrol.parse().unwrap_or(0);
    if control & 0x10000 != 0 || person.expires == i64::MAX.to_string() {
        return Expiry::Never;
    }
    if person.pwdlastset == "0" {
        return Expiry::AtNextSignIn;
    }
    if let Some(date) = moment(&person.expires) {
        return Expiry::On(date);
    }
    match (moment(&person.pwdlastset), longest) {
        (Some(_), i64::MIN) => Expiry::Never,
        (Some(set), i64::MIN..=-1) => {
            let age = chrono::TimeDelta::milliseconds(longest.saturating_neg() / 10_000);
            set.checked_add_signed(age).map_or(Expiry::Unknown, Expiry::On)
        }
        _ => Expiry::Unknown,
    }
}

fn expiry_notes(expiry: &Expiry, now: DateTime<Utc>) -> Option<Vec<String>> {
    Some(match expiry {
        Expiry::Unknown => return None,
        Expiry::Never => vec!["Never".into()],
        Expiry::AtNextSignIn => vec!["Must be changed at the next sign-in".into()],
        Expiry::On(date) => {
            let day = date.with_timezone(&chrono::Local).format("%Y-%m-%d");
            let days = (*date - now).num_days();
            if *date <= now {
                vec!["Expired".into(), day.to_string()]
            } else {
                let soon = if days < 30 { "Expires soon" } else { "" };
                vec![soon.into(), format!("{day} (in {})", kit::plural(days as usize, "day", "days"))]
            }
        }
    })
}

fn failed(state: &mut Value, reason: &str) -> Value {
    let mut view = View::default();
    let again = view.action("Refresh", "reload", Value::Null);
    let (title, detail) = if reason == NOT_JOINED {
        ("No Windows domain", "This account does not belong to a domain, or its network cannot be reached. Connect to the company network, then refresh.")
    } else {
        ("The domain did not answer", reason)
    };
    let row = kit::nothing(title, detail, &[again]);
    view.finish(state, "Windows Domain", kit::list("", vec![row], &[]))
}

/// The facts about a person that can be copied.
fn facts(person: &Person) -> [(&'static str, &str); 10] {
    [
        ("Username", &person.samaccountname),
        ("Name", &person.displayname),
        ("Email", &person.mail),
        ("Title", &person.title),
        ("Company", &person.company),
        ("Department", &person.department),
        ("Phone", &person.telephonenumber),
        ("Mobile", &person.mobile),
        ("Employee Number", &person.employeenumber),
        ("LDAP Path", &person.path),
    ]
}

async fn my_user(state: &mut Value) -> Value {
    let (people, longest) = match ask("").await {
        Ok(found) => found,
        Err(reason) => return failed(state, &reason),
    };
    let Some(person) = people.first() else { return failed(state, "Your account was not found in the domain.") };
    let mut view = View::default();
    let again = view.action("Refresh", "reload", Value::Null);
    let mut rows = vec![];
    for (title, text) in facts(person).into_iter().filter(|(title, text)| !text.is_empty() && *title != "LDAP Path") {
        let copy = view.action(&format!("Copy {title}"), "copy", text);
        rows.push(kit::row(title, title, "", json!("Person"), &[text], vec![copy, again.clone()]));
    }
    let dated = |title: &str, date: DateTime<Utc>, again: &str| {
        let mut row = kit::row(title, title, "", json!("Calendar"), &[], vec![again.to_owned()]);
        row["props"]["accessories"] = json!([{"date": date.to_rfc3339_opts(SecondsFormat::Secs, true)}]);
        row
    };
    if let Some(date) = person.whencreated.parse().ok().and_then(|s| DateTime::from_timestamp(s, 0)) {
        rows.push(dated("Account Created", date, &again));
    }
    let mut password = vec![];
    if let Some(notes) = expiry_notes(&expiry(person, longest), Utc::now()) {
        let notes: Vec<&str> = notes.iter().map(String::as_str).collect();
        password.push(kit::row("expires", "Password Expires", "", json!("Clock"), &notes, vec![again.clone()]));
    }
    if let Some(date) = moment(&person.pwdlastset) {
        password.push(dated("Password Last Set", date, &again));
    }
    let mut sections = vec![ui::section("Account", rows)];
    if !password.is_empty() {
        sections.push(ui::section("Password", password));
    }
    let mut root = kit::list("Filter", sections, &[]);
    // Few rows and one screen: the app's own search is enough here.
    root["props"]["filtering"] = json!(true);
    root["props"]["__hasServerSearch"] = json!(false);
    view.finish(state, "My User", root)
}

fn photo(person: &Person, room: &mut usize) -> Value {
    let data = person.thumbnailphoto.as_str();
    let kind = match data {
        _ if data.starts_with("/9j/") => "jpeg",
        _ if data.starts_with("iVBOR") => "png",
        _ => return json!("Person"),
    };
    if data.len() > *room {
        return json!("Person");
    }
    *room -= data.len();
    json!(format!("data:image/{kind};base64,{data}"))
}

fn is_mail(mail: &str) -> bool {
    let good = |c: char| c.is_alphanumeric() || ".!#$'*+-/=^_`{|}~@".contains(c);
    mail.split('@').count() == 2 && !mail.starts_with('@') && !mail.ends_with('@') && mail.chars().all(good)
}

fn dialled(phone: &str) -> String {
    phone.chars().filter(|c| c.is_ascii_digit() || "+*#".contains(*c)).collect()
}

async fn search(query: &str, state: &mut Value) -> Value {
    let mut view = View::default();
    if query.chars().count() < LEAST {
        let row = kit::nothing("Search the domain", "Type at least 3 characters of a name, user name or email address.", &[]);
        return view.finish(state, "Search User", kit::list("Name, user name or email", vec![row], &[]));
    }
    let people = match ask(&search_filter(query)).await {
        Ok((people, _)) => people,
        Err(reason) => return failed(state, &reason),
    };
    let mut room = PHOTO_ROOM;
    let mut rows = vec![];
    for (index, person) in people.iter().take(kit::PAGE).enumerate() {
        let mut actions = vec![];
        if is_mail(&person.mail) {
            actions.push(view.action("Send Email", "open", format!("mailto:{}", sdk::encode_component(&person.mail).replace("%40", "@"))));
        }
        for (title, phone) in [("Call Phone", &person.telephonenumber), ("Call Mobile", &person.mobile)] {
            let digits = dialled(phone);
            if digits.len() > 1 {
                actions.push(view.action(title, "open", format!("tel:{}", digits.replace('#', "%23"))));
            }
        }
        for (title, text) in facts(person).into_iter().filter(|(_, text)| !text.is_empty()) {
            actions.push(view.action(&format!("Copy {title}"), "copy", text));
        }
        let name = if person.displayname.is_empty() { &person.samaccountname } else { &person.displayname };
        let role: Vec<&str> = [person.title.as_str(), &person.department].into_iter().filter(|t| !t.is_empty()).collect();
        let notes = [person.mail.as_str(), &person.telephonenumber];
        rows.push(kit::row(&index.to_string(), name, &role.join(" · "), photo(person, &mut room), &notes, actions));
    }
    let rows = if rows.is_empty() {
        vec![kit::nothing("Nobody found", "Try another part of the name.", &[])]
    } else if people.len() >= kit::PAGE {
        vec![ui::section("First 100 people. Type more to narrow them down.", rows)]
    } else {
        rows
    };
    view.finish(state, "Search User", kit::list("Name, user name or email", rows, &[]))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => *state = json!({"query": ui::text(payload, "searchText")}),
        "extension:search-text-changed" if command == "search-user" => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 200));
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        "extension:invoke-action" => {
            if let Some((verb, data)) = ui::route(state, payload) {
                let text = data.as_str().unwrap_or_default();
                match verb.as_str() {
                    "copy" => return ui::copy_text(ctx, text, "Copied").await,
                    "open" => {
                        ui::checked(sdk::open(ctx, text).await?, "No program opened this address")?;
                        return Ok(sdk::unchanged());
                    }
                    _ => {}
                }
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    if command == "my-user" {
        return Ok(my_user(state).await);
    }
    let query = ui::text(state, "query").trim().to_owned();
    Ok(search(&query, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    #[test]
    fn a_search_cannot_leave_its_filter() {
        assert_eq!(escaped(r"a*)(cn=\x"), r"a\2a\29\28cn=\5cx");
        assert!(search_filter("Иван (HR)").contains(r"(cn=*Иван \28HR\29*)"));
        let open = |text: &str| text.matches('(').count() == text.matches(')').count();
        assert!(open(&search_filter(")))((")));
    }

    #[test]
    fn answers_are_read_in_all_their_forms() {
        let (people, age) = answer("\u{feff}{\"people\":{\"displayname\":\"Анна\",\"pwdlastset\":\"0\"},\"maxage\":\"-36288000000000\"}\r\n").unwrap();
        assert_eq!((people[0].displayname.as_str(), age), ("Анна", -36_288_000_000_000));
        assert_eq!(answer("{\"people\":[],\"maxage\":\"\"}"), Ok((vec![], 0)));
        assert_eq!(answer("{\"error\":\"not joined\"}"), Err(NOT_JOINED.into()));
        assert_eq!(answer("{\"error\":\"The server\\r\\nis off\"}"), Err("The server is off".into()));
        assert!(answer("").is_err() && answer("{x").is_err());
    }

    #[test]
    fn password_ends_are_worked_out() {
        let set = "133485408000000000"; // 2024-01-01
        let person = |last: &str, ends: &str, control: &str| Person {
            pwdlastset: last.into(),
            expires: ends.into(),
            useraccountcontrol: control.into(),
            ..Person::default()
        };
        let ninety = -90 * 86_400 * 10_000_000;
        assert_eq!(moment(set), Some(date("2024-01-01T00:00:00Z")));
        assert_eq!(expiry(&person(set, "", "512"), ninety), Expiry::On(date("2024-03-31T00:00:00Z")));
        assert_eq!(expiry(&person("1", set, "512"), ninety), Expiry::On(date("2024-01-01T00:00:00Z")));
        assert_eq!(expiry(&person(set, "", "66048"), ninety), Expiry::Never);
        assert_eq!(expiry(&person(set, "9223372036854775807", ""), ninety), Expiry::Never);
        assert_eq!(expiry(&person(set, "", ""), i64::MIN), Expiry::Never);
        assert_eq!(expiry(&person("0", "0", ""), ninety), Expiry::AtNextSignIn);
        assert_eq!(expiry(&person("", "", ""), 0), Expiry::Unknown);
        let now = date("2024-01-01T00:00:00Z");
        assert_eq!(expiry_notes(&Expiry::On(date("2023-12-31T12:00:00Z")), now).unwrap()[0], "Expired");
        assert_eq!(expiry_notes(&Expiry::On(date("2024-01-11T12:00:00Z")), now).unwrap()[0], "Expires soon");
        assert_eq!(expiry_notes(&Expiry::On(date("2024-06-01T12:00:00Z")), now).unwrap()[0], "");
    }

    #[test]
    fn addresses_are_checked_before_they_are_opened() {
        assert!(is_mail("anna.o'neil@example.com"));
        for wrong in ["", "a", "@b", "a@", "a@b?cc=x", "a@b&x", "a b@c", "a@b@c"] {
            assert!(!is_mail(wrong), "{wrong}");
        }
        assert_eq!(dialled("+49 (30) 12-34 #5 ext"), "+49301234#5");
    }

    #[test]
    fn photos_stay_within_the_room() {
        let person = Person { thumbnailphoto: "/9j/abcd".into(), ..Person::default() };
        let mut room = 10;
        assert_eq!(photo(&person, &mut room), "data:image/jpeg;base64,/9j/abcd");
        assert_eq!(photo(&person, &mut room), "Person");
        assert_eq!(photo(&Person::default(), &mut room), "Person");
    }
}
