//! Connections. Reading happens in a transaction that the server keeps read-only, whatever the
//! statement says; a change runs once, on its own connection, in one serializable transaction.
use super::address::{Address, Kind, Tls};
use super::sql::{Text, BYTES};
use futures_util::StreamExt;
use mysql_async::{consts::ColumnType, prelude::Queryable, DriverError, Params, Row as MyRow, SslOpts};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{future::Future, sync::{Arc, Mutex}, time::Duration};
use tokio_postgres::types::{Format, IsNull, ToSql, Type};

pub type Cell = Option<String>;

/// How long connecting and one statement may take.
const PATIENCE: Duration = Duration::from_secs(20);
pub const LONG: Duration = Duration::from_secs(240);

enum Link {
    Postgres(tokio_postgres::Client),
    Mysql(Box<mysql_async::Conn>),
}

/// The connection of the last read, so that typing in a search field does not connect every time.
static IDLE: Mutex<Option<(String, Link)>> = Mutex::new(None);

/// A value on its way to PostgreSQL, as text. The server reads it as the type that the statement
/// needs in that place, just as it reads a quoted constant.
#[derive(Debug)]
struct AsText(Option<String>);

impl ToSql for AsText {
    fn to_sql(&self, _: &Type, out: &mut tokio_postgres::types::private::BytesMut) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        Ok(match &self.0 {
            Some(text) => {
                out.extend_from_slice(text.as_bytes());
                IsNull::No
            }
            None => IsNull::Yes,
        })
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    fn encode_format(&self, _: &Type) -> Format {
        Format::Text
    }

    tokio_postgres::types::to_sql_checked!();
}

fn texts(values: &[Value]) -> Vec<AsText> {
    values
        .iter()
        .map(|value| {
            AsText(match value {
                Value::Null => None,
                Value::String(text) => Some(text.clone()),
                other => Some(other.to_string()),
            })
        })
        .collect()
}

fn typed(values: &[AsText]) -> Vec<(&(dyn ToSql + Sync), Type)> {
    values.iter().map(|value| (value as &(dyn ToSql + Sync), Type::UNKNOWN)).collect()
}

fn unhex(text: &str) -> Vec<u8> {
    text.as_bytes().chunks(2).filter_map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()).collect()
}

fn params(values: &[Value]) -> Params {
    if values.is_empty() {
        return Params::Empty;
    }
    Params::Positional(
        values
            .iter()
            .map(|value| match value {
                Value::Null => mysql_async::Value::NULL,
                Value::String(text) => mysql_async::Value::Bytes(text.as_bytes().to_vec()),
                Value::Object(binary) => mysql_async::Value::Bytes(unhex(binary.get("hex").and_then(Value::as_str).unwrap_or_default())),
                other => other
                    .as_i64()
                    .map(mysql_async::Value::Int)
                    .or_else(|| other.as_u64().map(mysql_async::Value::UInt))
                    .unwrap_or_else(|| mysql_async::Value::Bytes(other.to_string().into_bytes())),
            })
            .collect(),
    )
}

fn is_binary(column: &mysql_async::Column) -> bool {
    use ColumnType::*;
    const BINARY: u16 = 63;
    match column.column_type() {
        MYSQL_TYPE_BIT | MYSQL_TYPE_GEOMETRY => true,
        MYSQL_TYPE_TINY_BLOB | MYSQL_TYPE_MEDIUM_BLOB | MYSQL_TYPE_LONG_BLOB | MYSQL_TYPE_BLOB | MYSQL_TYPE_STRING | MYSQL_TYPE_VAR_STRING | MYSQL_TYPE_VARCHAR => {
            column.character_set() == BINARY
        }
        _ => false,
    }
}

