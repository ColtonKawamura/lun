//! A small SQLite binding for lun, written against the `libsqlite3` the system
//! already has: `/usr/lib/libsqlite3.dylib` on macOS, `libsqlite3.so` on Linux
//! (the `sqlite3` development package provides it; nothing is vendored and no
//! database engine is built from source). No crates; the only unsafe code is in
//! this file and is confined to the FFI calls.
//!
//! The API deliberately mirrors the subset of `rusqlite` that lun used
//! (`Connection`, `params!`, `query_row`, `query_map`, `Transaction`,
//! `Row::get`, `.optional()`), so `db.rs` reads the same as before. Behavior
//! that the old bundled build provided and the system library does not is set
//! explicitly in [`Connection::open`] (foreign keys on, recursive triggers off,
//! 5 s busy timeout).

use std::ffi::{c_char, c_int, c_void, CStr, CString, NulError};
use std::fmt;
use std::marker::PhantomData;
use std::ops::Deref;
use std::path::Path;
use std::ptr;
use std::time::Duration;

// ---------------------------------------------------------------------------
// FFI
// ---------------------------------------------------------------------------

#[link(name = "sqlite3")]
extern "C" {
    fn sqlite3_open_v2(filename: *const c_char, db: *mut *mut c_void, flags: c_int, vfs: *const c_char) -> c_int;
    fn sqlite3_close_v2(db: *mut c_void) -> c_int;
    fn sqlite3_extended_result_codes(db: *mut c_void, onoff: c_int) -> c_int;
    fn sqlite3_busy_timeout(db: *mut c_void, ms: c_int) -> c_int;
    fn sqlite3_errmsg(db: *mut c_void) -> *const c_char;
    fn sqlite3_errstr(rc: c_int) -> *const c_char;
    fn sqlite3_db_config(db: *mut c_void, op: c_int, ...) -> c_int;
    fn sqlite3_changes(db: *mut c_void) -> c_int;
    fn sqlite3_last_insert_rowid(db: *mut c_void) -> i64;
    fn sqlite3_get_autocommit(db: *mut c_void) -> c_int;

    fn sqlite3_prepare_v2(
        db: *mut c_void,
        sql: *const c_char,
        nbyte: c_int,
        stmt: *mut *mut c_void,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_step(stmt: *mut c_void) -> c_int;
    fn sqlite3_reset(stmt: *mut c_void) -> c_int;
    fn sqlite3_clear_bindings(stmt: *mut c_void) -> c_int;
    fn sqlite3_finalize(stmt: *mut c_void) -> c_int;

    fn sqlite3_bind_parameter_count(stmt: *mut c_void) -> c_int;
    fn sqlite3_bind_null(stmt: *mut c_void, i: c_int) -> c_int;
    fn sqlite3_bind_int64(stmt: *mut c_void, i: c_int, v: i64) -> c_int;
    fn sqlite3_bind_double(stmt: *mut c_void, i: c_int, v: f64) -> c_int;
    fn sqlite3_bind_text(stmt: *mut c_void, i: c_int, p: *const c_char, n: c_int, destructor: isize) -> c_int;
    fn sqlite3_bind_blob(stmt: *mut c_void, i: c_int, p: *const c_void, n: c_int, destructor: isize) -> c_int;
    fn sqlite3_bind_zeroblob(stmt: *mut c_void, i: c_int, n: c_int) -> c_int;

    fn sqlite3_column_count(stmt: *mut c_void) -> c_int;
    fn sqlite3_column_name(stmt: *mut c_void, i: c_int) -> *const c_char;
    fn sqlite3_column_type(stmt: *mut c_void, i: c_int) -> c_int;
    fn sqlite3_column_int64(stmt: *mut c_void, i: c_int) -> i64;
    fn sqlite3_column_double(stmt: *mut c_void, i: c_int) -> f64;
    fn sqlite3_column_text(stmt: *mut c_void, i: c_int) -> *const u8;
    fn sqlite3_column_blob(stmt: *mut c_void, i: c_int) -> *const u8;
    fn sqlite3_column_bytes(stmt: *mut c_void, i: c_int) -> c_int;
}

const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;
const SQLITE_INTEGER: c_int = 1;
const SQLITE_FLOAT: c_int = 2;
const SQLITE_TEXT: c_int = 3;
const SQLITE_BLOB: c_int = 4;
/// READWRITE | CREATE | URI | NOMUTEX: what rusqlite's `Connection::open` used.
const OPEN_FLAGS: c_int = 0x0002 | 0x0004 | 0x0040 | 0x8000;
const DBCONFIG_ENABLE_FKEY: c_int = 1002;
/// `SQLITE_TRANSIENT`: SQLite copies the bound bytes before the call returns.
const TRANSIENT: isize = -1;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Storage class of a column value, for error messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Type {
    Null,
    Integer,
    Real,
    Text,
    Blob,
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Type::Null => "Null",
            Type::Integer => "Integer",
            Type::Real => "Real",
            Type::Text => "Text",
            Type::Blob => "Blob",
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// SQLite returned an error. Holds the (extended) result code and the
    /// connection's error message.
    SqliteFailure(c_int, Option<String>),
    QueryReturnedNoRows,
    ExecuteReturnedResults,
    InvalidColumnIndex(usize),
    InvalidColumnName(String),
    InvalidColumnType(usize, String, Type),
    InvalidParameterCount(usize, usize),
    Utf8(usize),
    NulInString,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Primary result code (`SQLITE_CONSTRAINT`=19, `SQLITE_BUSY`=5, ...), when
    /// this is an engine error.
    pub fn code(&self) -> Option<c_int> {
        match self {
            Error::SqliteFailure(c, _) => Some(c & 0xff),
            _ => None,
        }
    }

    fn from_handle(db: *mut c_void, rc: c_int) -> Error {
        let msg = if db.is_null() {
            None
        } else {
            // Safety: `db` is a live connection handle; errmsg returns a
            // NUL-terminated string owned by SQLite, valid until the next call.
            let p = unsafe { sqlite3_errmsg(db) };
            if p.is_null() {
                None
            } else {
                Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
            }
        };
        Error::SqliteFailure(rc, msg)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SqliteFailure(rc, Some(msg)) => {
                let _ = rc;
                f.write_str(msg)
            }
            Error::SqliteFailure(rc, None) => {
                // Safety: errstr returns a static NUL-terminated string.
                let s = unsafe { CStr::from_ptr(sqlite3_errstr(*rc)) };
                f.write_str(&s.to_string_lossy())
            }
            Error::QueryReturnedNoRows => f.write_str("Query returned no rows"),
            Error::ExecuteReturnedResults => f.write_str("Execute returned results - did you mean to call query?"),
            Error::InvalidColumnIndex(i) => write!(f, "Invalid column index: {i}"),
            Error::InvalidColumnName(n) => write!(f, "Invalid column name: {n}"),
            Error::InvalidColumnType(i, name, t) => write!(f, "Invalid column type {t} at index: {i}, name: {name}"),
            Error::InvalidParameterCount(given, expected) => {
                write!(f, "Wrong number of parameters passed to query. Got {given}, needed {expected}")
            }
            Error::Utf8(i) => write!(f, "Invalid UTF-8 in column {i}"),
            Error::NulInString => f.write_str("String contains an interior NUL byte"),
        }
    }
}

