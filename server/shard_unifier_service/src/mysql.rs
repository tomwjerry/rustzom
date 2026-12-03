// SPDX-License-Identifier: AGPL-3.0-or-later

use nel::Bytes;
use ryzom_mysql::{Connection, Error, Rows, Settings, field_bytes};
use std::{
    ffi::{CString, c_char, c_ulong},
    ptr,
};

struct Database {
    connection: Option<Connection>,
    error: CString,
    code: u32,
}

impl Database {
    fn finish<T>(&mut self, result: Result<T, Error>) -> Option<T> {
        match result {
            Ok(value) => {
                self.error = c"".into();
                self.code = 0;
                Some(value)
            }
            Err(error) => {
                self.error = error_text(error.message);
                self.code = error.code;
                None
            }
        }
    }

    fn with_connection<T>(
        &mut self,
        run: impl FnOnce(&mut Connection) -> Result<T, Error>,
    ) -> Option<T> {
        let result = self
            .connection
            .as_mut()
            .ok_or_else(|| Error::client(2006, "the database is not connected"))
            .and_then(run);
        self.finish(result)
    }
}

fn error_text(message: String) -> CString {
    CString::new(message.replace('\0', "�")).expect("removed NULs from the message")
}

fn text(data: &[u8]) -> Result<&str, Error> {
    std::str::from_utf8(data).map_err(|error| Error::client(2000, error.to_string()))
}

#[repr(C)]
struct Options {
    host: Bytes,
    user: Bytes,
    password: Bytes,
    database: Bytes,
    port: u32,
    require_local_tls: bool,
    found_rows: bool,
}

struct ResultRows {
    rows: Rows,
    fields: Vec<Option<Vec<u8>>>,
    pointers: Vec<*mut c_char>,
    lengths: Vec<c_ulong>,
    error: Option<CString>,
}

// The native wrapper owns each handle and uses it on its service thread.
// Borrowed strings live through the call. Row pointers live until the next
// fetch on that result or until the result is freed.
#[unsafe(no_mangle)]
extern "C" fn rz_sql_new() -> *mut Database {
    Box::into_raw(Box::new(Database {
        connection: None,
        error: c"".into(),
        code: 0,
    }))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rz_sql_close(database: *mut Database) {
    unsafe { drop(Box::from_raw(database)) };
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rz_sql_connect(database: &mut Database, options: Options) -> bool {
    let connect = || {
        let port = match options.port {
            0 => 3306,
            port => {
                u16::try_from(port).map_err(|_| Error::client(2000, "invalid database port"))?
            }
        };
        Connection::connect(Settings {
            host: text(unsafe { options.host.as_slice() })?,
            user: text(unsafe { options.user.as_slice() })?,
            password: text(unsafe { options.password.as_slice() })?,
            database: text(unsafe { options.database.as_slice() })?,
            port,
            require_local_tls: options.require_local_tls,
            found_rows: options.found_rows,
        })
    };
    database.connection = database.finish(connect());
    database.connection.is_some()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rz_sql_charset(database: &mut Database, name: Bytes) -> bool {
    database
        .with_connection(|_| {
            if unsafe { name.as_slice() }.eq_ignore_ascii_case(b"utf8mb4") {
                Ok(())
            } else {
                Err(Error::client(2000, "the Rust backend requires utf8mb4"))
            }
        })
        .is_some()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rz_sql_query(database: &mut Database, sql: Bytes) -> bool {
    database
        .with_connection(|connection| connection.query(text(unsafe { sql.as_slice() })?))
        .is_some()
}

#[unsafe(no_mangle)]
extern "C" fn rz_sql_error(database: &Database) -> *const c_char {
    database.error.as_ptr()
}

#[unsafe(no_mangle)]
extern "C" fn rz_sql_errno(database: &Database) -> u32 {
    database.code
}

#[unsafe(no_mangle)]
extern "C" fn rz_sql_affected(database: &Database) -> u64 {
    database
        .connection
        .as_ref()
        .map_or(0, Connection::affected_rows)
}

#[unsafe(no_mangle)]
extern "C" fn rz_sql_insert_id(database: &Database) -> u64 {
    database
        .connection
        .as_ref()
        .map_or(0, Connection::insert_id)
}

#[unsafe(no_mangle)]
extern "C" fn rz_sql_result(database: &mut Database, buffered: bool) -> *mut ResultRows {
    let Some(rows) = database
        .with_connection(|connection| connection.take_rows(buffered))
        .flatten()
    else {
        return ptr::null_mut();
    };
    let columns = rows.column_types.len();
    Box::into_raw(Box::new(ResultRows {
        rows,
        fields: Vec::with_capacity(columns),
        pointers: Vec::with_capacity(columns),
        lengths: Vec::with_capacity(columns),
        error: None,
    }))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rz_sql_free_result(result: *mut ResultRows) {
    unsafe { drop(Box::from_raw(result)) };
}

#[unsafe(no_mangle)]
extern "C" fn rz_sql_num_fields(result: &ResultRows) -> u32 {
    result.rows.column_types.len() as u32
}

#[unsafe(no_mangle)]
extern "C" fn rz_sql_num_rows(result: &ResultRows) -> u64 {
    result.rows.count as u64
}

#[unsafe(no_mangle)]
extern "C" fn rz_sql_field_type(result: &ResultRows, index: u32) -> i32 {
    result
        .rows
        .column_types
        .get(index as usize)
        .map_or(-1, |value| i32::from(*value))
}

#[unsafe(no_mangle)]
extern "C" fn rz_sql_fetch_row(result: &mut ResultRows) -> *mut *mut c_char {
    let row = match result.rows.next_row() {
        Ok(Some(row)) => row,
        Ok(None) => return ptr::null_mut(),
        Err(error) => {
            result.error = Some(error_text(error.message));
            return ptr::null_mut();
        }
    };
    result.fields.clear();
    result.pointers.clear();
    result.lengths.clear();
    result.fields.extend(
        row.into_iter()
            .zip(&result.rows.column_types)
            .map(|(value, column)| field_bytes(value, *column)),
    );
    for cell in &mut result.fields {
        let (pointer, length) = if let Some(bytes) = cell {
            let size = bytes.len() as c_ulong;
            bytes.push(0);
            (bytes.as_mut_ptr().cast(), size)
        } else {
            (ptr::null_mut(), 0)
        };
        result.pointers.push(pointer);
        result.lengths.push(length);
    }
    result.pointers.as_mut_ptr()
}

#[unsafe(no_mangle)]
extern "C" fn rz_sql_fetch_error(result: &ResultRows) -> *const c_char {
    result
        .error
        .as_ref()
        .map_or(ptr::null(), |error| error.as_ptr())
}

#[unsafe(no_mangle)]
extern "C" fn rz_sql_fetch_lengths(result: &mut ResultRows) -> *mut c_ulong {
    result.lengths.as_mut_ptr()
}