/// A value of MySQL as the text its own client would show.
fn cell(value: mysql_async::Value, column: &mysql_async::Column) -> Cell {
    use mysql_async::Value as V;
    Some(match value {
        V::NULL => return None,
        V::Bytes(bytes) if is_binary(column) && column.column_type() != ColumnType::MYSQL_TYPE_JSON => {
            if bytes.len() > BYTES {
                return Some("bytes".into());
            }
            format!("0x{}", bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>())
        }
        V::Bytes(bytes) => String::from_utf8(bytes).unwrap_or_else(|_| "bytes".into()),
        V::Int(n) => n.to_string(),
        V::UInt(n) => n.to_string(),
        V::Float(n) => n.to_string(),
        V::Double(n) => n.to_string(),
        V::Date(year, month, day, hour, minute, second, micro) => {
            let date = format!("{year:04}-{month:02}-{day:02}");
            if matches!(column.column_type(), ColumnType::MYSQL_TYPE_DATE | ColumnType::MYSQL_TYPE_NEWDATE) {
                date
            } else {
                format!("{date} {hour:02}:{minute:02}:{second:02}{}", fraction(micro))
            }
        }
        V::Time(negative, days, hours, minutes, seconds, micro) => {
            let hours = u64::from(days) * 24 + u64::from(hours);
            format!("{}{hours:02}:{minutes:02}:{seconds:02}{}", if negative { "-" } else { "" }, fraction(micro))
        }
    })
}

fn fraction(micro: u32) -> String {
    if micro == 0 { String::new() } else { format!(".{micro:06}") }
}

// --- What went wrong --------------------------------------------------------------------------

const DISTRUST: &str = "The certificate of the server is not trusted. If your provider has its own certificate authority, download its certificate and add sslrootcert=/path/to/ca.pem to the address.";
const LOST: &str = "The connection to the database was lost.";

fn chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut all = error.to_string();
    let mut next = error.source();
    while let Some(inner) = next {
        all = format!("{all}: {inner}");
        next = inner.source();
    }
    all
}

/// Why no connection came about, for errors that say nothing useful themselves.
fn unreachable(error: &(dyn std::error::Error + 'static), address: &Address) -> String {
    let all = chain(error).to_lowercase();
    if all.contains("certificate") || all.contains("unknownissuer") || all.contains("notvalidforname") {
        DISTRUST.into()
    } else if all.contains("tls") || all.contains("ssl") {
        format!("The {} server and Tezbar could not agree on an encrypted connection. If the server has no encryption, add sslmode=disable to the address.", address.kind.title())
    } else {
        format!("Could not reach the {} server. Check the host and the port, and whether it accepts connections from this computer.", address.kind.title())
    }
}

fn postgres_error(error: &tokio_postgres::Error, address: &Address) -> String {
    let Some(db) = error.as_db_error() else {
        return if error.is_closed() { LOST.into() } else { unreachable(error, address) };
    };
    let said = match db.code().code() {
        "28P01" | "28000" => "The server refused the sign-in. Check the user name, the password and whether this user may connect.".into(),
        "3D000" => "The server has no database with this name.".into(),
        "57014" => "The database took too long to answer.".into(),
        "40001" | "40P01" => "Somebody else changed the same rows at the same moment.".into(),
        _ => [Some(db.message()), db.detail(), db.hint()].into_iter().flatten().collect::<Vec<_>>().join(" "),
    };
    address.scrub(&said)
}

fn mysql_error(error: &mysql_async::Error, address: &Address) -> String {
    use mysql_async::Error as E;
    let said = match error {
        E::Server(server) => match server.code {
            1045 | 1698 => "The server refused the sign-in. Check the user name, the password and whether this user may connect.".into(),
            1049 => "The server has no database with this name.".into(),
            1205 | 1213 => "Somebody else changed the same rows at the same moment.".into(),
            _ => server.message.clone(),
        },
        E::Driver(DriverError::ConnectionClosed) => LOST.into(),
        E::Driver(DriverError::PacketTooLarge) => "One of the values is too large.".into(),
        E::Driver(DriverError::UnknownAuthPlugin { .. } | DriverError::CleartextPluginDisabled | DriverError::MysqlOldPasswordDisabled) => {
            "The server asks for a way of signing in that Tezbar does not support.".into()
        }
        other => unreachable(other, address),
    };
    address.scrub(&said)
}

async fn within<T>(limit: Duration, work: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::time::timeout(limit, work).await.unwrap_or_else(|_| Err("The database took too long to answer.".into()))
}

// --- Connecting -------------------------------------------------------------------------------

/// The library is marked deprecated only because it has no post-quantum key exchange. The other
/// one needs a C compiler and an assembler on every build computer.
#[allow(deprecated)]
fn provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// Trusts the public certificate authorities and the one named in the address.
fn encryption(address: &Address) -> Result<rustls::ClientConfig, String> {
    use rustls::pki_types::{pem::PemObject, CertificateDer};
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(path) = &address.authority {
        const UNREADABLE: &str = "The certificate file named by sslrootcert could not be read. It has to be a PEM file.";
        let pem = std::fs::read(path).map_err(|_| UNREADABLE)?;
        let before = roots.len();
        for certificate in CertificateDer::pem_slice_iter(&pem) {
            roots.add(certificate.map_err(|_| UNREADABLE)?).map_err(|_| UNREADABLE)?;
        }
        if roots.len() == before {
            return Err(UNREADABLE.into());
        }
    }
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider()))
        .with_safe_default_protocol_versions()
        .map_err(|_| "Encrypted connections are not available")?;
    Ok(config.with_root_certificates(roots).with_no_client_auth())
}

