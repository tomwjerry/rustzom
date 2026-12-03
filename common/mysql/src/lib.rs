// SPDX-License-Identifier: AGPL-3.0-or-later

use mysql::{
    Conn, OptsBuilder, Row, SslOpts, Statement, Value,
    consts::{CapabilityFlags, ColumnType},
    prelude::Queryable,
};
use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, Weak, mpsc},
    thread,
};

#[derive(Debug)]
pub struct Error {
    pub code: u32,
    pub message: String,
}

impl Error {
    pub fn client(code: u32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn disconnected() -> Self {
        Self::client(2013, "the database connection closed")
    }
}

impl From<mysql::Error> for Error {
    fn from(error: mysql::Error) -> Self {
        let code = match &error {
            mysql::Error::MySqlError(error) => u32::from(error.code),
            error if error.is_connectivity_error() => 2013,
            _ => 2000,
        };
        Self::client(code, error.to_string())
    }
}

pub struct Settings<'a> {
    pub host: &'a str,
    pub port: u16,
    pub user: &'a str,
    pub password: &'a str,
    pub database: &'a str,
    pub require_local_tls: bool,
    pub found_rows: bool,
}

fn endpoint(host: &str, require_local_tls: bool) -> (String, bool) {
    let host = if host.is_empty() { "localhost" } else { host };
    let local_name = host.eq_ignore_ascii_case("localhost");
    let loopback = local_name || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    let tls = require_local_tls || !loopback;
    let host = if local_name && !tls {
        // Keep the plaintext exception on the loopback interface even if the
        // OS resolver has a custom mapping for localhost.
        Ipv4Addr::LOCALHOST.to_string()
    } else {
        host.to_owned()
    };
    (host, tls)
}

type Fields = Vec<Value>;

enum RowSource {
    Stream {
        receiver: mpsc::Receiver<Result<Row, Error>>,
        lease: Arc<()>,
    },
    Buffered(std::vec::IntoIter<Fields>),
}

pub struct Rows {
    pub column_types: Vec<u8>,
    pub count: usize,
    source: RowSource,
}

impl Rows {
    pub fn next_row(&mut self) -> Result<Option<Fields>, Error> {
        match &mut self.source {
            RowSource::Buffered(rows) => Ok(rows.next()),
            RowSource::Stream { receiver, .. } => match receiver.recv() {
                Ok(Ok(row)) => Ok(Some(row.unwrap())),
                Ok(Err(error)) => Err(error),
                Err(_) => {
                    self.source = RowSource::Buffered(Vec::new().into_iter());
                    Ok(None)
                }
            },
        }
    }
}

#[derive(Default)]
struct Query {
    affected: u64,
    insert_id: u64,
    rows: Option<Rows>,
}

struct Request {
    sql: String,
    reply: mpsc::SyncSender<Result<Query, Error>>,
}

pub struct Connection {
    requests: mpsc::Sender<Request>,
    query: Query,
    streaming: Weak<()>,
}

impl Connection {
    pub fn connect(settings: Settings<'_>) -> Result<Self, Error> {
        let (host, tls) = endpoint(settings.host, settings.require_local_tls);
        let options = OptsBuilder::new()
            .ip_or_hostname(Some(host))
            .tcp_port(settings.port)
            .prefer_socket(false)
            .user(Some(settings.user))
            .pass(Some(settings.password))
            .db_name((!settings.database.is_empty()).then_some(settings.database))
            .ssl_opts(tls.then(SslOpts::default))
            .stmt_cache_size(0)
            .additional_capabilities(if settings.found_rows {
                CapabilityFlags::CLIENT_FOUND_ROWS
            } else {
                CapabilityFlags::empty()
            });
        let mut connection = Conn::new(options)?;
        connection.query_drop("SET NAMES utf8mb4")?;
        if connection.no_backslash_escape() {
            return Err(Error::client(
                2000,
                "NO_BACKSLASH_ESCAPES is incompatible with the shard's SQL escaping",
            ));
        }

        let (requests, receiver) = mpsc::channel::<Request>();
        // The worker owns the driver's connection while streaming its borrowed
        // result through a bounded channel. Dropping the reader drains the
        // result on the worker before it handles the next query.
        thread::Builder::new()
            .name("ryzom-mysql".into())
            .spawn(move || {
                for request in receiver {
                    execute(&mut connection, request);
                }
            })
            .map_err(|error| Error::client(2000, error.to_string()))?;
        Ok(Self {
            requests,
            query: Query::default(),
            streaming: Weak::new(),
        })
    }

