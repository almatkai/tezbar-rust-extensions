//! A small client for Everything's ETP server: FTP with an `EVERYTHING` command.
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_port_kit::ui;
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};

pub const PAGE: usize = 20;
const MAX_LINE: u64 = 64 * 1024;
const MAX_LINES: usize = 1000;

#[derive(Clone)]
pub struct Server {
    pub name: String,
    host: String,
    port: u16,
    user: String,
    pass: String,
}

/// Reads the `serversJSON` preference. Messages never quote it, because it holds passwords.
pub fn servers(raw: &str) -> Result<Vec<Server>, String> {
    if raw.trim().is_empty() {
        return Err("Add at least one Everything ETP server in the settings".into());
    }
    let list: Vec<Value> = serde_json::from_str(raw)
        .map_err(|_| "The server list is not valid JSON. It must be an array of servers.")?;
    if list.is_empty() || list.len() > 16 {
        return Err("The server list must hold between 1 and 16 servers".into());
    }
    list.iter()
        .enumerate()
        .map(|(index, server)| {
            let number = index + 1;
            let text = |key: &str| {
                let value = ui::text(server, key);
                // A line break would start a second FTP command.
                if value.contains(['\r', '\n', '\0']) {
                    return Err(format!("Server {number} has a line break in \"{key}\""));
                }
                Ok(value.to_owned())
            };
            let host = text("host")?.trim().to_owned();
            if host.is_empty() {
                return Err(format!("Server {number} has no \"host\""));
            }
            let port = match &server["port"] {
                Value::Null => Some(21),
                Value::String(text) => text.trim().parse().ok(),
                other => other.as_u64().and_then(|n| u16::try_from(n).ok()),
            }
            .filter(|port| *port > 0)
            .ok_or_else(|| format!("Server {number} has an invalid \"port\""))?;
            let name = Some(ui::clean_line(ui::text(server, "name"), 80)).filter(|n| !n.is_empty());
            let user = Some(text("user")?).filter(|u| !u.is_empty()).unwrap_or_else(|| "anonymous".into());
            Ok(Server { name: name.unwrap_or_else(|| host.clone()), host, port, user, pass: text("pass")? })
        })
        .collect()
}

struct Reply {
    code: u16,
    lines: Vec<String>,
}

async fn read_reply(input: &mut (impl AsyncBufRead + Unpin)) -> Result<Reply, String> {
    let mut reply = Reply { code: 0, lines: vec![] };
    loop {
        let mut bytes = Vec::new();
        let count = (&mut *input)
            .take(MAX_LINE)
            .read_until(b'\n', &mut bytes)
            .await
            .map_err(|_| "The connection to the server was lost")?;
        if count == 0 || bytes.last() != Some(&b'\n') {
            return Err("The server closed the connection or sent an invalid answer".into());
        }
        let line = String::from_utf8_lossy(&bytes).trim_end_matches(['\r', '\n']).to_owned();
        let code = line.get(..3).and_then(|c| c.parse::<u16>().ok()).filter(|c| (100..600).contains(c));
        let mark = line.as_bytes().get(3).copied();
        if reply.code == 0 {
            reply.code = code.ok_or("The server did not answer like an ETP server")?;
            if mark != Some(b'-') {
                return Ok(reply);
            }
        } else if code == Some(reply.code) && matches!(mark, Some(b' ') | None) {
            return Ok(reply);
        } else {
            reply.lines.push(line);
        }
        if reply.lines.len() > MAX_LINES {
            return Err("The server sent an unexpectedly long answer".into());
        }
    }
}

/// PATH and SIZE lines describe the FILE or FOLDER line that follows them.
fn results(lines: &[String]) -> Vec<Value> {
    let (mut path, mut size) = (String::new(), None);
    let mut found = vec![];
    for line in lines {
        let Some((key, value)) = line.trim_start().split_once(' ') else { continue };
        match key {
            "PATH" => path = ui::bounded(value, 4096),
            "SIZE" => size = value.trim().parse::<u64>().ok(),
            "FILE" | "FOLDER" => {
                let folder = key == "FOLDER";
                let size = size.take().filter(|_| !folder);
                found.push(json!({"name": ui::bounded(value, 1024), "path": path, "size": size, "folder": folder}));
            }
            _ => {}
        }
    }
    found
}