async fn postgres(address: &Address) -> Result<Link, String> {
    use tokio_postgres::config::SslMode;
    let mut config = tokio_postgres::Config::new();
    config.host(&address.host).port(address.port).application_name("Tezbar").connect_timeout(PATIENCE);
    if !address.user.is_empty() {
        config.user(&address.user);
    }
    if let Some(password) = &address.password {
        config.password(password);
    }
    if let Some(database) = &address.database {
        config.dbname(database);
    }
    if let Some(options) = &address.options {
        config.options(options);
    }
    let failed = |error: tokio_postgres::Error| postgres_error(&error, address);
    // The other half of a connection does the talking; it ends when the client is dropped.
    let client = if address.tls == Tls::Off {
        let (client, connection) = config.ssl_mode(SslMode::Disable).connect(tokio_postgres::NoTls).await.map_err(failed)?;
        tokio::spawn(connection);
        client
    } else {
        config.ssl_mode(if address.tls == Tls::Require { SslMode::Require } else { SslMode::Prefer });
        let tls = tokio_postgres_rustls::MakeRustlsConnect::new(encryption(address)?);
        let (client, connection) = config.connect(tls).await.map_err(failed)?;
        tokio::spawn(connection);
        client
    };
    Ok(Link::Postgres(client))
}

async fn mysql(address: &Address) -> Result<Link, String> {
    // The driver takes the encryption library that the process has chosen.
    let _ = provider().install_default();
    let options = |encrypted: bool| {
        let authority = address.authority.iter().map(|path| std::path::PathBuf::from(path).into()).collect();
        mysql_async::OptsBuilder::default()
            .ip_or_hostname(&address.host)
            .tcp_port(address.port)
            .user(Some(&address.user))
            .pass(address.password.as_ref())
            .db_name(address.database.as_ref())
            .prefer_socket(false)
            // An update that sets the value a row already has still counts as one row.
            .client_found_rows(true)
            .max_allowed_packet(Some(64 * 1024 * 1024))
            .wait_timeout(Some(28_800))
            .enable_cleartext_plugin(encrypted)
            .ssl_opts(encrypted.then(|| SslOpts::default().with_root_certs(authority)))
    };
    if address.authority.is_some() {
        encryption(address)?;
    }
    let first = mysql_async::Conn::new(options(address.tls != Tls::Off)).await;
    let conn = match first {
        Err(mysql_async::Error::Driver(DriverError::NoClientSslFlagFromServer)) if address.tls == Tls::Prefer => {
            mysql_async::Conn::new(options(false)).await
        }
        other => other,
    };
    Ok(Link::Mysql(Box::new(conn.map_err(|error| mysql_error(&error, address))?)))
}