impl std::error::Error for Error {}

impl From<NulError> for Error {
    fn from(_: NulError) -> Error {
        Error::NulInString
    }
}

// ---------------------------------------------------------------------------
// Values and parameters
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

/// Something that can be bound to a `?` parameter.
pub trait ToSql {
    fn to_sql(&self) -> Value;
}

impl ToSql for Value {
    fn to_sql(&self) -> Value {
        self.clone()
    }
}
impl ToSql for str {
    fn to_sql(&self) -> Value {
        Value::Text(self.to_string())
    }
}
impl ToSql for String {
    fn to_sql(&self) -> Value {
        Value::Text(self.clone())
    }
}
impl ToSql for bool {
    fn to_sql(&self) -> Value {
        Value::Integer(*self as i64)
    }
}
impl ToSql for f64 {
    fn to_sql(&self) -> Value {
        Value::Real(*self)
    }
}
impl ToSql for [u8] {
    fn to_sql(&self) -> Value {
        Value::Blob(self.to_vec())
    }
}
impl ToSql for Vec<u8> {
    fn to_sql(&self) -> Value {
        Value::Blob(self.clone())
    }
}
macro_rules! to_sql_int {
    ($($t:ty),*) => {$(
        impl ToSql for $t {
            fn to_sql(&self) -> Value {
                Value::Integer(*self as i64)
            }
        }
    )*};
}
to_sql_int!(i8, i16, i32, i64, isize, u8, u16, u32);
impl ToSql for u64 {
    fn to_sql(&self) -> Value {
        Value::Integer(i64::try_from(*self).unwrap_or(i64::MAX))
    }
}
impl ToSql for usize {
    fn to_sql(&self) -> Value {
        Value::Integer(i64::try_from(*self).unwrap_or(i64::MAX))
    }
}
impl<T: ToSql + ?Sized> ToSql for &T {
    fn to_sql(&self) -> Value {
        (**self).to_sql()
    }
}
impl<T: ToSql + ?Sized> ToSql for Box<T> {
    fn to_sql(&self) -> Value {
        (**self).to_sql()
    }
}
impl<T: ToSql> ToSql for Option<T> {
    fn to_sql(&self) -> Value {
        match self {
            Some(v) => v.to_sql(),
            None => Value::Null,
        }
    }
}

/// A set of positional parameters.
pub trait Params {
    fn into_values(self) -> Vec<Value>;
}

impl Params for () {
    fn into_values(self) -> Vec<Value> {
        Vec::new()
    }
}
impl Params for [&(dyn ToSql + Send + Sync); 0] {
    fn into_values(self) -> Vec<Value> {
        Vec::new()
    }
}
impl Params for &[&dyn ToSql] {
    fn into_values(self) -> Vec<Value> {
        self.iter().map(|p| p.to_sql()).collect()
    }
}
macro_rules! params_for_arrays {
    ($($n:literal)*) => {$(
        impl<T: ToSql> Params for [T; $n] {
            fn into_values(self) -> Vec<Value> {
                self.iter().map(|p| p.to_sql()).collect()
            }
        }
        impl<T: ToSql + ?Sized> Params for &[&T; $n] {
            fn into_values(self) -> Vec<Value> {
                self.iter().map(|p| p.to_sql()).collect()
            }
        }
    )*};
}
params_for_arrays!(1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32);

