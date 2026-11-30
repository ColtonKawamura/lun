//! Request-body deserialization with the same results as the serde_json +
//! serde_path_to_error stack that the previous `Json` extractor used.
//!
//! Each request struct is described by a [`Schema`] (field names, which fields
//! are required, field types). [`from_body`] reads the bytes the way serde_json
//! reads them, so that:
//!
//! * a syntax error or a type error is reported at the same line and column
//!   (serde_json counts consumed bytes; peeked errors are one further);
//! * the message carries serde_path_to_error's path (`items[0].t: ...`), also
//!   for syntax errors inside a value;
//! * a struct also accepts the positional array form, with serde's
//!   `invalid length` and `trailing characters` rules;
//! * the first error in document order wins, and trailing bytes after the
//!   document are checked last.
//!
//! The result is a [`Value`] object holding every declared field (defaults
//! filled in), which the handlers read with `Map::opt_*`. Rejections are
//! [`Rejection`]s with the status and body the previous server sent (400 for syntax, 422 for
//! data errors, by serde_json's error category).

use crate::json::{Map, Number, Value};

/// Recursion limit for nested arrays/objects (serde_json's default).
const MAX_DEPTH: usize = 128;

/// Type of one field.
#[derive(Clone, Copy, Debug)]
pub enum Ty {
    /// `String`.
    Str,
    /// `Option<String>`, also `Option<Option<String>>` (null and absent are
    /// both `None` in serde, so the outer option is all that exists in JSON).
    OptStr,
    /// `i64`.
    I64,
    /// `Option<i64>`.
    OptI64,
    /// `bool`.
    Bool,
    /// `Vec<T>` where `T` is the struct described by the schema.
    Seq(&'static Schema),
    /// A nested struct.
    Struct(&'static Schema),
}

/// One field of a request struct.
#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub name: &'static str,
    /// No `#[serde(default)]`: a missing field is an error.
    pub required: bool,
    pub ty: Ty,
}

/// A request struct: its Rust name (used in error messages) and fields in
/// declaration order.
#[derive(Debug)]
pub struct Schema {
    pub name: &'static str,
    pub fields: &'static [Field],
}

/// A rejected body: the HTTP status and the text the previous server put in the response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    pub status: u16,
    pub body: String,
}

/// Parse `bytes` as a `schema` struct, like the previous `Json` extractor.
pub fn from_body(bytes: &[u8], schema: &'static Schema) -> Result<Value, Rejection> {
    let mut de = De { s: bytes, i: 0, path: Vec::new(), depth: 0 };
    match de.value(&Ty::Struct(schema)) {
        Err(e) => Err(e.rejection(&de)),
        Ok(v) => match de.end() {
            Ok(()) => Ok(v),
            Err(e) => Err(e.rejection(&de)),
        },
    }
}

#[derive(Clone, Debug)]
enum Seg {
    Key(String),
    Index(usize),
}

/// A deserialization error, before its position is rendered.
#[derive(Debug)]
struct E {
    /// serde_json's `Message` errors (type/value/length/missing/duplicate).
    data: bool,
    msg: String,
    /// Path of the value being read when the error was raised.
    path: String,
    /// Byte offset for the line/column; `None` until serde_json positions it
    /// (see `De::fix`).
    pos: Option<usize>,
}

impl E {
    fn rejection(&self, de: &De<'_>) -> Rejection {
        let pos = self.pos.unwrap_or(de.i).min(de.s.len());
        let (line, col) = line_col(de.s, pos);
        let mut text = String::new();
        if !self.path.is_empty() {
            text.push_str(&self.path);
            text.push_str(": ");
        }
        text.push_str(&format!("{} at line {line} column {col}", self.msg));
        if self.data {
            Rejection {
                status: 422,
                body: format!("Failed to deserialize the JSON body into the target type: {text}"),
            }
        } else {
            Rejection {
                status: 400,
                body: format!("Failed to parse the request body as JSON: {text}"),
            }
        }
    }
}

