//! Chrome's binary form of CDP messages (CBOR as Chrome's protocol library
//! writes it), what `--remote-debugging-pipe=cbor` carries in place of
//! JSON text.
//!
//! The JSON form of a large answer costs the browser more than making it:
//! a 60,000-element page's DOM snapshot (14 MB) took Chrome 101 ms in the
//! renderer and 171 ms on the browser's main thread to write as JSON, and
//! 9.5 + 19.6 ms as CBOR, where its answers are made in the first place.
//!
//! The form, as Chrome writes and reads it:
//! - a message, and every map in it, sits in an envelope: tag 24, then a
//!   byte string with a 4-byte length holding the map (`bf` .. `ff`);
//! - arrays are indefinite (`9f` .. `ff`); Chrome writes them bare and its
//!   JSON reader (and so this encoder) in envelopes, which every field
//!   takes (a field of any type takes no bare array);
//! - strings are UTF-8 (major type 3) when ASCII, else UTF-16LE in a byte
//!   string (major type 2); binary data (a screenshot) is tag 22 + bytes;
//! - integers are int32; every other number is a float64, integral or not.
//!
//! Read as JSON mode reads: an integral double is an integer (Chrome
//! prints `3`, not `3.0`), a non-finite one null, binary data base64. A
//! string that isn't valid UTF-16 reads with U+FFFD in place of what is
//! not, as [`super::lone_surrogates_replaced`] does for JSON.

use base64::Engine as _;
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::forward_to_deserialize_any;
use serde_json::Value;

/// Nesting deeper than this is refused: Chrome's own protocol library
/// stops at the same depth.
const DEPTH_MAX: usize = 300;

/// An envelope's header: tag 24, then a byte string with a 4-byte length.
const ENVELOPE: [u8; 3] = [0xd8, 0x18, 0x5a];

/// The length of the message `bytes` starts with (header included), once
/// its header is in; None while fewer than 7 bytes are, Err when they are
/// not an envelope.
pub fn frame_len(bytes: &[u8]) -> Result<Option<usize>, Error> {
    if bytes.len() < 7 {
        return Ok(None);
    }
    if bytes[..3] != ENVELOPE {
        return Err(Error("a message that is not in an envelope".into()));
    }
    Ok(Some((u32::from_be_bytes([bytes[3], bytes[4], bytes[5], bytes[6]]) as usize).saturating_add(7)))
}

/// A message read as a JSON value.
pub fn to_value(bytes: &[u8]) -> Result<Value, Error> {
    from_slice(bytes)
}

/// A message (or a value in one) read into `T`.
pub fn from_slice<'de, T: de::Deserialize<'de>>(bytes: &'de [u8]) -> Result<T, Error> {
    let mut d = Deserializer { bytes, at: 0, depth: 0 };
    let v = T::deserialize(&mut d)?;
    if d.at != bytes.len() {
        return Err(Error("bytes after the message".into()));
    }
    Ok(v)
}

/// The name of a newtype that asks this reader for an item's own bytes
/// (`visit_borrowed_bytes`) in place of its value: a long column of
/// numbers is then read by [`Nums`] in one loop, not item by item through
/// serde. Every other reader (JSON) sees a plain newtype and reads the
/// value as before.
pub const RAW: &str = "$navigera::cbor::raw";

/// A cursor over the numbers of a column's bytes (an item [`RAW`] handed
/// over), for the forms Chrome writes them in: an indefinite or counted
/// array, a one-byte or longer integer, a float64. Anything else answers
/// None, and the caller reads the same bytes with [`from_slice`]: what is
/// read here reads as that does, or not at all.
pub struct Nums<'a> {
    bytes: &'a [u8],
    at: usize,
}

/// An array [`Nums`] is in: the items left (None: up to the break byte),
/// and where its envelope ends, if it has one.
pub struct Array {
    left: Option<u64>,
    end: Option<usize>,
}