/// Parameters taken from an iterator ([`params_from_iter`]).
pub struct ParamsFromIter<I>(I);

pub fn params_from_iter<I>(iter: I) -> ParamsFromIter<I>
where
    I: IntoIterator,
    I::Item: ToSql,
{
    ParamsFromIter(iter)
}

impl<I> Params for ParamsFromIter<I>
where
    I: IntoIterator,
    I::Item: ToSql,
{
    fn into_values(self) -> Vec<Value> {
        self.0.into_iter().map(|p| p.to_sql()).collect()
    }
}

/// `params![a, b, c]`: heterogeneous positional parameters.
#[macro_export]
macro_rules! params {
    () => {
        &[] as &[&dyn $crate::sqlite::ToSql]
    };
    ($($param:expr),+ $(,)?) => {
        &[$(&$param as &dyn $crate::sqlite::ToSql),+] as &[&dyn $crate::sqlite::ToSql]
    };
}
pub use crate::params;

// ---------------------------------------------------------------------------
// Reading columns
// ---------------------------------------------------------------------------

/// Something a result column can be read into.
pub trait FromSql: Sized {
    fn from_column(row: &Row<'_>, idx: usize) -> Result<Self>;
}

fn column_type(row: &Row<'_>, idx: usize) -> Type {
    // Safety: idx was range-checked by `Row::get`; stmt is positioned on a row.
    match unsafe { sqlite3_column_type(row.stmt, idx as c_int) } {
        SQLITE_INTEGER => Type::Integer,
        SQLITE_FLOAT => Type::Real,
        SQLITE_TEXT => Type::Text,
        SQLITE_BLOB => Type::Blob,
        _ => Type::Null,
    }
}

fn type_error(row: &Row<'_>, idx: usize) -> Error {
    Error::InvalidColumnType(idx, row.column_name(idx), column_type(row, idx))
}

impl FromSql for i64 {
    fn from_column(row: &Row<'_>, idx: usize) -> Result<i64> {
        match column_type(row, idx) {
            Type::Integer => Ok(unsafe { sqlite3_column_int64(row.stmt, idx as c_int) }),
            _ => Err(type_error(row, idx)),
        }
    }
}

macro_rules! from_sql_int {
    ($($t:ty),*) => {$(
        impl FromSql for $t {
            fn from_column(row: &Row<'_>, idx: usize) -> Result<$t> {
                let v = i64::from_column(row, idx)?;
                <$t>::try_from(v).map_err(|_| type_error(row, idx))
            }
        }
    )*};
}
from_sql_int!(i8, i16, i32, isize, u8, u16, u32, u64, usize);

impl FromSql for bool {
    fn from_column(row: &Row<'_>, idx: usize) -> Result<bool> {
        Ok(i64::from_column(row, idx)? != 0)
    }
}

impl FromSql for f64 {
    fn from_column(row: &Row<'_>, idx: usize) -> Result<f64> {
        match column_type(row, idx) {
            Type::Real | Type::Integer => Ok(unsafe { sqlite3_column_double(row.stmt, idx as c_int) }),
            _ => Err(type_error(row, idx)),
        }
    }
}

impl FromSql for String {
    fn from_column(row: &Row<'_>, idx: usize) -> Result<String> {
        match column_type(row, idx) {
            Type::Text => {
                // Safety: call text() before bytes() as the SQLite docs require;
                // the pointer is valid until the next step/reset/finalize.
                let bytes = unsafe {
                    let p = sqlite3_column_text(row.stmt, idx as c_int);
                    let n = sqlite3_column_bytes(row.stmt, idx as c_int) as usize;
                    if p.is_null() || n == 0 {
                        &[][..]
                    } else {
                        std::slice::from_raw_parts(p, n)
                    }
                };
                String::from_utf8(bytes.to_vec()).map_err(|_| Error::Utf8(idx))
            }
            _ => Err(type_error(row, idx)),
        }
    }
}

impl FromSql for Vec<u8> {
    fn from_column(row: &Row<'_>, idx: usize) -> Result<Vec<u8>> {
        match column_type(row, idx) {
            Type::Blob | Type::Text => {
                let bytes = unsafe {
                    let p = sqlite3_column_blob(row.stmt, idx as c_int);
                    let n = sqlite3_column_bytes(row.stmt, idx as c_int) as usize;
                    if p.is_null() || n == 0 {
                        &[][..]
                    } else {
                        std::slice::from_raw_parts(p, n)
                    }
                };
                Ok(bytes.to_vec())
            }
            _ => Err(type_error(row, idx)),
        }
    }
}

impl FromSql for Value {
    fn from_column(row: &Row<'_>, idx: usize) -> Result<Value> {
        Ok(match column_type(row, idx) {
            Type::Null => Value::Null,
            Type::Integer => Value::Integer(i64::from_column(row, idx)?),
            Type::Real => Value::Real(f64::from_column(row, idx)?),
            Type::Text => Value::Text(String::from_column(row, idx)?),
            Type::Blob => Value::Blob(Vec::<u8>::from_column(row, idx)?),
        })
    }
}

impl<T: FromSql> FromSql for Option<T> {
    fn from_column(row: &Row<'_>, idx: usize) -> Result<Option<T>> {
        if column_type(row, idx) == Type::Null {
            Ok(None)
        } else {
            T::from_column(row, idx).map(Some)
        }
    }
}

/// How a column is addressed: by position or by name.
pub trait RowIndex {
    fn idx(&self, row: &Row<'_>) -> Result<usize>;
}

impl RowIndex for usize {
    fn idx(&self, row: &Row<'_>) -> Result<usize> {
        if *self < row.column_count() {
            Ok(*self)
        } else {
            Err(Error::InvalidColumnIndex(*self))
        }
    }
}

impl RowIndex for &str {
    fn idx(&self, row: &Row<'_>) -> Result<usize> {
        (0..row.column_count())
            .find(|&i| row.column_name(i).eq_ignore_ascii_case(self))
            .ok_or_else(|| Error::InvalidColumnName(self.to_string()))
    }
}

/// The row a statement is currently positioned on.
pub struct Row<'stmt> {
    stmt: *mut c_void,
    _marker: PhantomData<&'stmt ()>,
}

impl<'stmt> Row<'stmt> {
    pub fn get<I: RowIndex, T: FromSql>(&self, idx: I) -> Result<T> {
        let i = idx.idx(self)?;
        T::from_column(self, i)
    }