async fn connect(address: &Address) -> Result<Link, String> {
    within(PATIENCE, async {
        match address.kind {
            Kind::Postgres => postgres(address).await,
            Kind::Mysql => mysql(address).await,
        }
    })
    .await
}

impl Link {
    async fn command(&mut self, sql: &str, address: &Address) -> Result<(), String> {
        match self {
            Self::Postgres(client) => client.batch_execute(sql).await.map_err(|error| postgres_error(&error, address)),
            Self::Mysql(conn) => conn.query_drop(sql).await.map_err(|error| mysql_error(&error, address)),
        }
    }

    async fn start_reading(&mut self, limit: Duration, address: &Address) -> Result<(), String> {
        match self {
            Self::Postgres(_) => {
                let start = format!("START TRANSACTION READ ONLY; SET LOCAL statement_timeout = {}", limit.as_millis());
                self.command(&start, address).await
            }
            Self::Mysql(_) => {
                // GROUP BY over columns without a function, as the generated queries use it.
                self.command("SET SESSION sql_mode = ''", address).await?;
                self.command("START TRANSACTION READ ONLY", address).await
            }
        }
    }

    /// Hands every row of a query to `each`, which can stop the reading with an error.
    async fn stream(&mut self, text: &Text, address: &Address, mut each: impl FnMut(Vec<Cell>) -> Result<(), String>) -> Result<(), String> {
        let (sql, values) = text.bound(address.kind);
        match self {
            Self::Postgres(client) => {
                let failed = |error: tokio_postgres::Error| postgres_error(&error, address);
                let values = texts(&values);
                let rows = client.query_typed_raw(&sql, typed(&values)).await.map_err(failed)?;
                let mut rows = std::pin::pin!(rows);
                while let Some(row) = rows.next().await {
                    let row = row.map_err(failed)?;
                    let cells: Result<Vec<Cell>, _> = (0..row.len()).map(|at| row.try_get::<_, Cell>(at)).collect();
                    each(cells.map_err(failed)?)?;
                }
            }
            Self::Mysql(conn) => {
                let failed = |error: mysql_async::Error| mysql_error(&error, address);
                let mut result = conn.exec_iter(sql, params(&values)).await.map_err(failed)?;
                while let Some(mut row) = result.next().await.map_err(failed)? {
                    let row: &mut MyRow = &mut row;
                    let columns = row.columns();
                    each(columns.iter().enumerate().map(|(at, column)| cell(row.take(at).unwrap_or(mysql_async::Value::NULL), column)).collect())?;
                }
            }
        }
        Ok(())
    }

    /// Runs a changing statement and says how many rows it touched.
    async fn run(&mut self, text: &Text, address: &Address) -> Result<u64, String> {
        let (sql, values) = text.bound(address.kind);
        match self {
            Self::Postgres(client) => {
                let values = texts(&values);
                client.execute_typed(&sql, &typed(&values)).await.map_err(|error| postgres_error(&error, address))
            }
            Self::Mysql(conn) => {
                conn.exec_drop(sql, params(&values)).await.map_err(|error| mysql_error(&error, address))?;
                Ok(conn.affected_rows())
            }
        }
    }
}

// --- Reading ----------------------------------------------------------------------------------

/// A read-only transaction.
pub struct Reader<'a> {
    link: Link,
    address: &'a Address,
    limit: Duration,
}

/// A column of a query: where it comes from, as far as the database says.
pub struct Origin {
    pub name: String,
    pub type_id: u32,
    pub type_name: String,
    pub binary: bool,
    /// PostgreSQL gives numbers for the table and the column, MySQL gives names.
    pub numbers: Option<(u32, i16)>,
    pub names: Option<(String, String, String)>,
}

pub async fn reader(address: &Address, limit: Duration) -> Result<Reader<'_>, String> {
    let kept = IDLE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
    if let Some((_, mut link)) = kept.filter(|(raw, _)| *raw == address.raw) {
        // The server may have closed it meanwhile.
        if within(Duration::from_secs(3), link.start_reading(limit, address)).await.is_ok() {
            return Ok(Reader { link, address, limit });
        }
    }
    let mut link = connect(address).await?;
    within(PATIENCE, link.start_reading(limit, address)).await?;
    Ok(Reader { link, address, limit })
}

