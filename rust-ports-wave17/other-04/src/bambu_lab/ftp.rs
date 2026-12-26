//! The files on the card of a printer, over FTP that is encrypted from the first byte.
//!
//! The original fell back to plain FTP when that failed, which sends the access code readable for
//! everybody in the network. This port does not.
use super::tls::{Link, Stream};
use crate::kit::Fault;
use chrono::{Datelike, NaiveDate, NaiveDateTime};
use std::{path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

const PORT: u16 = 990;
const PATIENCE: Duration = Duration::from_secs(15);
const LISTING: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    /// As the printer writes it.
    pub date: String,
    pub at: Option<NaiveDateTime>,
}

pub struct Files {
    link: Link,
    control: Stream,
    unread: Vec<u8>,
}

fn broken() -> Fault {
    Fault::titled("Connection Lost", "The file server of the printer closed the connection.")
}

/// One line of `ls -l`: rights, links, owner, group, size, month, day, time or year, and the name.
fn entry(line: &str, today: NaiveDate) -> Option<Entry> {
    let mut rest = line.strip_prefix('-')?;
    let mut parts = vec![];
    for _ in 0..8 {
        let end = rest.find(' ')?;
        parts.push(&rest[..end]);
        rest = rest[end..].trim_start_matches(' ');
    }
    let [_, _, _, _, size, month, day, last] = parts[..] else { return None };
    let name = rest.trim_end_matches(['\r', '\n']);
    if name.is_empty() || name.contains('/') || name.chars().any(char::is_control) {
        return None;
    }
    let at = moment(month, day, last, today);
    Some(Entry { name: name.to_owned(), size: size.parse().ok()?, date: format!("{month} {day} {last}"), at })
}

/// Recent files show a time instead of the year.
fn moment(month: &str, day: &str, last: &str, today: NaiveDate) -> Option<NaiveDateTime> {
    if !last.contains(':') {
        return NaiveDate::parse_from_str(&format!("{last} {month} {day}"), "%Y %b %d").ok()?.and_hms_opt(0, 0, 0);
    }
    let read = |year: i32| NaiveDateTime::parse_from_str(&format!("{year} {month} {day} {last}"), "%Y %b %d %H:%M").ok();
    let now = read(today.year()).filter(|at| Some(at.date()) <= today.succ_opt());
    now.or_else(|| read(today.year().checked_sub(1)?))
}

/// The port in an answer such as `227 Entering Passive Mode (192,168,1,4,156,64)`. The address in
/// it is not used: the files come from the printer the user entered and from nowhere else.
fn data_port(answer: &str) -> Option<u16> {
    let inner = answer.rsplit_once('(')?.1.split_once(')')?.0;
    let numbers: Vec<u8> = inner.split(',').map(|part| part.trim().parse()).collect::<Result<_, _>>().ok()?;
    let [_, _, _, _, high, low] = numbers[..] else { return None };
    Some(u16::from_be_bytes([high, low])).filter(|port| *port > 0)
}

impl Files {
    pub async fn open(host: &str, code: &str) -> Result<Self, Fault> {
        let link = Link::printer(host)?;
        let control = link.open(PORT).await?;
        let mut files = Self { link, control, unread: vec![] };
        files.answer(&[220]).await?;
        files.say("USER bblp", &[230, 331]).await?;
        files.say(&format!("PASS {code}"), &[230]).await.map_err(|_| Fault::titled("Access Refused", "The file server of the printer did not accept the access code."))?;
        files.say("PBSZ 0", &[200]).await?;
        files.say("PROT P", &[200]).await?;
        files.say("TYPE I", &[200]).await?;
        Ok(files)
    }

    /// The code and the text of the next answer, which has to be one of `good`.
    async fn answer(&mut self, good: &[u16]) -> Result<String, Fault> {
        let work = async {
            let mut open: Option<String> = None;
            loop {
                let line = self.line().await?;
                let code = line.get(..3).unwrap_or_default().to_owned();
                match line.as_bytes().get(3) {
                    // An answer of several lines ends with the code it started with and a space.
                    Some(b'-') if open.is_none() => open = Some(code),
                    Some(b' ') | None if open.as_ref().is_none_or(|first| *first == code) => {
                        let number: u16 = code.parse().map_err(|_| broken())?;
                        return Ok::<_, Fault>((number, line));
                    }
                    _ => {}
                }
            }
        };
        let (code, line) = timeout(PATIENCE, work).await.map_err(|_| broken())??;
        if good.contains(&code) {
            return Ok(line);
        }
        let said = tezbar_port_kit::ui::clean_line(&line, 200);
        Err(Fault { status: code, ..Fault::titled("The Printer Refused", format!("Its file server answered: {said}")) })
    }