    pub fn column_count(&self) -> usize {
        // Safety: stmt is a live prepared statement.
        unsafe { sqlite3_column_count(self.stmt) as usize }
    }

    fn column_name(&self, idx: usize) -> String {
        column_name_of(self.stmt, idx)
    }
}

fn column_name_of(stmt: *mut c_void, idx: usize) -> String {
    // Safety: returns NULL or a NUL-terminated string valid until the next
    // call that re-prepares the statement; copied out immediately.
    let p = unsafe { sqlite3_column_name(stmt, idx as c_int) };
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

// ---------------------------------------------------------------------------
// Connection
// ---------------------------------------------------------------------------

pub struct Connection {
    db: *mut c_void,
}

// Safety: a connection may be moved between threads as long as only one thread
// uses it at a time (libsqlite3 is built THREADSAFE>=1). `Connection` is not
// `Sync`, so callers must wrap it in a Mutex to share it.
unsafe impl Send for Connection {}

/// Schema selector for pragmas (only `None` is used inside lun).
#[derive(Debug, Clone, Copy)]
pub enum DatabaseName<'a> {
    Main,
    Temp,
    Attached(&'a str),
}

impl Connection {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Connection> {
        let path = path.as_ref().to_str().ok_or(Error::NulInString)?;
        Self::open_raw(path)
    }

    pub fn open_in_memory() -> Result<Connection> {
        Self::open_raw(":memory:")
    }

    fn open_raw(path: &str) -> Result<Connection> {
        let c_path = CString::new(path)?;
        let mut db: *mut c_void = ptr::null_mut();
        // Safety: c_path outlives the call; `db` receives the handle.
        let rc = unsafe { sqlite3_open_v2(c_path.as_ptr(), &mut db, OPEN_FLAGS, ptr::null()) };
        if rc != SQLITE_OK {
            let err = Error::from_handle(db, rc);
            if !db.is_null() {
                unsafe { sqlite3_close_v2(db) };
            }
            return Err(err);
        }
        let conn = Connection { db };
        // Safety: live handle; defaults that the old bundled SQLite build had.
        unsafe {
            sqlite3_extended_result_codes(db, 1);
            // The bundled build used SQLITE_DEFAULT_FOREIGN_KEYS=1.
            sqlite3_db_config(db, DBCONFIG_ENABLE_FKEY, 1 as c_int, ptr::null_mut::<c_int>());
            sqlite3_busy_timeout(db, 5000);
        }
        // The bundled build had recursive triggers off; the system library
        // defaults them on.
        conn.execute_batch("PRAGMA recursive_triggers = OFF")?;
        Ok(conn)
    }

    fn error(&self, rc: c_int) -> Error {
        Error::from_handle(self.db, rc)
    }

    pub fn busy_timeout(&self, timeout: Duration) -> Result<()> {
        let ms = c_int::try_from(timeout.as_millis()).unwrap_or(c_int::MAX);
        // Safety: live handle.
        let rc = unsafe { sqlite3_busy_timeout(self.db, ms) };
        if rc == SQLITE_OK {
            Ok(())
        } else {
            Err(self.error(rc))
        }
    }

    pub fn prepare(&self, sql: &str) -> Result<Statement<'_>> {
        let (stmt, _tail) = self.prepare_raw(sql)?;
        Ok(Statement { conn: self, stmt })
    }

    /// Prepare the first statement of `sql`; returns it and the byte offset of
    /// the remaining text. The statement pointer is null for empty input.
    fn prepare_raw(&self, sql: &str) -> Result<(*mut c_void, usize)> {
        let mut stmt: *mut c_void = ptr::null_mut();
        let mut tail: *const c_char = ptr::null();
        let bytes = sql.as_bytes();
        let len = c_int::try_from(bytes.len()).map_err(|_| Error::SqliteFailure(18, Some("statement too long".into())))?;
        // Safety: `bytes` is valid for `len` bytes; SQLite does not need NUL
        // termination when nbyte is given.
        let rc = unsafe { sqlite3_prepare_v2(self.db, bytes.as_ptr() as *const c_char, len, &mut stmt, &mut tail) };
        if rc != SQLITE_OK {
            return Err(self.error(rc));
        }
        let used = if tail.is_null() { bytes.len() } else { (tail as usize).saturating_sub(bytes.as_ptr() as usize) };
        Ok((stmt, used.min(bytes.len())))
    }

    /// Run one statement that must not return rows; returns rows changed.
    pub fn execute<P: Params>(&self, sql: &str, params: P) -> Result<usize> {
        let mut stmt = self.prepare(sql)?;
        stmt.execute(params)
    }

    /// Run every statement in `sql`, ignoring any rows they return.
    pub fn execute_batch(&self, sql: &str) -> Result<()> {
        let mut rest = sql;
        while !rest.trim().is_empty() {
            let (stmt, used) = self.prepare_raw(rest)?;
            rest = &rest[used..];
            if stmt.is_null() {
                continue; // whitespace or comment only
            }
            let result = loop {
                // Safety: stmt is a live prepared statement.
                let rc = unsafe { sqlite3_step(stmt) };
                match rc {
                    SQLITE_ROW => continue,
                    SQLITE_DONE => break Ok(()),
                    _ => break Err(self.error(rc)),
                }
            };
            unsafe { sqlite3_finalize(stmt) };
            result?;
        }
        Ok(())
    }

    pub fn query_row<T, P, F>(&self, sql: &str, params: P, f: F) -> Result<T>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> Result<T>,
    {
        let mut stmt = self.prepare(sql)?;
        stmt.query_row(params, f)
    }

    pub fn last_insert_rowid(&self) -> i64 {
        // Safety: live handle.
        unsafe { sqlite3_last_insert_rowid(self.db) }
    }

    pub fn changes(&self) -> usize {
        unsafe { sqlite3_changes(self.db) as usize }
    }

    pub fn is_autocommit(&self) -> bool {
        unsafe { sqlite3_get_autocommit(self.db) != 0 }
    }

    /// `PRAGMA [schema.]name = value`.
    pub fn pragma_update<V: ToSql>(&self, schema: Option<DatabaseName<'_>>, name: &str, value: V) -> Result<()> {
        let mut sql = String::from("PRAGMA ");
        match schema {
            None | Some(DatabaseName::Main) => {}
            Some(DatabaseName::Temp) => sql.push_str("temp."),
            Some(DatabaseName::Attached(s)) => {
                sql.push_str(&quote_identifier(s));
                sql.push('.');
            }
        }
        sql.push_str(name);
        sql.push_str(" = ");
        match value.to_sql() {
            Value::Null => sql.push_str("NULL"),
            Value::Integer(i) => sql.push_str(&i.to_string()),
            Value::Real(f) => sql.push_str(&f.to_string()),
            Value::Text(s) => {
                if is_bare_word(&s) {
                    sql.push_str(&s);
                } else {
                    sql.push('\'');
                    sql.push_str(&s.replace('\'', "''"));
                    sql.push('\'');
                }
            }
            Value::Blob(_) => return Err(Error::SqliteFailure(1, Some("blob pragma value".into()))),
        }
        self.execute_batch(&sql)
    }

    /// `BEGIN DEFERRED` with an exclusive borrow, like rusqlite's.
    pub fn transaction(&mut self) -> Result<Transaction<'_>> {
        Transaction::begin(self)
    }

