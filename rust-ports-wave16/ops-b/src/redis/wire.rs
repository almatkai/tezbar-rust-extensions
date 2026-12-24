//! A small Redis client: one connection, one command, one answer.
use crate::kit::{text, Fault};
use serde_json::Value;
use std::time::Duration;
use tezbar_port_kit::ui;
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};

const LIMIT: u64 = 8 * 1024 * 1024;
const DEPTH: usize = 32;

pub struct Server {
    host: String,
    port: String,
    database: String,
    username: String,
    password: String,
}

#[derive(Debug, PartialEq)]
enum Reply {
    Text(String),
    Number(String),
    Problem(String),
    Nothing,
    List(Vec<Reply>),
}

async fn line(input: &mut (impl AsyncBufRead + Unpin)) -> Option<String> {
    let mut raw = vec![];
    input.read_until(b'\n', &mut raw).await.ok()?;
    let body = raw.strip_suffix(b"\r\n")?;
    Some(String::from_utf8_lossy(body).into_owned())
}

/// One whole answer. `None` when it is damaged, too large or cut off.
async fn read(input: &mut (impl AsyncBufRead + Unpin)) -> Option<Reply> {
    // Lists that are still open, with the number of items they wait for.
    let mut open: Vec<(usize, Vec<Reply>)> = vec![];
    loop {
        let head = line(input).await?;
        let mut chars = head.chars();
        let kind = chars.next()?;
        let rest = chars.as_str();
        let mut item = match kind {
            '+' => Reply::Text(rest.into()),
            '-' => Reply::Problem(rest.into()),
            ':' | ',' | '(' => Reply::Number(rest.into()),
            '#' => Reply::Text(if rest == "t" { "true" } else { "false" }.into()),
            '_' => Reply::Nothing,
            '$' | '=' | '!' | '*' | '%' | '~' | '>' => {
                let count: i64 = rest.parse().ok()?;
                match usize::try_from(count) {
                    Err(_) => Reply::Nothing,
                    Ok(count) if matches!(kind, '$' | '=' | '!') => {
                        if count as u64 > LIMIT {
                            return None;
                        }
                        let mut body = vec![0; count + 2];
                        input.read_exact(&mut body).await.ok()?;
                        let body = String::from_utf8_lossy(body.strip_suffix(b"\r\n")?).into_owned();
                        if kind == '!' { Reply::Problem(body) } else { Reply::Text(body) }
                    }
                    Ok(0) => Reply::List(vec![]),
                    Ok(count) => {
                        if open.len() >= DEPTH {
                            return None;
                        }
                        open.push((if kind == '%' { count.checked_mul(2)? } else { count }, vec![]));
                        continue;
                    }
                }
            }
            _ => return None,
        };
        // Closes every list that this item completes.
        loop {
            let Some((waiting, items)) = open.last_mut() else { return Some(item) };
            items.push(item);
            if items.len() < *waiting {
                break;
            }
            item = Reply::List(open.pop()?.1);
        }
    }
}

fn show(reply: &Reply, indent: usize, out: &mut String) {
    match reply {
        Reply::Text(text) => out.push_str(text),
        Reply::Number(number) => out.push_str(&format!("(integer) {number}")),
        Reply::Problem(problem) => out.push_str(&format!("(error) {problem}")),
        Reply::Nothing => out.push_str("(nil)"),
        Reply::List(items) if items.is_empty() => out.push_str("(empty list)"),
        Reply::List(items) => {
            let width = items.len().to_string().len();
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(&format!("\n{}", " ".repeat(indent)));
                }
                out.push_str(&format!("{:>width$}) ", index + 1));
                show(item, indent + width + 2, out);
            }
        }
    }
}