async fn conversation(server: &Server, mask: &str, offset: usize) -> Result<Vec<Value>, String> {
    let stream = TcpStream::connect((server.host.as_str(), server.port))
        .await
        .map_err(|_| "Could not connect. Check the address and that its ETP server is running.")?;
    let (input, mut output) = stream.into_split();
    let mut input = BufReader::new(input);
    if read_reply(&mut input).await?.code != 220 {
        return Err("The server is not accepting connections".into());
    }
    let mut ask = async |command: String| -> Result<Reply, String> {
        output
            .write_all(format!("{command}\r\n").as_bytes())
            .await
            .map_err(|_| "The connection to the server was lost")?;
        read_reply(&mut input).await
    };
    let mut login = ask(format!("USER {}", server.user)).await?.code;
    if login == 331 {
        login = ask(format!("PASS {}", server.pass)).await?.code;
    }
    if login != 230 {
        return Err("The server rejected the user name or password".into());
    }
    // Servers that always use UTF-8 may reject this, which is fine.
    ask("OPTS UTF8 ON".into()).await?;
    for setting in [
        "CASE 0".to_owned(),
        "PATH 0".into(),
        format!("SEARCH {mask}"),
        format!("OFFSET {offset}"),
        format!("COUNT {PAGE}"),
        "PATH_COLUMN 1".into(),
        "SIZE_COLUMN 1".into(),
    ] {
        if ask(format!("EVERYTHING {setting}")).await?.code >= 400 {
            return Err("The server does not support Everything searches".into());
        }
    }
    let answer = ask("EVERYTHING QUERY".into()).await?;
    if answer.code >= 400 {
        return Err("The server could not run that search".into());
    }
    let _ = output.write_all(b"QUIT\r\n").await;
    Ok(results(&answer.lines))
}

pub async fn search(server: &Server, mask: &str, offset: usize) -> Result<Vec<Value>, String> {
    let mask: String = mask.chars().filter(|c| !c.is_control()).take(1000).collect();
    timeout(Duration::from_secs(8), conversation(server, &mask, offset))
        .await
        .map_err(|_| "The server took too long to answer")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_lists_are_checked_without_quoting_secrets() {
        let good = servers(r#"[{"host":"nas","user":"u","pass":"hunter2"},{"name":"Дом 🏠","host":"10.0.0.2","port":2121}]"#).unwrap();
        assert_eq!((good[0].name.as_str(), good[0].port), ("nas", 21));
        assert_eq!((good[1].name.as_str(), good[1].port, good[1].user.as_str()), ("Дом 🏠", 2121, "anonymous"));
        for bad in [
            "",
            "hunter2",
            "[]",
            "{}",
            r#"[{"name":"x"}]"#,
            r#"[{"host":"a","port":99999}]"#,
            r#"[{"host":"a","port":0}]"#,
            r#"[{"host":"a","pass":"hunter2\r\nDELE x"}]"#,
        ] {
            let error = servers(bad).err().unwrap_or_else(|| panic!("{bad} was accepted"));
            assert!(!error.contains("hunter2"), "{error}");
        }
    }

    #[tokio::test]
    async fn a_multi_line_answer_becomes_rows() {
        let wire = "200-Query results\r\n RESULT_COUNT 3\r\n PATH C:\\Фото\r\n SIZE 12\r\n FILE кот 🐈.jpg\r\n FILE no size.jpg\r\n PATH D:\r\n FOLDER 2024 trip\r\n200 End.\r\n";
        let reply = read_reply(&mut BufReader::new(wire.as_bytes())).await.unwrap();
        assert_eq!(reply.code, 200);
        assert_eq!(
            results(&reply.lines),
            [
                json!({"name": "кот 🐈.jpg", "path": "C:\\Фото", "size": 12, "folder": false}),
                json!({"name": "no size.jpg", "path": "C:\\Фото", "size": null, "folder": false}),
                json!({"name": "2024 trip", "path": "D:", "size": null, "folder": true}),
            ]
        );
        for broken in ["", "200-Half", "hello\r\n", "200-a\r\n b\r\n", "ж\r\n"] {
            assert!(read_reply(&mut BufReader::new(broken.as_bytes())).await.is_err(), "{broken}");
        }
    }
}