    pub fn query(&mut self, sql: &str) -> Result<(), Error> {
        self.query = Query::default();
        if self.streaming.strong_count() != 0 {
            return Err(Error::client(2014, "a streamed result is still in use"));
        }
        let (reply, result) = mpsc::sync_channel(0);
        self.requests
            .send(Request {
                sql: sql.to_owned(),
                reply,
            })
            .map_err(|_| Error::disconnected())?;
        self.query = result.recv().map_err(|_| Error::disconnected())??;
        Ok(())
    }

    pub fn affected_rows(&self) -> u64 {
        self.query.affected
    }

    pub fn insert_id(&self) -> u64 {
        self.query.insert_id
    }

    pub fn take_rows(&mut self, buffered: bool) -> Result<Option<Rows>, Error> {
        let Some(mut rows) = self.query.rows.take() else {
            return Ok(None);
        };
        if buffered {
            let mut fields = Vec::new();
            while let Some(row) = rows.next_row()? {
                fields.push(row);
            }
            rows.count = fields.len();
            rows.source = RowSource::Buffered(fields.into_iter());
        } else if let RowSource::Stream { lease, .. } = &rows.source {
            self.streaming = Arc::downgrade(lease);
        }
        Ok(Some(rows))
    }
}

fn execute(connection: &mut Conn, request: Request) {
    if connection.no_backslash_escape() {
        let _ = request.reply.send(Err(Error::client(
            2000,
            "the session changed to NO_BACKSLASH_ESCAPES",
        )));
        return;
    }
    // Preparing a single statement keeps the server's one-statement boundary
    // even though the Rust driver's text protocol enables multi-statements.
    let statement = match connection.prep(request.sql) {
        Ok(statement) => statement,
        Err(error) => {
            let _ = request.reply.send(Err(error.into()));
            return;
        }
    };
    send_result(connection, &statement, request.reply);
    // The statement cache is disabled because the legacy SQL embeds values.
    // Release the server's statement once its result has been drained.
    let _ = connection.close(statement);
}

fn send_result(
    connection: &mut Conn,
    statement: &Statement,
    reply: mpsc::SyncSender<Result<Query, Error>>,
) {
    let mut result = match connection.exec_iter(statement, ()) {
        Ok(result) => result,
        Err(error) => {
            let _ = reply.send(Err(error.into()));
            return;
        }
    };
    let column_types: Vec<u8> = result
        .columns()
        .as_ref()
        .iter()
        .map(|column| column.column_type() as u8)
        .collect();
    let (send_rows, receiver) = mpsc::sync_channel(16);
    let rows = (!column_types.is_empty()).then_some(Rows {
        column_types,
        count: 0,
        source: RowSource::Stream {
            receiver,
            lease: Arc::new(()),
        },
    });
    let query = Query {
        affected: result.affected_rows(),
        insert_id: result.last_insert_id().unwrap_or_default(),
        rows,
    };
    if reply.send(Ok(query)).is_ok() {
        for row in &mut result {
            let failed = row.is_err();
            if send_rows.send(row.map_err(Error::from)).is_err() || failed {
                break;
            }
        }
    }
}

pub fn field_bytes(value: Value, column_type: u8) -> Option<Vec<u8>> {
    match value {
        Value::NULL => None,
        Value::Bytes(bytes) => Some(bytes),
        Value::Date(year, month, day, hour, minute, second, micros) => {
            let mut text = format!("{year:04}-{month:02}-{day:02}");
            if column_type != ColumnType::MYSQL_TYPE_DATE as u8
                && column_type != ColumnType::MYSQL_TYPE_NEWDATE as u8
            {
                text.push_str(&format!(" {hour:02}:{minute:02}:{second:02}"));
                if micros != 0 {
                    text.push_str(&format!(".{micros:06}"));
                }
            }
            Some(text.into_bytes())
        }
        Value::Time(negative, days, hours, minutes, seconds, micros) => {
            let hours = u64::from(days) * 24 + u64::from(hours);
            let sign = if negative { "-" } else { "" };
            let mut text = format!("{sign}{hours:02}:{minutes:02}:{seconds:02}");
            if micros != 0 {
                text.push_str(&format!(".{micros:06}"));
            }
            Some(text.into_bytes())
        }
        number => Some(number.as_sql(false).into_bytes()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_can_use_plain_tcp() {
        assert_eq!(endpoint("LOCALHOST", false), ("127.0.0.1".into(), false));
        assert_eq!(endpoint("::1", false), ("::1".into(), false));
        assert_eq!(endpoint("localhost", true), ("localhost".into(), true));
        assert_eq!(endpoint("db.example", false), ("db.example".into(), true));
    }
}