impl<'a> Nums<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Nums { bytes, at: 0 }
    }

    /// Whether every byte was read.
    pub fn done(&self) -> bool {
        self.at == self.bytes.len()
    }

    fn byte(&mut self) -> Option<u8> {
        let b = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(b)
    }

    fn be<const N: usize>(&mut self) -> Option<[u8; N]> {
        let b = self.bytes.get(self.at..self.at.checked_add(N)?)?.try_into().ok()?;
        self.at += N;
        Some(b)
    }

    /// An integer's argument after its first byte `b` (1, 2, 4 or 8 bytes
    /// for 24..=27).
    fn arg(&mut self, b: u8) -> Option<u64> {
        Some(match b & 31 {
            n @ 0..=23 => n as u64,
            24 => self.byte()? as u64,
            25 => u16::from_be_bytes(self.be()?) as u64,
            26 => u32::from_be_bytes(self.be()?) as u64,
            27 => u64::from_be_bytes(self.be()?),
            _ => return None,
        })
    }

    /// An array's start, bare or in an envelope (as Chrome writes a
    /// snapshot's columns and rows).
    pub fn array(&mut self) -> Option<Array> {
        let mut end = None;
        if self.bytes[self.at..].starts_with(&ENVELOPE) {
            self.at += ENVELOPE.len();
            let len = u32::from_be_bytes(self.be()?) as usize;
            end = Some(self.at.checked_add(len).filter(|e| *e <= self.bytes.len())?);
        }
        let left = match self.byte()? {
            0x9f => None,
            b if b >> 5 == 4 => Some(self.arg(b)?),
            _ => return None,
        };
        Some(Array { left, end })
    }

    /// Whether `array` has another item (past its break byte when it
    /// ends, and its envelope's length checked).
    pub fn more(&mut self, array: &mut Array) -> Option<bool> {
        let more = match &mut array.left {
            Some(0) => false,
            Some(n) => {
                *n -= 1;
                true
            }
            None if *self.bytes.get(self.at)? == 0xff => {
                self.at += 1;
                array.left = Some(0);
                false
            }
            None => true,
        };
        if !more && array.end.is_some_and(|e| e != self.at) {
            return None;
        }
        Some(more)
    }

    /// The number of items `array` can hold: never more than the bytes
    /// left (an item takes one at least).
    pub fn room(&self, array: &Array) -> usize {
        let rest = self.bytes.len() - self.at;
        array.left.map_or(0, |n| usize::try_from(n).map_or(rest, |n| n.min(rest)))
    }

    /// An integer as an `i64` field reads it: an integer that fits, or a
    /// float64 that is integral and in range (not -0.0).
    pub fn i64(&mut self) -> Option<i64> {
        let b = self.byte()?;
        match b {
            0..=0x17 => Some(b as i64),
            0x20..=0x37 => Some(-1 - (b - 0x20) as i64),
            0x18..=0x1b => i64::try_from(self.arg(b)?).ok(),
            0x38..=0x3b => i64::try_from(self.arg(b)?).ok().map(|n| -1 - n),
            0xfb => {
                let f = f64::from_be_bytes(self.be()?);
                let integral = f.is_finite() && f.fract() == 0.0 && !(f == 0.0 && f.is_sign_negative());
                (integral && (i64::MIN as f64..-(i64::MIN as f64)).contains(&f)).then_some(f as i64)
            }
            _ => None,
        }
    }

    /// A number as an `f64` field reads it: any integer, or a finite
    /// float64.
    pub fn f64(&mut self) -> Option<f64> {
        let b = self.byte()?;
        match b {
            0..=0x17 => Some(b as f64),
            0x20..=0x37 => Some((-1 - (b - 0x20) as i64) as f64),
            0x18..=0x1b => Some(self.arg(b)? as f64),
            0x38..=0x3b => {
                let n = self.arg(b)?;
                Some(i64::try_from(n).map_or(-1.0 - n as f64, |n| (-1 - n) as f64))
            }
            0xfb => Some(f64::from_be_bytes(self.be()?)).filter(|f| f.is_finite()),
            _ => None,
        }
    }
}

/// The top-level `id` of a message (a command's or an answer's), read
/// without the rest.
pub fn id_of(bytes: &[u8]) -> Option<u64> {
    from_slice(&bytes[span_of(bytes, "id")?]).ok()
}

/// Where the value of the message's top-level `key` lies (an answer's
/// `result`), found without reading it: an answer of megabytes is then
/// read once, by its caller.
pub fn span_of(bytes: &[u8], key: &str) -> Option<std::ops::Range<usize>> {
    let mut d = Deserializer { bytes, at: 0, depth: 0 };
    d.envelope_header().ok()?;
    if d.byte().ok()? != 0xbf {
        return None;
    }
    while d.peek().ok()? != 0xff {
        let k: String = de::Deserialize::deserialize(&mut d).ok()?;
        let start = d.at;
        d.skip().ok()?;
        if k == key {
            return Some(start..d.at);
        }
    }
    None
}

