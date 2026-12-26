//! Certificate Viewer: reads the certificates in the clipboard, or fetches those of a server.
mod der;
mod fetch;
mod x509;

use crate::kit::{self, entry, line, text, After, App, Fault, Page, Row, View};
use crate::places;
use crate::process::Job;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

struct Viewer;

fn bytes(encoded: &Value) -> Vec<u8> {
    encoded.as_str().and_then(|encoded| STANDARD.decode(encoded).ok()).unwrap_or_default()
}

fn encoded(blocks: &[Vec<u8>]) -> Value {
    blocks.iter().map(|der| json!(STANDARD.encode(der))).collect()
}

/// The screen of one certificate, or of several to choose from.
fn opened(blocks: Value) -> Value {
    match kit::array(&blocks) {
        [one] => json!({"view": "certificate", "local": true, "der": one}),
        _ => json!({"view": "choose", "local": true, "blocks": blocks}),
    }
}

fn certificate_rows(der: &[u8]) -> Result<Value, String> {
    let certificate = x509::parse(der)?;
    let rows = certificate.sections.into_iter().flat_map(|section| {
        let title = section.title;
        section.values.into_iter().map(move |value| json!({"section": title, "title": value.title, "shown": value.shown, "copied": value.copied}))
    });
    Ok(rows.collect())
}

/// The certificates of one text, with those that cannot be read.
fn choices(blocks: &Value) -> Value {
    let choice = |(index, block): (usize, &Value)| match x509::parse(&bytes(block)) {
        Ok(found) => json!({"number": index + 1, "der": block, "subject": found.subject, "until": kit::day(found.until), "late": found.until < kit::now()}),
        Err(error) => json!({"number": index + 1, "error": error}),
    };
    kit::array(blocks).iter().enumerate().map(choice).collect()
}

fn choose(screen: &Value, view: &mut View) -> Page {
    let (rows, more) = kit::matching(screen, |row| format!("Certificate {} {} {}", row["number"], text(row, "subject"), text(row, "error")));
    let build = |row: &Value| {
        let title = format!("Certificate {}", row["number"]);
        if row["error"].is_string() {
            return Row { id: &title, title: &title, subtitle: text(row, "error"), icon: json!({"source": "⚠"}), ..Row::default() }.build();
        }
        let actions = vec![
            view.action("View Certificate", "push", opened(json!([row["der"]]))),
            kit::copy(view, "Copy Certificate", &x509::pem(&bytes(&row["der"])), "Certificate copied"),
        ];
        let until = if row["late"] == true { kit::tag(format!("Expired: {}", text(row, "until")), kit::RED) } else { kit::note(format!("Expires: {}", text(row, "until"))) };
        Row { id: &title, title: &title, subtitle: text(row, "subject"), icon: json!({"source": "📜"}), accessories: vec![until], actions }.build()
    };
    let rows: Vec<Value> = rows.into_iter().map(build).collect();
    let rows = kit::rows_or(rows, "No Certificates", "No certificate matches.", &[]);
    Page::new("Certificates", kit::list(rows, kit::searched("Search certificates", screen, more)))
}

fn certificate(screen: &Value, view: &mut View) -> Page {
    let words = |row: &Value| ["section", "title", "shown"].map(|key| text(row, key)).join(" ");
    let (rows, more) = kit::matching(screen, words);
    let pem = x509::pem(&bytes(&screen["der"]));
    let rows = rows.into_iter().enumerate().map(|(index, row)| {
        let (section, title, shown) = (text(row, "section"), text(row, "title"), text(row, "shown"));
        let copied = row["copied"].as_str().unwrap_or(shown);
        let mut actions = vec![kit::copy(view, &format!("Copy {title}"), copied, &format!("{title} copied"))];
        actions.push(view.action("Show Details", "push", json!({"view": "details", "der": screen["der"]})));
        kit::key(view, "d");
        actions.push(kit::copy(view, "Copy Certificate", &pem, "Certificate copied"));
        (section.to_owned(), Row { id: &index.to_string(), title, subtitle: shown, actions, ..Row::default() }.build())
    });
    let children = kit::rows_or(kit::sections(rows), "Nothing Found", "No value of this certificate matches.", &[]);
    Page::new("Certificate", kit::list(children, kit::searched("Search this certificate", screen, more)))
}