    /// `BEGIN DEFERRED` through a shared borrow (the caller must not nest).
    pub fn unchecked_transaction(&self) -> Result<Transaction<'_>> {
        Transaction::begin(self)
    }
}

fn is_bare_word(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn quote_identifier(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Safety: the handle is closed exactly once; close_v2 defers the real
        // close if statements are somehow still alive.
        unsafe { sqlite3_close_v2(self.db) };
    }
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Connection")
    }
}

// ---------------------------------------------------------------------------
// Transaction
// ---------------------------------------------------------------------------

/// An open transaction. Dropped without `commit()` it rolls back.
pub struct Transaction<'conn> {
    conn: &'conn Connection,
    done: bool,
}

impl<'conn> Transaction<'conn> {
    fn begin(conn: &'conn Connection) -> Result<Transaction<'conn>> {
        conn.execute_batch("BEGIN DEFERRED")?;
        Ok(Transaction { conn, done: false })
    }

    pub fn commit(mut self) -> Result<()> {
        self.done = true;
        self.conn.execute_batch("COMMIT")
    }

    pub fn rollback(mut self) -> Result<()> {
        self.done = true;
        self.conn.execute_batch("ROLLBACK")
    }
}

impl Deref for Transaction<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.conn
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.done && !self.conn.is_autocommit() {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
    }
}

// ---------------------------------------------------------------------------
// Statement, Rows
// ---------------------------------------------------------------------------

pub struct Statement<'conn> {
    conn: &'conn Connection,
    stmt: *mut c_void,
}