/// One top-level entry of a message: its key, and where the entry (key
/// and value) and its value lie.
#[derive(Debug, PartialEq)]
pub struct Entry<'a> {
    pub key: &'a str,
    pub entry: std::ops::Range<usize>,
    pub value: std::ops::Range<usize>,
}

/// The top-level entries of a message, its values skipped by their
/// length: what the shared browser's host routes by. None unless it is
/// one map in an envelope with text keys, as Chrome writes a message.
pub fn entries(bytes: &[u8]) -> Option<Vec<Entry<'_>>> {
    let mut d = Deserializer { bytes, at: 0, depth: 0 };
    let len = usize::try_from(d.envelope_header().ok()?).ok()?;
    if len.checked_add(7)? != bytes.len() || d.byte().ok()? != 0xbf {
        return None;
    }
    let mut out = Vec::new();
    while d.peek().ok()? != 0xff {
        let start = d.at;
        let key = match d.head().ok()? {
            (3, Some(n)) => std::str::from_utf8(d.take(n).ok()?).ok()?,
            _ => return None,
        };
        let value = d.at;
        d.skip().ok()?;
        out.push(Entry { key, entry: start..d.at, value: value..d.at });
    }
    (d.at + 1 == bytes.len()).then_some(out)
}

/// A string value: UTF-8, or UTF-16 as Chrome writes text that isn't
/// ASCII. None for anything else.
pub fn str_of(bytes: &[u8]) -> Option<std::borrow::Cow<'_, str>> {
    let mut d = Deserializer { bytes, at: 0, depth: 0 };
    let s = match d.head().ok()? {
        (3, Some(n)) => std::borrow::Cow::Borrowed(std::str::from_utf8(d.take(n).ok()?).ok()?),
        (2, Some(n)) => std::borrow::Cow::Owned(utf16(d.take(n).ok()?).ok()?),
        _ => return None,
    };
    (d.at == bytes.len()).then_some(s)
}

/// The entry `key: value` in Chrome's form.
pub fn entry(key: &str, value: &Value) -> Vec<u8> {
    let mut out = Vec::with_capacity(key.len() + 16);
    head(3, key.len() as u64, &mut out);
    out.extend(key.as_bytes());
    write(value, &mut out);
    out
}

/// The start of a message whose entries take `len` bytes: its envelope's
/// header and the map's first byte. The map's last byte, `0xff`, follows
/// the entries. None past an envelope's 4 GiB.
pub fn map_start(len: usize) -> Option<[u8; 8]> {
    let n = u32::try_from(len.checked_add(2)?).ok()?;
    let mut start = [ENVELOPE[0], ENVELOPE[1], ENVELOPE[2], 0, 0, 0, 0, 0xbf];
    start[3..7].copy_from_slice(&n.to_be_bytes());
    Some(start)
}

/// The end of a map.
pub const MAP_END: u8 = 0xff;

/// A command (or any JSON value) in the form Chrome's JSON reader makes
/// of one: every map and array in an envelope, a number equal to its int32
/// cast an int32 and any other a float64.
pub fn encode(v: &Value) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    write(v, &mut out);
    out
}

fn head(major: u8, n: u64, out: &mut Vec<u8>) {
    let m = major << 5;
    match n {
        0..=23 => out.push(m | n as u8),
        24..=0xff => out.extend([m | 24, n as u8]),
        0x100..=0xffff => {
            out.push(m | 25);
            out.extend((n as u16).to_be_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            out.push(m | 26);
            out.extend((n as u32).to_be_bytes());
        }
        _ => {
            out.push(m | 27);
            out.extend(n.to_be_bytes());
        }
    }
}

fn write(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Null => out.push(0xf6),
        Value::Bool(b) => out.push(if *b { 0xf5 } else { 0xf4 }),
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(0.0);
            let int = n.as_i64().and_then(|i| i32::try_from(i).ok()).or_else(|| {
                // `as` saturates: equal only when it fits.
                let i = f as i32;
                (i as f64 == f).then_some(i)
            });
            match int {
                Some(i) if i >= 0 => head(0, i as u64, out),
                Some(i) => head(1, (-1 - i as i64) as u64, out),
                None => {
                    out.push(0xfb);
                    out.extend(f.to_be_bytes());
                }
            }
        }
        Value::String(s) => {
            head(3, s.len() as u64, out);
            out.extend(s.as_bytes());
        }
        // In an envelope, as Chrome's own JSON reader writes one: a field
        // of any type (`Runtime.CallArgument`'s `value`) refuses a bare
        // array ("CBOR: unsupported value"), and typed ones take both.
        Value::Array(a) => enveloped(out, |out| {
            out.push(0x9f);
            a.iter().for_each(|x| write(x, out));
            out.push(0xff);
        }),
        Value::Object(o) => enveloped(out, |out| {
            out.push(0xbf);
            for (k, x) in o {
                head(3, k.len() as u64, out);
                out.extend(k.as_bytes());
                write(x, out);
            }
            out.push(0xff);
        }),
    }
}