/// serde_json's position: 1-based line, column = bytes before `index` on that line.
fn line_col(s: &[u8], index: usize) -> (usize, usize) {
    let upto = &s[..index.min(s.len())];
    let line_start = upto.iter().rposition(|&b| b == b'\n').map(|p| p + 1).unwrap_or(0);
    let line = 1 + upto[..line_start].iter().filter(|&&b| b == b'\n').count();
    (line, index - line_start)
}

struct De<'a> {
    s: &'a [u8],
    i: usize,
    path: Vec<Seg>,
    depth: usize,
}

type R<T> = Result<T, E>;

/// A parsed JSON number, classified like serde_json's `ParserNumber`.
#[derive(Clone, Copy)]
enum Num {
    Int(i64),
    UInt(u64),
    Float(f64),
}

impl<'a> De<'a> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    /// Next byte, consumed.
    fn next(&mut self) -> Option<u8> {
        let c = self.peek();
        if c.is_some() {
            self.i += 1;
        }
        c
    }

    /// Skip whitespace; the next byte (not consumed) or `None` at the end.
    fn ws(&mut self) -> Option<u8> {
        while let Some(b' ' | b'\n' | b'\t' | b'\r') = self.peek() {
            self.i += 1;
        }
        self.peek()
    }

    fn path_string(&self) -> String {
        let mut out = String::new();
        for seg in &self.path {
            match seg {
                Seg::Key(k) => {
                    if !out.is_empty() {
                        out.push('.');
                    }
                    out.push_str(k);
                }
                Seg::Index(i) => out.push_str(&format!("[{i}]")),
            }
        }
        out
    }

    /// Syntax error at an explicit byte offset.
    fn syn_at(&self, msg: &str, pos: usize) -> E {
        E { data: false, msg: msg.to_string(), path: self.path_string(), pos: Some(pos) }
    }

    /// serde_json `error()`: positioned after the bytes consumed so far.
    fn syn(&self, msg: &str) -> E {
        self.syn_at(msg, self.i)
    }

    /// serde_json `peek_error()`: positioned at the next byte (one past the
    /// current index, capped at the end of input).
    fn peek_err(&self, msg: &str) -> E {
        self.syn_at(msg, (self.i + 1).min(self.s.len()))
    }

    /// Data error (serde's `Error::custom`-style): positioned later by `fix`.
    fn custom(&self, msg: String) -> E {
        E { data: true, msg, path: self.path_string(), pos: None }
    }

    /// Data error positioned at the current index (serde_json's
    /// `peek_invalid_type` fixes the position right away).
    fn invalid_type_here(&self, unexp: &str, expected: &str) -> E {
        E {
            data: true,
            msg: format!("invalid type: {unexp}, expected {expected}"),
            path: self.path_string(),
            pos: Some(self.i),
        }
    }

    /// serde_json's `fix_position`: a data error with no position takes the
    /// current index (after any `end_map`/`end_seq` consumed its closer).
    fn fix(&self, mut e: E) -> E {
        if e.pos.is_none() {
            e.pos = Some(self.i);
        }
        e
    }

    fn enter(&mut self) -> R<()> {
        if self.depth >= MAX_DEPTH {
            return Err(self.peek_err("recursion limit exceeded"));
        }
        self.depth += 1;
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    fn with_seg<T>(&mut self, seg: Seg, f: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        self.path.push(seg);
        let r = f(self);
        self.path.pop();
        r
    }

    /// Whole document done: only whitespace may follow (serde_json `end()`).
    fn end(&mut self) -> R<()> {
        match self.ws() {
            None => Ok(()),
            Some(_) => Err(self.peek_err("trailing characters")),
        }
    }

    /// Read a value of type `ty` (serde's `Deserialize` for that type).
    fn value(&mut self, ty: &Ty) -> R<Value> {
        match ty {
            Ty::Str => match self.ws() {
                None => Err(self.peek_err("EOF while parsing a value")),
                Some(b'"') => self.string().map(Value::String),
                Some(_) => self.invalid_type_or_error("a string"),
            },
            Ty::OptStr => match self.ws() {
                Some(b'n') => {
                    self.i += 1;
                    self.ident(b"ull")?;
                    Ok(Value::Null)
                }
                _ => self.value(&Ty::Str),
            },
            Ty::I64 => self.int_value("i64"),
            Ty::OptI64 => match self.ws() {
                Some(b'n') => {
                    self.i += 1;
                    self.ident(b"ull")?;
                    Ok(Value::Null)
                }
                _ => self.int_value("i64"),
            },
            Ty::Bool => match self.ws() {
                None => Err(self.peek_err("EOF while parsing a value")),
                Some(b't') => {
                    self.i += 1;
                    self.ident(b"rue")?;
                    Ok(Value::Bool(true))
                }
                Some(b'f') => {
                    self.i += 1;
                    self.ident(b"alse")?;
                    Ok(Value::Bool(false))
                }
                Some(_) => self.invalid_type_or_error("a boolean"),
            },
            Ty::Seq(schema) => match self.ws() {
                None => Err(self.peek_err("EOF while parsing a value")),
                Some(b'[') => self.array_of(&Ty::Struct(schema)),
                Some(_) => self.invalid_type_or_error("a sequence"),
            },
            Ty::Struct(schema) => self.struct_value(schema),
        }
    }

    /// `i64` from a number. Non-integers and out-of-range values are data
    /// errors positioned after the number.
    fn int_value(&mut self, expected: &str) -> R<Value> {
        match self.ws() {
            None => Err(self.peek_err("EOF while parsing a value")),
            Some(b'-' | b'0'..=b'9') => {
                let n = self.number()?;
                match n {
                    Num::Int(i) => Ok(Value::Number(Number::Int(i))),
                    Num::UInt(u) => Err(E {
                        data: true,
                        msg: format!("invalid value: integer `{u}`, expected {expected}"),
                        path: self.path_string(),
                        pos: Some(self.i),
                    }),
                    Num::Float(f) => Err(E {
                        data: true,
                        msg: format!("invalid type: floating point `{}`, expected {expected}", float_text(f)),
                        path: self.path_string(),
                        pos: Some(self.i),
                    }),
                }
            }
            Some(_) => self.invalid_type_or_error(expected),
        }
    }

    /// serde_json `peek_invalid_type`: consume a scalar (so the message can
    /// name it), or describe an array/object without entering it.
    fn invalid_type_or_error(&mut self, expected: &str) -> R<Value> {
        let unexp = match self.ws() {
            Some(b'n') => {
                self.i += 1;
                self.ident(b"ull")?;
                "null".to_string()
            }
            Some(b't') => {
                self.i += 1;
                self.ident(b"rue")?;
                "boolean `true`".to_string()
            }
            Some(b'f') => {
                self.i += 1;
                self.ident(b"alse")?;
                "boolean `false`".to_string()
            }
            Some(b'-' | b'0'..=b'9') => match self.number()? {
                Num::Int(i) => format!("integer `{i}`"),
                Num::UInt(u) => format!("integer `{u}`"),
                Num::Float(f) => format!("floating point `{}`", float_text(f)),
            },
            Some(b'"') => {
                let s = self.string()?;
                format!("string {:?}", s)
            }
            Some(b'[') => "sequence".to_string(),
            Some(b'{') => "map".to_string(),
            _ => return Err(self.peek_err("expected value")),
        };
        Err(self.invalid_type_here(&unexp, expected))
    }

    fn ident(&mut self, word: &[u8]) -> R<()> {
        for &expected in word {
            match self.next() {
                None => return Err(self.syn("EOF while parsing a value")),
                Some(c) if c != expected => return Err(self.syn("expected ident")),
                Some(_) => {}
            }
        }
        Ok(())
    }

    /// A `Vec<T>` of structs (the array has been detected but not consumed).
    fn array_of(&mut self, elem: &Ty) -> R<Value> {
        self.enter()?;
        self.i += 1; // '['
        let mut items = Vec::new();
        let mut first = true;
        let res = (|| -> R<()> {
            let mut idx = 0usize;
            while self.has_next_element(&mut first)? {
                let v = self.with_seg(Seg::Index(idx), |de| de.value(elem))?;
                items.push(v);
                idx += 1;
            }
            Ok(())
        })();
        let end = self.end_seq();
        self.leave();
        match (res, end) {
            (Ok(()), Ok(())) => Ok(Value::Array(items)),
            (Err(e), _) | (Ok(()), Err(e)) => Err(self.fix(e)),
        }
    }

    /// serde_json `has_next_element` for a sequence access.
    fn has_next_element(&mut self, first: &mut bool) -> R<bool> {
        let peek = match self.ws() {
            Some(b) => b,
            None => return Err(self.peek_err("EOF while parsing a list")),
        };
        if peek == b']' {
            Ok(false)
        } else if *first {
            *first = false;
            Ok(true)
        } else if peek == b',' {
            self.i += 1;
            match self.ws() {
                Some(b']') => Err(self.peek_err("trailing comma")),
                Some(_) => Ok(true),
                None => Err(self.peek_err("EOF while parsing a value")),
            }
        } else {
            Err(self.peek_err("expected `,` or `]`"))
        }
    }

    fn end_seq(&mut self) -> R<()> {
        match self.ws() {
            Some(b']') => {
                self.i += 1;
                Ok(())
            }
            Some(b',') => {
                self.i += 1;
                match self.ws() {
                    Some(b']') => Err(self.peek_err("trailing comma")),
                    _ => Err(self.peek_err("trailing characters")),
                }
            }
            Some(_) => Err(self.peek_err("trailing characters")),
            None => Err(self.peek_err("EOF while parsing a list")),
        }
    }

    fn end_map(&mut self) -> R<()> {
        match self.ws() {
            Some(b'}') => {
                self.i += 1;
                Ok(())
            }
            Some(b',') => Err(self.peek_err("trailing comma")),
            Some(_) => Err(self.peek_err("trailing characters")),
            None => Err(self.peek_err("EOF while parsing an object")),
        }
    }

    /// serde's derived `Deserialize` for a struct, from an object or an array.
    fn struct_value(&mut self, schema: &'static Schema) -> R<Value> {
        let r = match self.ws() {
            None => Err(self.peek_err("EOF while parsing a value")),
            Some(b'[') => {
                self.enter()?;
                self.i += 1;
                let ret = self.struct_seq(schema);
                let end = self.end_seq();
                self.leave();
                combine(ret, end)
            }
            Some(b'{') => {
                self.enter()?;
                self.i += 1;
                let ret = self.struct_map(schema);
                let end = self.end_map();
                self.leave();
                combine(ret, end)
            }
            Some(_) => self.invalid_type_or_error(&format!("struct {}", schema.name)).map(|_| Value::Null),
        };
        match r {
            Ok(v) => Ok(v),
            Err(e) => Err(self.fix(e)),
        }
    }

    fn struct_map(&mut self, schema: &'static Schema) -> R<Value> {
        let mut vals: Vec<Option<Value>> = vec![None; schema.fields.len()];
        let mut first = true;
        loop {
            match self.ws() {
                None => return Err(self.peek_err("EOF while parsing an object")),
                Some(b'}') => break,
                Some(c) => {
                    if first {
                        first = false;
                        if c != b'"' {
                            return Err(self.peek_err("key must be a string"));
                        }
                    } else if c == b',' {
                        self.i += 1;
                        match self.ws() {
                            Some(b'"') => {}
                            Some(b'}') => return Err(self.peek_err("trailing comma")),
                            Some(_) => return Err(self.peek_err("key must be a string")),
                            None => return Err(self.peek_err("EOF while parsing a value")),
                        }
                    } else {
                        return Err(self.peek_err("expected `,` or `}`"));
                    }
                }
            }
            let key = self.string()?;
            let idx = schema.fields.iter().position(|f| f.name == key);
            match idx {
                Some(idx) => {
                    if vals[idx].is_some() {
                        return Err(self.custom(format!("duplicate field `{key}`")));
                    }
                    self.colon()?;
                    let ty = schema.fields[idx].ty;
                    let v = self.with_seg(Seg::Key(key), |de| de.value(&ty))?;
                    vals[idx] = Some(v);
                }
                None => {
                    self.colon()?;
                    self.with_seg(Seg::Key(key), |de| de.skip_value())?;
                }
            }
        }
        let mut out = Map::new();
        for (f, v) in schema.fields.iter().zip(vals) {
            match v {
                Some(v) => {
                    out.insert(f.name.to_string(), v);
                }
                None if f.required => return Err(self.custom(format!("missing field `{}`", f.name))),
                None => {
                    out.insert(f.name.to_string(), default_of(&f.ty));
                }
            }
        }
        Ok(Value::Object(out))
    }

    fn struct_seq(&mut self, schema: &'static Schema) -> R<Value> {
        let mut out = Map::new();
        let mut first = true;
        for (i, f) in schema.fields.iter().enumerate() {
            if self.has_next_element(&mut first)? {
                let v = self.with_seg(Seg::Index(i), |de| de.value(&f.ty))?;
                out.insert(f.name.to_string(), v);
            } else if f.required {
                let n = schema.fields.len();
                let elem = if n == 1 { "element" } else { "elements" };
                return Err(self.custom(format!(
                    "invalid length {i}, expected struct {} with {n} {elem}",
                    schema.name
                )));
            } else {
                out.insert(f.name.to_string(), default_of(&f.ty));
            }
        }
        Ok(Value::Object(out))
    }

    /// `"key" :` — the colon after an object key.
    fn colon(&mut self) -> R<()> {
        match self.ws() {
            Some(b':') => {
                self.i += 1;
                Ok(())
            }
            Some(_) => Err(self.peek_err("expected `:`")),
            None => Err(self.peek_err("EOF while parsing an object")),
        }
    }

    /// A string value; the next byte must be `"`. `validate` is true for typed
    /// strings and keys (escapes are decoded and UTF-8 is checked) and false
    /// for the values of unknown fields, which serde only scans (its
    /// `ignore_str`: escapes must be well formed and control bytes are errors,
    /// nothing else is checked).
    fn string_with(&mut self, validate: bool) -> R<String> {
        self.i += 1; // opening quote
        let mut out: Vec<u8> = Vec::new();
        loop {
            // Skip to the next quote, backslash or control byte (not consumed).
            while let Some(&c) = self.s.get(self.i) {
                if c == b'"' || c == b'\\' || c < 0x20 {
                    break;
                }
                if validate {
                    out.push(c);
                }
                self.i += 1;
            }
            match self.peek() {
                None => return Err(self.syn_at("EOF while parsing a string", self.s.len())),
                Some(b'"') => {
                    self.i += 1;
                    break;
                }
                Some(b'\\') => {
                    self.i += 1;
                    self.escape(validate, &mut out)?;
                }
                Some(_) => {
                    // serde reports a typed string's control byte after consuming it,
                    // and an ignored string's at the byte itself.
                    if validate {
                        self.i += 1;
                    }
                    return Err(self.syn("control character (\\u0000-\\u001F) found while parsing a string"));
                }
            }
        }
        if !validate {
            return Ok(String::new());
        }
        String::from_utf8(out).map_err(|_| self.syn("invalid unicode code point"))
    }

    /// A typed string (a value of a known field, or a key).
    fn string(&mut self) -> R<String> {
        self.string_with(true)
    }

    /// One escape sequence, after its backslash.
    fn escape(&mut self, validate: bool, out: &mut Vec<u8>) -> R<()> {
        let c = match self.next() {
            None => return Err(self.syn_at("EOF while parsing a string", self.s.len())),
            Some(c) => c,
        };
        let ch = match c {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'b' => '\u{08}',
            b'f' => '\u{0c}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => {
                let n = self.hex4()?;
                if !validate {
                    return Ok(());
                }
                return self.unicode_tail(n, out);
            }
            _ => return Err(self.syn("invalid escape")),
        };
        if validate {
            let mut buf = [0u8; 4];
            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
        }
        Ok(())
    }

    /// Four hex digits after `\u` (serde's `decode_hex_escape`). Running out of
    /// input is an EOF error; a bad digit is an invalid escape, positioned after
    /// the four bytes.
    fn hex4(&mut self) -> R<u32> {
        if self.s.len() < self.i + 4 {
            self.i = self.s.len();
            return Err(self.syn("EOF while parsing a string"));
        }
        let mut n = 0u32;
        for k in 0..4 {
            let d = self.s[self.i + k];
            let v = match d {
                b'0'..=b'9' => d - b'0',
                b'a'..=b'f' => d - b'a' + 10,
                b'A'..=b'F' => d - b'A' + 10,
                _ => {
                    self.i += 4;
                    return Err(self.syn("invalid escape"));
                }
            };
            n = n * 16 + v as u32;
        }
        self.i += 4;
        Ok(n)
    }

    /// Finish a `\u` escape whose first code unit is `n` (typed strings only):
    /// a leading surrogate must be followed by a trailing one.
    fn unicode_tail(&mut self, n: u32, out: &mut Vec<u8>) -> R<()> {
        if (0xDC00..=0xDFFF).contains(&n) {
            return Err(self.syn("lone leading surrogate in hex escape"));
        }
        let ch = if (0xD800..=0xDBFF).contains(&n) {
            match self.peek() {
                None => return Err(self.syn_at("EOF while parsing a string", self.s.len())),
                Some(b'\\') => self.i += 1,
                Some(_) => {
                    self.i += 1;
                    return Err(self.syn("unexpected end of hex escape"));
                }
            }
            match self.peek() {
                None => return Err(self.syn_at("EOF while parsing a string", self.s.len())),
                Some(b'u') => self.i += 1,
                Some(_) => {
                    self.i += 1;
                    return Err(self.syn("unexpected end of hex escape"));
                }
            }
            let n2 = self.hex4()?;
            if !(0xDC00..=0xDFFF).contains(&n2) {
                return Err(self.syn("lone leading surrogate in hex escape"));
            }
            0x10000 + (((n - 0xD800) << 10) | (n2 - 0xDC00))
        } else {
            n
        };
        let c = char::from_u32(ch).ok_or_else(|| self.syn("invalid unicode code point"))?;
        let mut buf = [0u8; 4];
        out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        Ok(())
    }

    /// A number token (the first byte is `-` or a digit), classified and
    /// range-checked the way serde_json's typed path does.
    fn number(&mut self) -> R<Num> {
        let start = self.i;
        let negative = self.peek() == Some(b'-');
        if negative {
            self.i += 1;
        }
        let first = match self.next() {
            None => return Err(self.syn("EOF while parsing a value")),
            Some(b) => b,
        };
        let mut sig: u64 = 0;
        let mut overflow = false;
        match first {
            b'0' => {
                if let Some(b'0'..=b'9') = self.peek() {
                    return Err(self.peek_err("invalid number"));
                }
            }
            b'1'..=b'9' => {
                sig = (first - b'0') as u64;
                while let Some(c @ b'0'..=b'9') = self.peek() {
                    let d = (c - b'0') as u64;
                    match sig.checked_mul(10).and_then(|v| v.checked_add(d)) {
                        Some(v) => {
                            sig = v;
                            self.i += 1;
                        }
                        None => {
                            overflow = true;
                            break;
                        }
                    }
                }
            }
            _ => return Err(self.syn("invalid number")),
        }
        if overflow {
            // Too many digits for u64: the value is a float.
            while let Some(b'0'..=b'9') = self.peek() {
                self.i += 1;
            }
            return self.fraction_and_exponent(start);
        }
        match self.peek() {
            Some(b'.' | b'e' | b'E') => self.fraction_and_exponent(start),
            _ => Ok(integer(sig, negative)),
        }
    }

    /// The `.digits` and `e±digits` parts of a number starting at `start`.
    fn fraction_and_exponent(&mut self, start: usize) -> R<Num> {
        if self.peek() == Some(b'.') {
            self.i += 1;
            let mut digits = 0;
            while let Some(b'0'..=b'9') = self.peek() {
                self.i += 1;
                digits += 1;
            }
            if digits == 0 {
                return Err(match self.peek() {
                    Some(_) => self.peek_err("invalid number"),
                    None => self.peek_err("EOF while parsing a value"),
                });
            }
        }
        if let Some(b'e' | b'E') = self.peek() {
            self.i += 1;
            if let Some(b'+' | b'-') = self.peek() {
                self.i += 1;
            }
            match self.next() {
                None => return Err(self.syn("EOF while parsing a value")),
                Some(b'0'..=b'9') => {}
                Some(_) => return Err(self.syn("invalid number")),
            }
            while let Some(b'0'..=b'9') = self.peek() {
                self.i += 1;
            }
        }
        let text = std::str::from_utf8(&self.s[start..self.i]).unwrap_or("0");
        let f: f64 = text.parse().unwrap_or(f64::NAN);
        if !f.is_finite() {
            return Err(self.syn("number out of range"));
        }
        Ok(Num::Float(f))
    }

    /// serde_json `ignore_value`: validate and skip one value. This is a
    /// direct port of its state machine (scratch stack + `enclosing` frame),
    /// so the error reported for malformed input is the same one serde gives.
    fn skip_value(&mut self) -> R<()> {
        let mut scratch: Vec<u8> = Vec::new();
        let mut enclosing: Option<u8> = None;
        loop {
            let peek = match self.ws() {
                Some(b) => b,
                None => return Err(self.peek_err("EOF while parsing a value")),
            };
            let frame: Option<u8> = match peek {
                b'n' => {
                    self.i += 1;
                    self.ident(b"ull")?;
                    None
                }
                b't' => {
                    self.i += 1;
                    self.ident(b"rue")?;
                    None
                }
                b'f' => {
                    self.i += 1;
                    self.ident(b"alse")?;
                    None
                }
                b'-' => {
                    self.i += 1;
                    self.skip_integer()?;
                    None
                }
                b'0'..=b'9' => {
                    self.skip_integer()?;
                    None
                }
                b'"' => {
                    self.string_with(false)?;
                    None
                }
                b'[' | b'{' => {
                    if let Some(f) = enclosing.take() {
                        scratch.push(f);
                    }
                    self.i += 1;
                    Some(peek)
                }
                _ => return Err(self.peek_err("expected value")),
            };
            let (mut accept_comma, mut frame) = match frame {
                Some(f) => (false, f),
                None => match enclosing.take() {
                    Some(f) => (true, f),
                    None => match scratch.pop() {
                        Some(f) => (true, f),
                        None => return Ok(()),
                    },
                },
            };
            loop {
                match self.ws() {
                    Some(b',') if accept_comma => {
                        self.i += 1;
                        break;
                    }
                    Some(b']') if frame == b'[' => {}
                    Some(b'}') if frame == b'{' => {}
                    Some(_) => {
                        if accept_comma {
                            return Err(self.peek_err(if frame == b'[' {
                                "expected `,` or `]`"
                            } else {
                                "expected `,` or `}`"
                            }));
                        }
                        break;
                    }
                    None => {
                        return Err(self.peek_err(if frame == b'[' {
                            "EOF while parsing a list"
                        } else {
                            "EOF while parsing an object"
                        }))
                    }
                }
                // Closer consumed; continue with the enclosing frame.
                self.i += 1;
                frame = match scratch.pop() {
                    Some(f) => f,
                    None => return Ok(()),
                };
                accept_comma = true;
            }
            if frame == b'{' {
                match self.ws() {
                    Some(b'"') => {}
                    Some(_) => return Err(self.peek_err("key must be a string")),
                    None => return Err(self.peek_err("EOF while parsing an object")),
                }
                self.string_with(false)?;
                match self.ws() {
                    Some(b':') => self.i += 1,
                    Some(_) => return Err(self.peek_err("expected `:`")),
                    None => return Err(self.peek_err("EOF while parsing an object")),
                }
            }
            enclosing = Some(frame);
        }
    }

    /// Digits of an ignored number (no range check, as serde_json's
    /// `ignore_integer`).
    fn skip_integer(&mut self) -> R<()> {
        match self.next() {
            Some(b'0') => {
                if let Some(b'0'..=b'9') = self.peek() {
                    return Err(self.peek_err("invalid number"));
                }
            }
            Some(b'1'..=b'9') => {
                while let Some(b'0'..=b'9') = self.peek() {
                    self.i += 1;
                }
            }
            _ => return Err(self.syn("invalid number")),
        }
        match self.peek() {
            Some(b'.') => {
                self.i += 1;
                let mut digits = 0;
                while let Some(b'0'..=b'9') = self.peek() {
                    self.i += 1;
                    digits += 1;
                }
                if digits == 0 {
                    return Err(self.peek_err("invalid number"));
                }
                if let Some(b'e' | b'E') = self.peek() {
                    self.skip_exponent()?;
                }
                Ok(())
            }
            Some(b'e' | b'E') => self.skip_exponent(),
            _ => Ok(()),
        }
    }

    fn skip_exponent(&mut self) -> R<()> {
        self.i += 1;
        if let Some(b'+' | b'-') = self.peek() {
            self.i += 1;
        }
        match self.next() {
            Some(b'0'..=b'9') => {}
            _ => return Err(self.syn("invalid number")),
        }
        while let Some(b'0'..=b'9') = self.peek() {
            self.i += 1;
        }
        Ok(())
    }
}