impl<'conn> Statement<'conn> {
    fn bind(&mut self, params: Vec<Value>) -> Result<()> {
        if self.stmt.is_null() {
            return Ok(());
        }
        // Safety (whole function): stmt is live and exclusively borrowed.
        unsafe {
            sqlite3_reset(self.stmt);
            sqlite3_clear_bindings(self.stmt);
        }
        let expected = unsafe { sqlite3_bind_parameter_count(self.stmt) } as usize;
        if params.len() != expected {
            return Err(Error::InvalidParameterCount(params.len(), expected));
        }
        for (i, v) in params.iter().enumerate() {
            let idx = (i + 1) as c_int;
            let rc = unsafe {
                match v {
                    Value::Null => sqlite3_bind_null(self.stmt, idx),
                    Value::Integer(n) => sqlite3_bind_int64(self.stmt, idx, *n),
                    Value::Real(f) => sqlite3_bind_double(self.stmt, idx, *f),
                    Value::Text(s) => {
                        let len = c_int::try_from(s.len()).map_err(|_| Error::SqliteFailure(18, Some("string too big".into())))?;
                        let p = if s.is_empty() { c"".as_ptr() } else { s.as_ptr() as *const c_char };
                        sqlite3_bind_text(self.stmt, idx, p, len, TRANSIENT)
                    }
                    Value::Blob(b) => {
                        if b.is_empty() {
                            sqlite3_bind_zeroblob(self.stmt, idx, 0)
                        } else {
                            let len = c_int::try_from(b.len()).map_err(|_| Error::SqliteFailure(18, Some("blob too big".into())))?;
                            sqlite3_bind_blob(self.stmt, idx, b.as_ptr() as *const c_void, len, TRANSIENT)
                        }
                    }
                }
            };
            if rc != SQLITE_OK {
                return Err(self.conn.error(rc));
            }
        }
        Ok(())
    }

    /// Bind `params` and run the statement to completion; returns rows changed.
    pub fn execute<P: Params>(&mut self, params: P) -> Result<usize> {
        self.bind(params.into_values())?;
        if self.stmt.is_null() {
            return Ok(0);
        }
        // Safety: stmt is live; reset afterwards so the statement holds no locks.
        let rc = unsafe { sqlite3_step(self.stmt) };
        let result = match rc {
            SQLITE_DONE => Ok(self.conn.changes()),
            SQLITE_ROW => Err(Error::ExecuteReturnedResults),
            _ => Err(self.conn.error(rc)),
        };
        unsafe { sqlite3_reset(self.stmt) };
        result
    }

    pub fn query<P: Params>(&mut self, params: P) -> Result<Rows<'_>> {
        self.bind(params.into_values())?;
        Ok(Rows {
            stmt: self.stmt,
            db: self.conn.db,
            row: Row { stmt: self.stmt, _marker: PhantomData },
            done: self.stmt.is_null(),
            _marker: PhantomData,
        })
    }

    pub fn query_map<T, P, F>(&mut self, params: P, f: F) -> Result<MappedRows<'_, F>>
    where
        P: Params,
        F: FnMut(&Row<'_>) -> Result<T>,
    {
        Ok(MappedRows { rows: self.query(params)?, map: f })
    }

    pub fn query_row<T, P, F>(&mut self, params: P, f: F) -> Result<T>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> Result<T>,
    {
        let mut rows = self.query(params)?;
        match rows.next()? {
            Some(row) => f(row),
            None => Err(Error::QueryReturnedNoRows),
        }
    }

    /// Does the query return at least one row?
    pub fn exists<P: Params>(&mut self, params: P) -> Result<bool> {
        let mut rows = self.query(params)?;
        Ok(rows.next()?.is_some())
    }

    pub fn column_count(&self) -> usize {
        if self.stmt.is_null() {
            0
        } else {
            unsafe { sqlite3_column_count(self.stmt) as usize }
        }
    }

    pub fn column_names(&self) -> Vec<String> {
        (0..self.column_count()).map(|i| column_name_of(self.stmt, i)).collect()
    }
}

impl fmt::Debug for Statement<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Statement")
    }
}

impl Drop for Statement<'_> {
    fn drop(&mut self) {
        if !self.stmt.is_null() {
            // Safety: finalized exactly once.
            unsafe { sqlite3_finalize(self.stmt) };
        }
    }
}

/// Result rows of a running query. Resets the statement when dropped.
pub struct Rows<'stmt> {
    stmt: *mut c_void,
    db: *mut c_void,
    row: Row<'stmt>,
    done: bool,
    _marker: PhantomData<&'stmt mut ()>,
}

impl<'stmt> Rows<'stmt> {
    /// Advance to the next row; `Ok(None)` at the end.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Option<&Row<'stmt>>> {
        if self.done {
            return Ok(None);
        }
        // Safety: stmt is live while `'stmt` borrows the statement.
        let rc = unsafe { sqlite3_step(self.stmt) };
        match rc {
            SQLITE_ROW => Ok(Some(&self.row)),
            SQLITE_DONE => {
                self.done = true;
                unsafe { sqlite3_reset(self.stmt) };
                Ok(None)
            }
            _ => {
                self.done = true;
                let err = Error::from_handle(self.db, rc);
                unsafe { sqlite3_reset(self.stmt) };
                Err(err)
            }
        }
    }
}

impl Drop for Rows<'_> {
    fn drop(&mut self) {
        if !self.stmt.is_null() {
            // Safety: stmt is live; reset releases read locks promptly.
            unsafe { sqlite3_reset(self.stmt) };
        }
    }
}

pub struct MappedRows<'stmt, F> {
    rows: Rows<'stmt>,
    map: F,
}