/// A value as Chrome writes one: maps in envelopes, arrays bare, a string
/// with anything but ASCII in UTF-16, numbers as [`encode`] writes them.
#[cfg(test)]
pub(crate) fn chrome_form(v: &Value) -> Vec<u8> {
    fn put(v: &Value, out: &mut Vec<u8>) {
        match v {
            Value::String(s) if !s.is_ascii() => {
                let units: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
                head(2, units.len() as u64, out);
                out.extend(units);
            }
            Value::Array(a) => {
                out.push(0x9f);
                a.iter().for_each(|x| put(x, out));
                out.push(0xff);
            }
            Value::Object(o) => enveloped(out, |out| {
                out.push(0xbf);
                for (k, x) in o {
                    put(&Value::String(k.clone()), out);
                    put(x, out);
                }
                out.push(0xff);
            }),
            _ => write(v, out),
        }
    }
    let mut out = Vec::new();
    put(v, &mut out);
    out
}

/// What `body` writes, in an envelope that gives its length.
fn enveloped(out: &mut Vec<u8>, body: impl FnOnce(&mut Vec<u8>)) {
    out.extend(ENVELOPE);
    let at = out.len();
    out.extend([0; 4]);
    body(out);
    let len = (out.len() - at - 4) as u32;
    out[at..at + 4].copy_from_slice(&len.to_be_bytes());
}

/// What is wrong with a message, in words.
#[derive(Debug)]
pub struct Error(String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the browser's CBOR message is malformed: {}", self.0)
    }
}

impl std::error::Error for Error {}

impl de::Error for Error {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        Error(msg.to_string())
    }
}

struct Deserializer<'de> {
    bytes: &'de [u8],
    at: usize,
    depth: usize,
}

/// An item's argument: a count, a length or a value; None for an
/// indefinite length.
type Arg = Option<u64>;

impl<'de> Deserializer<'de> {
    fn peek(&self) -> Result<u8, Error> {
        self.bytes.get(self.at).copied().ok_or_else(|| Error("it ends early".into()))
    }

    fn byte(&mut self) -> Result<u8, Error> {
        let b = self.peek()?;
        self.at += 1;
        Ok(b)
    }

    fn take(&mut self, n: u64) -> Result<&'de [u8], Error> {
        let end = usize::try_from(n).ok().and_then(|n| self.at.checked_add(n));
        let bytes = end.and_then(|end| self.bytes.get(self.at..end)).ok_or_else(|| Error("it ends early".into()))?;
        self.at += bytes.len();
        Ok(bytes)
    }

    /// An item's major type and argument.
    fn head(&mut self) -> Result<(u8, Arg), Error> {
        let b = self.byte()?;
        let arg = match b & 31 {
            n @ 0..=23 => Some(n as u64),
            24 => Some(self.take(1)?[0] as u64),
            25 => Some(u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as u64),
            26 => Some(u32::from_be_bytes(self.take(4)?.try_into().unwrap()) as u64),
            27 => Some(u64::from_be_bytes(self.take(8)?.try_into().unwrap())),
            31 if matches!(b >> 5, 4 | 5 | 7) => None,
            _ => return Err(Error(format!("an item starting with byte {b:#04x}"))),
        };
        Ok((b >> 5, arg))
    }

    fn envelope_header(&mut self) -> Result<u64, Error> {
        if self.take(3)? != ENVELOPE {
            return Err(Error("an envelope without its byte string".into()));
        }
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()) as u64)
    }

    fn deeper(&mut self) -> Result<(), Error> {
        self.depth += 1;
        if self.depth > DEPTH_MAX {
            return Err(Error(format!("nested deeper than {DEPTH_MAX}")));
        }
        Ok(())
    }

    /// Past one item, an envelope by its length.
    fn skip(&mut self) -> Result<(), Error> {
        // A one-byte integer and a float64, most of a snapshot's items.
        match self.bytes.get(self.at) {
            Some(0..=0x17 | 0x20..=0x37) => {
                self.at += 1;
                return Ok(());
            }
            Some(0xfb) if self.bytes.len() - self.at > 8 => {
                self.at += 9;
                return Ok(());
            }
            _ => {}
        }
        if self.bytes[self.at..].starts_with(&ENVELOPE) {
            let len = self.envelope_header()?;
            self.take(len)?;
            return Ok(());
        }
        let (major, arg) = self.head()?;
        match (major, arg) {
            (0 | 1, _) | (7, Some(_)) => Ok(()),
            (2 | 3, Some(n)) => self.take(n).map(drop),
            // An envelope not written as Chrome writes one, or binary
            // data: a byte string follows. No other tag is Chrome's.
            (6, Some(24 | 22)) => match self.head()? {
                (2, Some(n)) => self.take(n).map(drop),
                _ => Err(Error("a tag without its byte string".into())),
            },
            (6, _) => Err(Error("a tag Chrome does not write".into())),
            (4 | 5, n) => {
                self.deeper()?;
                let per = if major == 5 { 2 } else { 1 };
                match n {
                    // Every item is a byte at least: a count past the end
                    // stops there.
                    Some(n) => (0..n.saturating_mul(per)).try_for_each(|_| self.skip())?,
                    None => {
                        while self.peek()? != 0xff {
                            self.skip()?;
                        }
                        self.at += 1;
                    }
                }
                self.depth -= 1;
                Ok(())
            }
            _ => Err(Error("a string of indefinite length".into())),
        }
    }
}