fn combine<T>(a: R<T>, b: R<()>) -> R<T> {
    match (a, b) {
        (Ok(v), Ok(())) => Ok(v),
        (Err(e), _) => Err(e),
        (Ok(_), Err(e)) => Err(e),
    }
}

fn integer(sig: u64, negative: bool) -> Num {
    if negative {
        let neg = (sig as i64).wrapping_neg();
        if neg >= 0 {
            // -0, or a magnitude above i64::MIN: a float.
            Num::Float(-(sig as f64))
        } else {
            Num::Int(neg)
        }
    } else if sig <= i64::MAX as u64 {
        Num::Int(sig as i64)
    } else {
        Num::UInt(sig)
    }
}

fn default_of(ty: &Ty) -> Value {
    match ty {
        Ty::Str => Value::String(String::new()),
        Ty::Bool => Value::Bool(false),
        Ty::Seq(_) => Value::Array(Vec::new()),
        Ty::OptStr | Ty::OptI64 | Ty::I64 | Ty::Struct(_) => Value::Null,
    }
}

/// A float as serde prints it in messages: `{:?}` with `e+` for positive
/// exponents (`1e+16`, `1.0`, `-0.0`).
fn float_text(f: f64) -> String {
    let s = format!("{f:?}");
    match s.find('e') {
        Some(p) if !s[p + 1..].starts_with('-') => format!("{}e+{}", &s[..p], &s[p + 1..]),
        _ => s,
    }
}