pub async fn quick(address: &Address) -> Result<Reader<'_>, String> {
    reader(address, PATIENCE).await
}

impl Reader<'_> {
    pub async fn rows(&mut self, text: &Text) -> Result<Vec<Vec<Cell>>, String> {
        let mut rows = vec![];
        self.each(text, |row| {
            rows.push(row);
            Ok(())
        })
        .await?;
        Ok(rows)
    }

    pub async fn each(&mut self, text: &Text, each: impl FnMut(Vec<Cell>) -> Result<(), String>) -> Result<(), String> {
        within(self.limit, self.link.stream(text, self.address, each)).await
    }

    /// The columns of a query, without running it.
    pub async fn columns(&mut self, sql: &str) -> Result<Vec<Origin>, String> {
        let address = self.address;
        within(self.limit, async {
            Ok(match &mut self.link {
                Link::Postgres(client) => {
                    let statement = client.prepare(sql).await.map_err(|error| postgres_error(&error, address))?;
                    statement
                        .columns()
                        .iter()
                        .map(|column| Origin {
                            name: column.name().to_owned(),
                            type_id: column.type_().oid(),
                            type_name: column.type_().name().to_owned(),
                            binary: *column.type_() == Type::BYTEA,
                            numbers: column.table_oid().zip(column.column_id()),
                            names: None,
                        })
                        .collect()
                }
                Link::Mysql(conn) => {
                    let statement = conn.prep(sql).await.map_err(|error| mysql_error(&error, address))?;
                    let columns = statement.columns();
                    let origins = columns
                        .iter()
                        .map(|column| {
                            let names = (column.schema_str().into_owned(), column.org_table_str().into_owned(), column.org_name_str().into_owned());
                            Origin {
                                name: column.name_str().into_owned(),
                                type_id: u32::from(column.column_type() as u8),
                                type_name: String::new(),
                                binary: is_binary(column),
                                numbers: None,
                                names: Some(names).filter(|(schema, table, name)| !schema.is_empty() && !table.is_empty() && !name.is_empty()),
                            }
                        })
                        .collect();
                    conn.close(statement).await.map_err(|error| mysql_error(&error, address))?;
                    origins
                }
            })
        })
        .await
    }

    /// Ends the transaction and keeps the connection for the next read.
    pub async fn finish(mut self) {
        if within(Duration::from_secs(3), self.link.command("ROLLBACK", self.address)).await.is_ok() {
            *IDLE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((self.address.raw.clone(), self.link));
        }
    }
}

// --- Changing ---------------------------------------------------------------------------------

/// How a row looked when the user saw it. The change is refused when it looks different now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub select: Text,
    pub expect: Vec<Cell>,
}

/// One change of one row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Statement {
    pub text: Text,
    pub check: Option<Check>,
    /// What changes, in words.
    pub about: String,
}

pub enum Failure {
    /// Nothing was changed.
    Nothing(String),
    /// The connection broke while the changes were being made final.
    Unknown(String),
}

fn compare(check: &Check, found: &[Vec<Cell>]) -> Result<(), String> {
    match found {
        [row] if *row == check.expect => Ok(()),
        [_] => Err("This row has been changed since it was shown. Refresh the list and look again.".into()),
        [] => Err("This row does not exist any more. Refresh the list.".into()),
        many => Err(format!("{} rows fit this key, so the row cannot be told apart.", many.len())),
    }
}

/// Looks whether the rows are still as the user saw them.
pub async fn verify(address: &Address, statements: &[Statement]) -> Result<(), String> {
    let mut reader = quick(address).await?;
    for check in statements.iter().filter_map(|s| s.check.as_ref()) {
        let found = reader.rows(&check.select).await?;
        compare(check, &found)?;
    }
    reader.finish().await;
    Ok(())
}