    async fn line(&mut self) -> Result<String, Fault> {
        loop {
            if let Some(end) = self.unread.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.unread.drain(..=end).collect();
                return Ok(String::from_utf8_lossy(&line).trim_end().to_owned());
            }
            let mut buffer = [0; 2048];
            let count = self.control.read(&mut buffer).await.map_err(|_| broken())?;
            if count == 0 || self.unread.len() > 64 * 1024 {
                return Err(broken());
            }
            self.unread.extend_from_slice(&buffer[..count]);
        }
    }

    async fn write(&mut self, command: &str) -> Result<(), Fault> {
        if command.chars().any(char::is_control) {
            return Err(Fault::titled("Check the Name", "A name for the printer has characters that it cannot understand."));
        }
        let work = async {
            self.control.write_all(format!("{command}\r\n").as_bytes()).await?;
            self.control.flush().await
        };
        timeout(PATIENCE, work).await.map_err(|_| broken())?.map_err(|_| broken())
    }

    async fn say(&mut self, command: &str, good: &[u16]) -> Result<String, Fault> {
        self.write(command).await?;
        self.answer(good).await
    }

    /// Starts a transfer. The command goes first, because some servers begin the encryption of the
    /// second connection only then.
    async fn transfer(&mut self, command: &str) -> Result<Stream, Fault> {
        let port = data_port(&self.say("PASV", &[227]).await?).ok_or_else(broken)?;
        self.write(command).await?;
        match self.link.open(port).await {
            Ok(data) => Ok(data),
            // The reason, for example that there is no such folder, came over the first connection.
            Err(fault) => Err(self.answer(&[]).await.err().filter(|said| said.status >= 400).unwrap_or(fault)),
        }
    }

    /// The files in a folder.
    pub async fn list(&mut self, folder: &str, today: NaiveDate) -> Result<Vec<Entry>, Fault> {
        let data = self.transfer(&format!("LIST {folder}")).await?;
        let mut raw = vec![];
        // Not every printer ends the encryption in good order, but it confirms the whole list over
        // the first connection right after.
        let _ = timeout(PATIENCE, data.take(LISTING).read_to_end(&mut raw)).await.map_err(|_| broken())?;
        self.finished().await?;
        Ok(String::from_utf8_lossy(&raw).lines().filter_map(|line| entry(line, today)).collect())
    }

    /// Sends a file into the root folder of the card.
    pub async fn upload(&mut self, from: &Path, name: &str) -> Result<(), Fault> {
        let mut file = tokio::fs::File::open(from).await.map_err(|error| Fault::titled("Could Not Read the File", error.to_string()))?;
        let mut data = self.transfer(&format!("STOR /{name}")).await?;
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let count = file.read(&mut buffer).await.map_err(|error| Fault::titled("Could Not Read the File", error.to_string()))?;
            if count == 0 {
                break;
            }
            timeout(PATIENCE, data.write_all(&buffer[..count])).await.map_err(|_| broken())?.map_err(|_| broken())?;
        }
        timeout(PATIENCE, data.shutdown()).await.map_err(|_| broken())?.map_err(|_| broken())?;
        drop(data);
        self.finished().await
    }

    /// A transfer is announced and then confirmed; some servers do only the second.
    async fn finished(&mut self) -> Result<(), Fault> {
        if self.answer(&[125, 150, 226, 250]).await?.starts_with('1') {
            self.answer(&[226, 250]).await?;
        }
        Ok(())
    }

    pub async fn close(mut self) {
        let _ = self.write("QUIT").await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listings_are_read() {
        let today = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        let found = entry("-rw-rw-rw-   1 root  root   1234567 Feb 28 09:05 Мой  кубик 🚀.gcode.3mf\r", today).unwrap();
        assert_eq!((found.name.as_str(), found.size, found.date.as_str()), ("Мой  кубик 🚀.gcode.3mf", 1234567, "Feb 28 09:05"));
        let day = |last: &str, month: &str| moment(month, "28", last, today).map(|at| at.date().to_string());
        assert_eq!((day("09:05", "Feb").unwrap(), day("09:05", "Dec").unwrap(), day("2024", "Dec").unwrap()), ("2026-02-28".into(), "2025-12-28".into(), "2024-12-28".into()));
        assert_eq!((day("xx", "Dec"), day("99:99", "Dec")), (None, None));
        for bad in ["drwxr-xr-x 1 a b 0 Jan 1 2024 cache", "total 5", "", "-rw", "-rw-r--r-- 1 a b x Jan 1 2024 n", "-rw-r--r-- 1 a b 5 Jan 1 2024 ../n", "-rw-r--r-- 1 a b 5 Jan 1 2024 "] {
            assert_eq!(entry(bad, today), None, "{bad}");
        }
    }

    #[test]
    fn only_the_port_is_taken_from_an_answer() {
        assert_eq!(data_port("227 Entering Passive Mode (10,0,0,1,156,64)."), Some(40000));
        for bad in ["227 (1,2,3)", "227", "227 (1,2,3,4,5,999)", "227 (1,2,3,4,0,0)", ")("] {
            assert_eq!(data_port(bad), None, "{bad}");
        }
    }
}