fn download_form(screen: &Value, view: &mut View) -> Page {
    let fields = vec![
        kit::input("url", "URL", screen, "", "https://example.com"),
        kit::field("Checkbox", "chain", "", screen, json!(true), json!({"label": "Show Certificate Chain"})),
    ];
    Page::new("Download Certificate", kit::form(fields, vec![view.submit("Download", "download", Value::Null)]))
}

fn downloaded(screen: &Value, view: &mut View) -> Page {
    let (pem, trouble) = (text(screen, "pem"), text(screen, "trouble"));
    let verdict = if trouble.is_empty() {
        "**Trusted.** A public certificate authority has issued it for this address.".to_owned()
    } else {
        format!("⚠ **Not trusted:** {}", ui::escape_markdown(&line(trouble)))
    };
    let markdown = format!("# {}\n\n{verdict}\n\n{}", ui::escape_markdown(&line(text(screen, "host"))), kit::code(pem, 300_000));
    let mut actions = vec![view.action("Show Certificate", "push", opened(screen["blocks"].clone()))];
    actions.push(kit::copy(view, "Copy to Clipboard", pem, "Certificate copied"));
    kit::key(view, "c");
    Page::new("Downloaded Certificate", kit::detail(&markdown, &[], actions))
}

/// The full report of OpenSSL about a certificate, which gets it through its input.
async fn details(der: &[u8]) -> Result<String, Fault> {
    let usual = if cfg!(windows) {
        let git = places::program_files().join("Git");
        vec![git.join("usr").join("bin").join("openssl.exe"), git.join("mingw64").join("bin").join("openssl.exe"), places::program_files().join("OpenSSL-Win64").join("bin").join("openssl.exe")]
    } else {
        vec!["/usr/bin/openssl".into(), "/opt/homebrew/bin/openssl".into()]
    };
    let missing = "The full report comes from the program OpenSSL, which was not found on this computer. On Windows, Git for Windows brings it along.";
    let program = places::find("openssl", &usual).ok_or_else(|| Fault::titled("OpenSSL Not Found", missing))?;
    let output = Job::new(&program, &["x509", "-text", "-noout"], &places::home()).input(x509::pem(der)).run().await?;
    if output.success { Ok(output.stdout()) } else { Err(Fault::titled("No Details", format!("OpenSSL could not read the certificate: {}", output.reason()))) }
}

impl App for Viewer {
    fn home(&self, payload: &Value) -> Value {
        if text(payload, "command") == "download-certificate" { json!({"view": "download"}) } else { json!({"view": "clipboard", "local": true}) }
    }

    async fn load(&self, ctx: &ExtensionContext, _: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["view"] == "clipboard" {
            let copied = kit::clipboard(ctx).await?;
            let nothing = |why: String| Fault::titled("No Certificate Found", why);
            if copied.trim().is_empty() {
                return Err(nothing("Copy a certificate, then try again.".into()));
            }
            *screen = opened(encoded(&x509::blocks(&copied).map_err(nothing)?));
        }
        match text(screen, "view") {
            "certificate" => screen["rows"] = certificate_rows(&bytes(&screen["der"])).map_err(|error| Fault::titled("Not a Certificate", error))?,
            "choose" => screen["rows"] = choices(&screen["blocks"]),
            "details" => screen["report"] = details(&bytes(&screen["der"])).await?.into(),
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "view") {
            "download" => download_form(screen, view),
            "downloaded" => downloaded(screen, view),
            "choose" => choose(screen, view),
            "details" => {
                let report = text(screen, "report");
                let actions = vec![kit::copy(view, "Copy Details", report, "Details copied")];
                Page::new("Certificate Details", kit::detail(&kit::code(report, 300_000), &[], actions))
            }
            _ => certificate(screen, view),
        }
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, _: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb != "download" {
            return Err(Fault::unknown());
        }
        kit::typed(screen, payload, &[]);
        let Some((host, port)) = fetch::target(entry(payload, "url")) else {
            kit::check(screen, vec![("url".into(), "Enter the address of a server, such as https://example.com".into())])?;
            return Ok(After::Redraw);
        };
        let mut found = fetch::fetch(&host, port).await?;
        if !kit::ticked(payload, "chain") {
            found.chain.truncate(1);
        }
        let pem: String = found.chain.iter().map(|der| x509::pem(der)).collect();
        let host = if port == 443 { host } else { format!("{host}, port {port}") };
        Ok(After::Push(json!({"view": "downloaded", "host": host, "trouble": found.trouble, "pem": pem, "blocks": encoded(&found.chain)})))
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Viewer, ctx, command, op, payload, state).await
}