/// A float64 as JSON mode hands it over: integral ones printed as
/// integers below 1e21 (where Chrome's printer turns to an exponent).
fn visit_double<'de, V: Visitor<'de>>(f: f64, visitor: V) -> Result<V::Value, Error> {
    if !f.is_finite() {
        return visitor.visit_unit();
    }
    if f.fract() == 0.0 && f.abs() < 1e21 && !(f == 0.0 && f.is_sign_negative()) {
        // i64::MIN as f64 is exactly -2^63 and u64::MAX as f64 rounds to 2^64:
        // the half-open ranges are the values each cast keeps exactly.
        if (i64::MIN as f64..-(i64::MIN as f64)).contains(&f) {
            return visitor.visit_i64(f as i64);
        }
        if (0.0..u64::MAX as f64).contains(&f) {
            return visitor.visit_u64(f as u64);
        }
    }
    visitor.visit_f64(f)
}

fn utf16(bytes: &[u8]) -> Result<String, Error> {
    if !bytes.len().is_multiple_of(2) {
        return Err(Error("a UTF-16 string of an odd length".into()));
    }
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    Ok(String::from_utf16_lossy(&units))
}

impl<'de> de::Deserializer<'de> for &mut Deserializer<'de> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let first = self.peek()?;
        let (major, arg) = self.head()?;
        match (major, arg) {
            (0, Some(n)) => visitor.visit_u64(n),
            (1, Some(n)) => match i64::try_from(n) {
                Ok(n) => visitor.visit_i64(-1 - n),
                Err(_) => visitor.visit_f64(-1.0 - n as f64),
            },
            (2, Some(n)) => visitor.visit_string(utf16(self.take(n)?)?),
            (3, Some(n)) => match std::str::from_utf8(self.take(n)?) {
                Ok(s) => visitor.visit_borrowed_str(s),
                Err(_) => {
                    visitor.visit_string(String::from_utf8_lossy(&self.bytes[self.at - n as usize..self.at]).into())
                }
            },
            (4 | 5, n) => {
                self.deeper()?;
                let v = if major == 4 {
                    visitor.visit_seq(Items { d: self, left: n })?
                } else {
                    visitor.visit_map(Items { d: self, left: n })?
                };
                self.depth -= 1;
                Ok(v)
            }
            (6, Some(24)) => {
                // The envelope's byte string: its map or array follows.
                let (inner, len) = self.head()?;
                let end = len.and_then(|l| usize::try_from(l).ok()).and_then(|l| self.at.checked_add(l));
                if inner != 2 || end.is_none_or(|e| e > self.bytes.len()) {
                    return Err(Error("an envelope without its byte string".into()));
                }
                // A map or an array, whose depth is counted: an envelope
                // holding an envelope, and so on, would not be.
                if !matches!(self.peek()? >> 5, 4 | 5) {
                    return Err(Error("an envelope that holds no map or array".into()));
                }
                let v = self.deserialize_any(visitor)?;
                if Some(self.at) != end {
                    return Err(Error("an envelope's length does not match its content".into()));
                }
                Ok(v)
            }
            (6, Some(22)) => match self.head()? {
                (2, Some(n)) => {
                    let bytes = self.take(n)?;
                    visitor.visit_string(base64::engine::general_purpose::STANDARD.encode(bytes))
                }
                _ => Err(Error("binary data that is not a byte string".into())),
            },
            (6, _) => Err(Error("a tag Chrome does not write".into())),
            (7, Some(20)) => visitor.visit_bool(false),
            (7, Some(21)) => visitor.visit_bool(true),
            (7, Some(22 | 23)) => visitor.visit_unit(),
            (7, Some(n)) if first == 0xfa => visit_double(f32::from_bits(n as u32) as f64, visitor),
            (7, Some(n)) if first == 0xfb => visit_double(f64::from_bits(n), visitor),
            _ => Err(Error(format!("an item of major type {major} it can't read"))),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if self.peek()? == 0xf6 {
            self.at += 1;
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.skip()?;
        visitor.visit_unit()
    }

    // The snapshot's columns are long arrays of numbers: the common
    // one-byte integer and the plain double are read here, the rest as
    // `deserialize_any` reads it (with the same visits).
    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.bytes.get(self.at) {
            Some(&b) if b < 24 => {
                self.at += 1;
                visitor.visit_u64(u64::from(b))
            }
            Some(&b) if (0x20..0x38).contains(&b) => {
                self.at += 1;
                visitor.visit_i64(-1 - i64::from(b - 0x20))
            }
            _ => self.deserialize_any(visitor),
        }
    }

    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.bytes.get(self.at) {
            Some(&b) if b < 24 => {
                self.at += 1;
                visitor.visit_u64(u64::from(b))
            }
            Some(0xfb) if self.bytes.len() - self.at > 8 => {
                let bits: [u8; 8] = self.bytes[self.at + 1..self.at + 9].try_into().unwrap();
                self.at += 9;
                visit_double(f64::from_be_bytes(bits), visitor)
            }
            _ => self.deserialize_any(visitor),
        }
    }

    /// [`RAW`]: the next item's bytes, past it; any other newtype as
    /// `deserialize_any` reads it.
    fn deserialize_newtype_struct<V: Visitor<'de>>(self, name: &'static str, visitor: V) -> Result<V::Value, Error> {
        if name != RAW {
            return self.deserialize_any(visitor);
        }
        let start = self.at;
        self.skip()?;
        visitor.visit_borrowed_bytes(&self.bytes[start..self.at])
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i128 u8 u16 u32 u128 f32 char str string
        bytes byte_buf unit unit_struct seq tuple
        tuple_struct map struct enum identifier
    }
}