impl<T, F> Iterator for MappedRows<'_, F>
where
    F: FnMut(&Row<'_>) -> Result<T>,
{
    type Item = Result<T>;

    fn next(&mut self) -> Option<Result<T>> {
        match self.rows.next() {
            Ok(Some(row)) => Some((self.map)(row)),
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    }
}

// ---------------------------------------------------------------------------
// OptionalExtension
// ---------------------------------------------------------------------------

pub trait OptionalExtension<T> {
    /// Turn `QueryReturnedNoRows` into `Ok(None)`.
    fn optional(self) -> Result<Option<T>>;
}

impl<T> OptionalExtension<T> for Result<T> {
    fn optional(self) -> Result<Option<T>> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, n INTEGER, x REAL, b BLOB)").unwrap();
        c
    }

    #[test]
    fn round_trips_every_type() {
        let c = mem();
        c.execute(
            "INSERT INTO t (name, n, x, b) VALUES (?1, ?2, ?3, ?4)",
            params!["héllo 😀 \u{0} nul", i64::MIN, 2.5f64, vec![1u8, 2, 3]],
        )
        .unwrap();
        c.execute("INSERT INTO t (name, n, x, b) VALUES (?1, ?2, ?3, ?4)", params!["", i64::MAX, 0.0f64, Vec::<u8>::new()]).unwrap();
        c.execute("INSERT INTO t (name, n) VALUES (?1, ?2)", params![Option::<String>::None, Option::<i64>::None]).unwrap();
        let mut stmt = c.prepare("SELECT name, n, x, b FROM t ORDER BY id").unwrap();
        let rows: Vec<_> = stmt
            .query_map([], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<f64>>(2)?, r.get::<_, Option<Vec<u8>>>(3)?)))
            .unwrap()
            .collect::<Result<_>>()
            .unwrap();
        assert_eq!(rows[0], (Some("héllo 😀 \u{0} nul".into()), Some(i64::MIN), Some(2.5), Some(vec![1, 2, 3])));
        assert_eq!(rows[1], (Some("".into()), Some(i64::MAX), Some(0.0), Some(vec![])));
        assert_eq!(rows[2], (None, None, None, None));
    }

    #[test]
    fn strict_column_types_like_rusqlite() {
        let c = mem();
        c.execute("INSERT INTO t (name, n) VALUES ('a', 1)", []).unwrap();
        let e = c.query_row("SELECT name FROM t", [], |r| r.get::<_, i64>(0)).unwrap_err();
        assert!(matches!(e, Error::InvalidColumnType(0, _, Type::Text)), "{e}");
        let e = c.query_row("SELECT n FROM t", [], |r| r.get::<_, String>(0)).unwrap_err();
        assert!(matches!(e, Error::InvalidColumnType(0, _, Type::Integer)), "{e}");
        let e = c.query_row("SELECT x FROM t", [], |r| r.get::<_, String>(0)).unwrap_err();
        assert!(matches!(e, Error::InvalidColumnType(0, _, Type::Null)), "{e}");
        let e = c.query_row("SELECT n FROM t", [], |r| r.get::<_, i64>(3)).unwrap_err();
        assert_eq!(e, Error::InvalidColumnIndex(3));
        assert_eq!(c.query_row("SELECT n FROM t", [], |r| r.get::<_, i64>("n")).unwrap(), 1);
        assert_eq!(c.query_row("SELECT 1", [], |r| r.get::<_, bool>(0)).unwrap(), true);
        assert_eq!(c.query_row("SELECT 7", [], |r| r.get::<_, f64>(0)).unwrap(), 7.0);
    }

    #[test]
    fn query_row_no_rows_and_optional() {
        let c = mem();
        let e = c.query_row("SELECT id FROM t WHERE id = 99", [], |r| r.get::<_, i64>(0)).unwrap_err();
        assert_eq!(e, Error::QueryReturnedNoRows);
        let none = c.query_row("SELECT id FROM t WHERE id = 99", [], |r| r.get::<_, i64>(0)).optional().unwrap();
        assert_eq!(none, None);
    }

    #[test]
    fn errors_carry_the_engine_message() {
        let c = mem();
        c.execute("INSERT INTO t (id, name) VALUES (1, 'a')", []).unwrap();
        let e = c.execute("INSERT INTO t (id, name) VALUES (1, 'b')", []).unwrap_err();
        assert_eq!(e.to_string(), "UNIQUE constraint failed: t.id");
        assert_eq!(e.code(), Some(19));
        let e = c.prepare("SELEC 1").unwrap_err();
        assert!(e.to_string().contains("syntax error"), "{e}");
        let e = c.execute("INSERT INTO t (name) VALUES (?1)", []).unwrap_err();
        assert_eq!(e, Error::InvalidParameterCount(0, 1));
        let e = c.execute("SELECT 1", []).unwrap_err();
        assert_eq!(e, Error::ExecuteReturnedResults);
    }

    #[test]
    fn transactions_commit_and_roll_back_on_drop() {
        let mut c = mem();
        {
            let tx = c.transaction().unwrap();
            tx.execute("INSERT INTO t (name) VALUES ('kept')", []).unwrap();
            tx.commit().unwrap();
        }
        {
            let tx = c.unchecked_transaction().unwrap();
            tx.execute("INSERT INTO t (name) VALUES ('lost')", []).unwrap();
            // dropped: rolled back
        }
        let n: i64 = c.query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        assert!(c.is_autocommit());
        let tx = c.unchecked_transaction().unwrap();
        tx.execute("INSERT INTO t (name) VALUES ('x')", []).unwrap();
        tx.rollback().unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn params_forms() {
        let c = mem();
        c.execute("INSERT INTO t (name, n) VALUES (?1, ?2)", ["a".to_string(), "x".to_string()]).unwrap();
        c.execute("INSERT INTO t (name, n) VALUES (?1, ?2)", [&"b", &"y"]).unwrap();
        c.execute("INSERT INTO t (name, n) VALUES (?1, ?2)", params_from_iter(vec![Value::Text("c".into()), Value::Integer(3)])).unwrap();
        c.execute("INSERT INTO t (name) VALUES (?1)", [5i64]).unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM t WHERE name = ?1 OR id = ?2", params!["a", 4], |r| r.get(0)).unwrap();
        assert_eq!(n, 2);
        let p = String::from("b");
        let n: i64 = c.query_row("SELECT COUNT(*) FROM t WHERE name = ?1", [&p], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        assert_eq!(c.last_insert_rowid(), 4);
    }

    #[test]
    fn execute_batch_runs_every_statement_and_tolerates_rows() {
        let c = mem();
        c.execute_batch("INSERT INTO t (name) VALUES ('a'); -- comment\n INSERT INTO t (name) VALUES ('b'); SELECT 1; PRAGMA user_version = 7;").unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2);
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, 7);
        assert!(c.execute_batch("INSERT INTO nope VALUES (1)").is_err());
        c.execute_batch("").unwrap();
        c.execute_batch("  -- only a comment\n").unwrap();
    }

    #[test]
    fn pragma_update_and_old_build_defaults() {
        let c = mem();
        let fk: i64 = c.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).unwrap();
        assert_eq!(fk, 1, "bundled build had foreign keys on by default");
        let rt: i64 = c.query_row("PRAGMA recursive_triggers", [], |r| r.get(0)).unwrap();
        assert_eq!(rt, 0);
        let bt: i64 = c.query_row("PRAGMA busy_timeout", [], |r| r.get(0)).unwrap();
        assert_eq!(bt, 5000);
        c.pragma_update(None, "foreign_keys", "OFF").unwrap();
        let fk: i64 = c.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).unwrap();
        assert_eq!(fk, 0);
        c.pragma_update(None, "busy_timeout", 1234).unwrap();
        let bt: i64 = c.query_row("PRAGMA busy_timeout", [], |r| r.get(0)).unwrap();
        assert_eq!(bt, 1234);
    }

    #[test]
    fn foreign_keys_are_enforced_by_default() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE p (id INTEGER PRIMARY KEY); CREATE TABLE ch (p INTEGER REFERENCES p(id) ON DELETE CASCADE)").unwrap();
        let e = c.execute("INSERT INTO ch (p) VALUES (5)", []).unwrap_err();
        assert!(e.to_string().contains("FOREIGN KEY"), "{e}");
    }

    #[test]
    fn rows_iteration_and_early_drop_release_the_statement() {
        let c = mem();
        for i in 0..5 {
            c.execute("INSERT INTO t (n) VALUES (?1)", [i]).unwrap();
        }
        let mut stmt = c.prepare("SELECT n FROM t ORDER BY id").unwrap();
        {
            let mut rows = stmt.query([]).unwrap();
            assert_eq!(rows.next().unwrap().unwrap().get::<_, i64>(0).unwrap(), 0);
            // dropped mid-way
        }
        let all: Vec<i64> = stmt.query_map([], |r| r.get(0)).unwrap().collect::<Result<_>>().unwrap();
        assert_eq!(all, vec![0, 1, 2, 3, 4]);
        assert!(stmt.exists([]).unwrap());
        assert_eq!(stmt.column_names(), vec!["n".to_string()]);
        // the connection can write while the earlier statement is idle
        c.execute("DELETE FROM t", []).unwrap();
        assert!(!stmt.exists([]).unwrap());
    }

    #[test]
    fn open_file_wal_and_cross_connection_data_version() {
        let dir = std::env::temp_dir().join(format!("lun-sqlite-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.db");
        let a = Connection::open(&path).unwrap();
        a.pragma_update(None, "journal_mode", "WAL").unwrap();
        a.execute_batch("CREATE TABLE t (n)").unwrap();
        let b = Connection::open(&path).unwrap();
        let v1: i64 = b.query_row("PRAGMA data_version", [], |r| r.get(0)).unwrap();
        a.execute("INSERT INTO t VALUES (1)", []).unwrap();
        let v2: i64 = b.query_row("PRAGMA data_version", [], |r| r.get(0)).unwrap();
        assert_ne!(v1, v2, "data_version must change when another connection commits");
        let mode: String = b.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(mode, "wal");
        drop((a, b));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_failure_reports_a_message() {
        let e = Connection::open("/nonexistent-dir/for/lun/x.db").unwrap_err();
        assert!(e.to_string().contains("unable to open database file"), "{e}");
    }

    #[test]
    fn connection_moves_between_threads() {
        let c = mem();
        std::thread::spawn(move || {
            c.execute("INSERT INTO t (name) VALUES ('t')", []).unwrap();
        })
        .join()
        .unwrap();
    }
}