/// Runs all statements in one transaction, once. Every one has to touch exactly one row.
pub async fn change(address: &Address, statements: &[Statement]) -> Result<(), Failure> {
    let nothing = |error: String| Failure::Nothing(format!("{error} Nothing was changed."));
    // A connection of its own: a broken old one must not leave the outcome open.
    let mut link = connect(address).await.map_err(nothing)?;
    let work = async {
        match address.kind {
            Kind::Postgres => link.command("START TRANSACTION ISOLATION LEVEL SERIALIZABLE READ WRITE; SET LOCAL statement_timeout = 20000", address).await?,
            Kind::Mysql => {
                link.command("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE", address).await?;
                link.command("START TRANSACTION READ WRITE", address).await?;
            }
        }
        // All rows are locked and compared first, because a statement may change the row of the next.
        for check in statements.iter().filter_map(|s| s.check.as_ref()) {
            let (mut select, mut found) = (check.select.clone(), vec![]);
            select.sql(" FOR UPDATE");
            link.stream(&select, address, |row| {
                found.push(row);
                Ok(())
            })
            .await?;
            compare(check, &found)?;
        }
        for (at, statement) in statements.iter().enumerate() {
            let touched = link.run(&statement.text, address).await?;
            if touched != 1 {
                return Err(format!("Statement {} would have touched {touched} rows instead of one.", at + 1));
            }
        }
        Ok(())
    };
    if let Err(error) = within(Duration::from_secs(60), work).await {
        let _ = within(Duration::from_secs(3), link.command("ROLLBACK", address)).await;
        return Err(nothing(error));
    }
    let committed = tokio::time::timeout(PATIENCE, async {
        match &mut link {
            Link::Postgres(client) => client.batch_execute("COMMIT").await.map_err(|error| (error.as_db_error().is_some(), postgres_error(&error, address))),
            Link::Mysql(conn) => conn.query_drop("COMMIT").await.map_err(|error| (matches!(error, mysql_async::Error::Server(_)), mysql_error(&error, address))),
        }
    })
    .await;
    match committed {
        Ok(Ok(())) => {
            if let Link::Mysql(conn) = link {
                let _ = tokio::time::timeout(Duration::from_secs(3), conn.disconnect()).await;
            }
            Ok(())
        }
        // The server answered, and the answer was no.
        Ok(Err((true, error))) => Err(nothing(error)),
        _ => Err(Failure::Unknown(format!("{LOST} Nobody can say whether the changes were made. Go back, refresh and look before you try again."))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mysql_async::Value as V;
    use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};

    fn column(kind: ColumnType, charset: u16) -> mysql_async::Column {
        mysql_async::Column::new(kind).with_character_set(charset)
    }

    #[test]
    fn mysql_values_become_the_text_people_know() {
        let text = column(ColumnType::MYSQL_TYPE_VAR_STRING, 255);
        let raw = column(ColumnType::MYSQL_TYPE_STRING, 63);
        let show = |value, column: &mysql_async::Column| cell(value, column).unwrap_or("NULL".into());
        assert_eq!(show(V::NULL, &text), "NULL");
        assert_eq!(show(V::Bytes("Мир".into()), &text), "Мир");
        assert_eq!(show(V::Bytes(vec![0xff, 0xfe]), &text), "bytes");
        assert_eq!(show(V::Bytes(vec![0, 0xab]), &raw), "0x00ab");
        assert_eq!(show(V::Bytes(vec![0; 65]), &raw), "bytes");
        assert_eq!(show(V::Bytes(b"{}".to_vec()), &column(ColumnType::MYSQL_TYPE_JSON, 63)), "{}");
        assert_eq!(show(V::Double(0.1), &text), "0.1");
        assert_eq!(show(V::Date(2026, 1, 2, 0, 0, 0, 0), &column(ColumnType::MYSQL_TYPE_DATE, 63)), "2026-01-02");
        assert_eq!(show(V::Date(2026, 1, 2, 3, 4, 5, 60), &column(ColumnType::MYSQL_TYPE_DATETIME, 63)), "2026-01-02 03:04:05.000060");
        assert_eq!(show(V::Time(true, 1, 2, 3, 4, 0), &column(ColumnType::MYSQL_TYPE_TIME, 63)), "-26:03:04");
        assert_eq!(unhex("00aB"), [0, 0xab]);
    }

    #[test]
    fn a_row_has_to_look_as_it_did() {
        let check = Check { select: Text::default(), expect: vec![Some("1".into()), None] };
        assert!(compare(&check, &[vec![Some("1".into()), None]]).is_ok());
        assert!(compare(&check, &[vec![Some("1".into()), Some(String::new())]]).unwrap_err().contains("changed"));
        assert!(compare(&check, &[]).unwrap_err().contains("does not exist"));
        assert!(compare(&check, &[vec![], vec![]]).unwrap_err().contains("2 rows"));
    }

    /// A server that offers encryption with a certificate nobody has signed, and what it was sent.
    async fn unsigned(greeting: Vec<u8>, asked: usize, answer: &'static [u8]) -> (u16, String, tokio::task::JoinHandle<bool>) {
        let made = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
        let key = rustls::pki_types::PrivateKeyDer::try_from(made.key_pair.serialize_der()).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key)
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.write_all(&greeting).await.unwrap();
            stream.read_exact(&mut vec![0; asked]).await.unwrap();
            stream.write_all(answer).await.unwrap();
            // Whether the client went on after it saw the certificate.
            match tokio_rustls::TlsAcceptor::from(Arc::new(config)).accept(stream).await {
                Ok(mut stream) => stream.read_u8().await.is_ok(),
                Err(_) => false,
            }
        });
        (port, made.cert.pem(), server)
    }

    fn hello() -> Vec<u8> {
        // Protocol 10, a server that can encrypt, and nothing more than the driver needs.
        let mut packet = vec![10];
        packet.extend(b"8.4.0\0");
        packet.extend([1, 0, 0, 0]);
        packet.extend(b"12345678\0");
        let able: u32 = 0x0000_0001 | 0x0000_0008 | 0x0000_0200 | 0x0000_0800 | 0x0000_8000 | 0x0008_0000;
        packet.extend(&able.to_le_bytes()[..2]);
        packet.extend([255, 2, 0]);
        packet.extend(&able.to_le_bytes()[2..]);
        packet.push(21);
        packet.extend([0; 10]);
        packet.extend(b"123456789012\0caching_sha2_password\0");
        let mut all = u32::try_from(packet.len()).unwrap().to_le_bytes()[..3].to_vec();
        all.push(0);
        all.extend(packet);
        all
    }

    async fn refuses_and_accepts(scheme: &str, greeting: Vec<u8>, asked: usize, answer: &'static [u8]) {
        let (port, _, server) = unsigned(greeting.clone(), asked, answer).await;
        let address = Address::parse(&format!("{scheme}://u:hunter2@localhost:{port}/x?sslmode=require")).unwrap();
        let error = connect(&address).await.err().unwrap();
        assert!(error.contains("not trusted") && !error.contains("hunter2"), "{error}");
        assert!(!server.await.unwrap(), "the client talked to a server it does not trust");

        let folder = tempfile::tempdir().unwrap();
        let (port, pem, server) = unsigned(greeting, asked, answer).await;
        let file = folder.path().join("ca.pem");
        std::fs::write(&file, pem).unwrap();
        let mut address = Address::parse(&format!("{scheme}://u:hunter2@localhost:{port}/x")).unwrap();
        (address.tls, address.authority) = (Tls::Require, Some(file.to_string_lossy().into_owned()));
        assert!(connect(&address).await.is_err());
        assert!(server.await.unwrap(), "the client did not accept the named authority");
        address.authority = Some(folder.path().join("none.pem").to_string_lossy().into_owned());
        assert!(connect(&address).await.err().unwrap().contains("PEM"));
    }

    #[tokio::test]
    async fn postgres_certificates_are_checked() {
        refuses_and_accepts("postgres", vec![], 8, b"S").await;
    }

    #[tokio::test]
    async fn mysql_certificates_are_checked() {
        refuses_and_accepts("mysql", hello(), 36, b"").await;
    }
}