/// An array's items or a map's entries: `left` of them, or up to the
/// break byte.
struct Items<'a, 'de> {
    d: &'a mut Deserializer<'de>,
    left: Arg,
}

impl<'de> Items<'_, 'de> {
    fn more(&mut self) -> Result<bool, Error> {
        match &mut self.left {
            Some(0) => Ok(false),
            Some(n) => {
                *n -= 1;
                Ok(true)
            }
            None if self.d.peek()? == 0xff => {
                self.d.at += 1;
                self.left = Some(0);
                Ok(false)
            }
            None => Ok(true),
        }
    }
}

impl Items<'_, '_> {
    /// The count an array or map gives, never more than the bytes left
    /// (an item takes one at least): a Vec made to it is never larger
    /// than the input.
    fn hint(&self) -> Option<usize> {
        let left = self.d.bytes.len() - self.d.at;
        self.left.map(|n| usize::try_from(n).map_or(left, |n| n.min(left)))
    }
}

impl<'de> SeqAccess<'de> for Items<'_, 'de> {
    type Error = Error;

    fn size_hint(&self) -> Option<usize> {
        self.hint()
    }

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>, Error> {
        if !self.more()? {
            return Ok(None);
        }
        seed.deserialize(&mut *self.d).map(Some)
    }
}

impl<'de> MapAccess<'de> for Items<'_, 'de> {
    type Error = Error;