fn packet(words: &[&str]) -> Vec<u8> {
    let mut out = format!("*{}\r\n", words.len()).into_bytes();
    for word in words {
        out.extend_from_slice(format!("${}\r\n", word.len()).as_bytes());
        out.extend_from_slice(word.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out
}

impl Server {
    pub fn new(preferences: &Value) -> Self {
        let given = |name: &str, default: &str| {
            let value = text(preferences, name).trim();
            if value.is_empty() { default.to_owned() } else { value.to_owned() }
        };
        Self {
            host: given("host", "localhost"),
            port: given("port", "6379"),
            database: given("database", ""),
            username: given("username", ""),
            password: text(preferences, "password").to_owned(),
        }
    }

    /// For people: without the password.
    pub fn address(&self) -> String {
        let database = if self.database.is_empty() { String::new() } else { format!(", database {}", self.database) };
        ui::clean_line(&format!("{}:{}{database}", self.host, self.port), 300)
    }

    /// Runs one command and gives its answer the way `redis-cli` shows it.
    pub async fn run(&self, words: &[String]) -> Result<String, Fault> {
        let wrong = |message: &str| Fault::setup("Check the Redis Settings", message, None);
        let port: u16 = self.port.parse().ok().filter(|p| *p > 0).ok_or_else(|| wrong("The port in the extension settings is not a number from 1 to 65535."))?;
        if !self.database.bytes().all(|b| b.is_ascii_digit()) {
            return Err(wrong("The database in the extension settings has to be a number, such as 0."));
        }
        let gone = || Fault::titled("No Connection to Redis", format!("Nothing answers at {}. Check that the server runs, and check the extension settings.", self.address()));
        let mut stream = timeout(Duration::from_secs(5), TcpStream::connect((self.host.as_str(), port))).await.map_err(|_| gone())?.map_err(|_| gone())?;
        let (input, mut output) = stream.split();
        let mut input = BufReader::new(input.take(LIMIT + 1024));

        let mut before: Vec<Vec<&str>> = vec![];
        if !self.password.is_empty() {
            before.push(["AUTH", &self.username, &self.password].into_iter().filter(|w| !w.is_empty()).collect());
        }
        if !self.database.is_empty() {
            before.push(vec!["SELECT", &self.database]);
        }
        let last = before.len();
        before.push(words.iter().map(String::as_str).collect());
        for (step, words) in before.iter().enumerate() {
            let exchange = async {
                output.write_all(&packet(words)).await.ok()?;
                read(&mut input).await
            };
            let answer = timeout(Duration::from_secs(10), exchange).await.map_err(|_| {
                let message = "Redis did not answer within 10 seconds. If the command changes something, it may still have run.";
                Fault::titled("No Answer from Redis", message)
            })?;
            match answer {
                None => {
                    let message = "The connection ended before a whole answer arrived. If the command changes something, it may still have run.";
                    return Err(Fault::titled("No Answer from Redis", message));
                }
                Some(Reply::Problem(problem)) => {
                    let title = if step == last { "Redis Refused the Command" } else { "Redis Refused the Login" };
                    return Err(Fault::titled(title, self.clean(&problem)));
                }
                Some(answer) if step == last => {
                    let mut out = String::new();
                    show(&answer, 0, &mut out);
                    return Ok(self.clean_text(out));
                }
                Some(_) => {}
            }
        }
        Err(gone())
    }

    fn clean(&self, raw: &str) -> String {
        let line = ui::clean_line(&self.clean_text(raw.to_owned()), 300);
        if line.starts_with("NOAUTH") || line.starts_with("WRONGPASS") {
            return format!("{line} Set the user name and password in the extension settings.");
        }
        line
    }

    fn clean_text(&self, raw: String) -> String {
        if self.password.len() > 3 { raw.replace(&self.password, "***") } else { raw }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn shown(raw: &[u8]) -> Option<String> {
        let mut input = raw;
        read(&mut input).await.map(|reply| {
            let mut out = String::new();
            show(&reply, 0, &mut out);
            out
        })
    }

    #[tokio::test]
    async fn every_kind_of_answer_is_shown() {
        for (raw, expected) in [
            ("+OK\r\n", "OK"),
            ("$12\r\nПривет\r\n", "Привет"),
            ("$-1\r\n", "(nil)"),
            (":42\r\n", "(integer) 42"),
            ("*0\r\n", "(empty list)"),
            ("*-1\r\n", "(nil)"),
            ("*3\r\n$1\r\na\r\n*2\r\n:1\r\n$-1\r\n-ERR x\r\n", "1) a\n2) 1) (integer) 1\n   2) (nil)\n3) (error) ERR x"),
            ("%1\r\n+k\r\n#t\r\n", "1) k\n2) true"),
        ] {
            assert_eq!(shown(raw.as_bytes()).await.as_deref(), Some(expected), "{raw}");
        }
    }

    #[tokio::test]
    async fn damaged_answers_are_refused() {
        let deep = "*1\r\n".repeat(1000);
        for raw in ["", "\r\n", "+OK", "$5\r\nab\r\n", "$99999999999\r\n", "*2\r\n+a\r\n", "?\r\n", "$x\r\n", &deep, "$1\r\nabc"] {
            assert_eq!(shown(raw.as_bytes()).await, None, "{raw:.20}");
        }
    }

    #[test]
    fn commands_are_packed_by_bytes() {
        assert_eq!(packet(&["GET", "ж"]), "*2\r\n$3\r\nGET\r\n$2\r\nж\r\n".as_bytes());
    }

    #[test]
    fn the_password_stays_out_of_sight() {
        let server = Server::new(&json!({"host": "", "port": " 1 ", "database": "2", "password": "hunter2"}));
        assert_eq!(server.address(), "localhost:1, database 2");
        assert_eq!(server.clean("ERR unknown 'hunter2'"), "ERR unknown '***'");
        assert!(server.clean("NOAUTH x").contains("settings"));
    }
}