    fn size_hint(&self) -> Option<usize> {
        self.hint()
    }

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, Error> {
        if !self.more()? {
            return Ok(None);
        }
        seed.deserialize(&mut *self.d).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Error> {
        seed.deserialize(&mut *self.d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_come_back_as_json_reads_them() {
        let v = json!({
            "id": 7, "method": "Runtime.evaluate",
            "params": { "expression": "'é—𝄞'", "n": [0, 23, 24, 255, 256, 65535, 65536, 2147483647, -1, -24, -25, -2147483648],
                        "big": 4294967296u64, "f": 1.5, "neg": -0.25, "t": true, "z": null, "nested": [[{}], {"a": []}] },
            "sessionId": "ABC"
        });
        let bytes = encode(&v);
        assert_eq!(frame_len(&bytes).unwrap(), Some(bytes.len()));
        assert_eq!(to_value(&bytes).unwrap(), v);
        // As Chrome writes it: arrays bare, the non-ASCII string in UTF-16.
        let chrome = chrome_form(&v);
        assert_ne!(chrome, bytes);
        assert_eq!(frame_len(&chrome).unwrap(), Some(chrome.len()));
        assert_eq!(to_value(&chrome).unwrap(), v);
    }

    #[test]
    fn numbers_take_chromes_forms_and_read_as_json_mode_prints_them() {
        // Integral numbers within int32 are int32; others float64.
        assert_eq!(encode(&json!(3.0)), [0x03]);
        assert_eq!(encode(&json!(-1)), [0x20]);
        assert_eq!(encode(&json!(2147483648u64))[0], 0xfb);
        // Arrays in envelopes, as maps: Chrome refuses a bare array as an
        // argument's value.
        assert_eq!(encode(&json!(["a"])), [0xd8, 0x18, 0x5a, 0, 0, 0, 4, 0x9f, 0x61, b'a', 0xff]);
        let double = |f: f64| [&[0xfb][..], &f.to_be_bytes()].concat();
        let read = |f: f64| to_value(&double(f)).unwrap();
        assert_eq!(read(3.0).as_i64(), Some(3));
        assert_eq!(read(1099511627776.0).as_i64(), Some(1099511627776));
        assert_eq!(read(1.5).as_f64(), Some(1.5));
        assert!(read(1e21).is_f64());
        assert_eq!(read(f64::NAN), Value::Null);
        assert_eq!(read(f64::INFINITY), Value::Null);
        let single = [0xfa, 0x3f, 0xc0, 0x00, 0x00];
        assert_eq!(to_value(&single).unwrap().as_f64(), Some(1.5));
    }

    #[test]
    fn typed_number_reads_match_the_value_read() {
        // Every head width, both signs, doubles integral or not, and the
        // halves: as i64, u64 and f64 the fast reads give what the generic
        // read (through a Value) gives, or fail where it fails.
        let mut items: Vec<Vec<u8>> = Vec::new();
        for n in [0u64, 1, 23, 24, 255, 256, 65535, 65536, 0xffff_ffff, 0x1_0000_0000, u64::MAX] {
            let mut b = Vec::new();
            head(0, n, &mut b);
            items.push(b.clone());
            b[0] |= 0x20;
            items.push(b);
        }
        for f in [0.0, -0.0, 1.0, -1.0, 1.5, -2.25, 1e21, 3e300, f64::NAN, f64::INFINITY, 9007199254740993.0] {
            items.push([&[0xfb][..], &f.to_be_bytes()].concat());
        }
        items.push(vec![0xfa, 0x3f, 0xc0, 0x00, 0x00]);
        items.push(vec![0xf6]);
        items.push(vec![0x61, b'7']);
        items.push(vec![0xfb, 0, 0]);
        for item in &items {
            let mut array = vec![0x81];
            array.extend(item);
            let reference = to_value(&array).ok();
            let i: Option<Vec<i64>> = from_slice(&array).ok();
            let u: Option<Vec<u64>> = from_slice(&array).ok();
            let f: Option<Vec<f64>> = from_slice(&array).ok();
            let want_i: Option<Vec<i64>> = reference.clone().and_then(|v| serde_json::from_value(v).ok());
            let want_u: Option<Vec<u64>> = reference.clone().and_then(|v| serde_json::from_value(v).ok());
            let want_f: Option<Vec<f64>> = reference.clone().and_then(|v| serde_json::from_value(v).ok());
            assert_eq!(i, want_i, "i64 of {item:02x?}");
            assert_eq!(u, want_u, "u64 of {item:02x?}");
            assert_eq!(
                f.map(|v| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>()),
                want_f.map(|v| v.iter().map(|x| x.to_bits()).collect()),
                "f64 of {item:02x?}"
            );
        }
        // A count larger than the input makes no larger Vec: it fails short.
        assert!(from_slice::<Vec<i64>>(&[0x9b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1]).is_err());
    }

    #[test]
    fn strings_are_utf8_or_utf16_and_binary_is_base64() {
        let s = "é—𝄞";
        let units: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut b = vec![0x40 | units.len() as u8];
        b.extend(&units);
        assert_eq!(to_value(&b).unwrap(), json!(s));
        // A lone surrogate reads as U+FFFD.
        assert_eq!(to_value(&[0x42, 0x00, 0xd8]).unwrap(), json!("\u{fffd}"));
        assert_eq!(to_value(&[0xd6, 0x43, 1, 2, 3]).unwrap(), json!("AQID"));
    }

    #[test]
    fn the_result_is_found_without_reading_it() {
        let v = json!({ "id": 1, "result": { "strings": ["a"], "documents": [] }, "sessionId": "S" });
        let bytes = encode(&v);
        let span = span_of(&bytes, "result").unwrap();
        assert_eq!(to_value(&bytes[span]).unwrap(), v["result"]);
        assert!(span_of(&bytes, "error").is_none());
    }

    #[test]
    fn a_message_is_taken_apart_and_put_together_by_its_entries() {
        let v = json!({ "id": 3, "result": { "a": [1, { "b": "é" }] }, "sessionId": "S" });
        let bytes = encode(&v);
        let es = entries(&bytes).unwrap();
        assert_eq!(es.iter().map(|e| e.key).collect::<Vec<_>>(), ["id", "result", "sessionId"]);
        assert_eq!(str_of(&bytes[es[2].value.clone()]).as_deref(), Some("S"));
        assert_eq!(to_value(&bytes[es[1].value.clone()]).unwrap(), v["result"]);
        // A new id first, the result as it was, the session left out.
        let id = entry("id", &json!(9));
        let body = [&id[..], &bytes[es[1].entry.clone()]].concat();
        let message = [&map_start(body.len()).unwrap()[..], &body, &[MAP_END]].concat();
        assert_eq!(to_value(&message).unwrap(), json!({ "id": 9, "result": v["result"] }));
        assert_eq!(frame_len(&message).unwrap(), Some(message.len()));
        // UTF-16 text, as Chrome writes what isn't ASCII.
        let units: Vec<u8> = "é".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(str_of(&[&[0x40 | units.len() as u8][..], &units].concat()).as_deref(), Some("é"));
        // Not a message: bytes after it, an array, a number key.
        assert!(entries(&[&bytes[..], &[0]].concat()).is_none());
        assert!(entries(&encode(&json!([1]))).is_none());
        let mut number_key = encode(&json!({ "a": 1 }));
        number_key[8] = 0x01;
        assert!(entries(&number_key).is_none());
    }

    #[test]
    fn broken_or_hostile_input_is_an_error_not_a_panic() {
        let bytes = encode(&json!({ "id": 1, "result": { "a": [1, "two", 3.5, { "b": null }] } }));
        for n in 0..bytes.len() {
            assert!(to_value(&bytes[..n]).is_err(), "cut at {n}");
        }
        let mut deep = vec![0x9f; 400];
        deep.extend(vec![0xff; 400]);
        assert!(to_value(&deep).unwrap_err().to_string().contains("deeper"));
        // A length past the end, an envelope whose length lies.
        assert!(to_value(&[0x5b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]).is_err());
        let mut lying = encode(&json!({ "a": 1 }));
        lying[6] -= 1;
        assert!(to_value(&lying).is_err());
        for b in 0u8..=255 {
            let _ = to_value(&[b, 0x00, 0x01]);
        }
        // Chains that would recurse once per few bytes: tags, envelopes in
        // envelopes, a count past the end.
        let mut tags = vec![0xc0; 1 << 20];
        tags.push(0x00);
        assert!(to_value(&tags).is_err());
        let mut nested = Vec::new();
        for _ in 0..(1 << 16) {
            nested.extend(ENVELOPE);
            nested.extend([0, 0, 0, 0]);
        }
        assert!(to_value(&nested).is_err());
        let wrapped = [&[0xbf, 0x61, b'a'][..], &tags, &[0xff]].concat();
        assert!(span_of(&[&ENVELOPE[..], &[0, 0, 0, 0], &wrapped].concat(), "b").is_none());
        assert!(to_value(&[0x9b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]).is_err());
        assert!(span_of(
            &[
                &ENVELOPE[..],
                &[0, 0, 0, 0],
                &[0xbf, 0x61, b'a', 0xbb, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]
            ]
            .concat(),
            "b"
        )
        .is_none());
        assert_eq!(id_of(&encode(&json!({ "id": 42, "result": {} }))), Some(42));
        assert!(frame_len(b"{\"id\":1}").is_err());
    }
}
