//! BJData Draft 4 reader, ported from jdai's `src/bjdata_read.cpp` (BjReader).
//!
//! Differences from jdai, all on the side of strictness for untrusted input:
//! - strings, keys and `C` characters must be UTF-8, and `H` numbers must be valid decimal
//!   numbers;
//! - the default nesting limit is 256 (jdai: 1024): a debug build needs about 3 KiB of stack per
//!   level, and 2 MiB stacks (tokio's default) overflow near 700;
//! - UBJSON (big-endian) is not read;
//! - structure-of-arrays containers (`[${`, `{${`, ported from jdai-rs 0.2.0) read as a list of
//!   records (jdai's default), and may not expand to more than [`SOA_EXPANSION`] values per byte
//!   of the document.
//!
//! Scalars lose their BJData width: integers become `Int`/`UInt`, and `h`/`d` floats become the
//! `f64` of their shortest decimal text, so a single-precision 0.1 reads back as 0.1.

use fairdb_jvalue::{DType, JValue, NdArray, Object, Order};

use crate::{f16_to_f32, f32_to_f64_shortest, Error};

/// How a document is read.
#[derive(Clone, Debug)]
pub struct ReadOptions {
    /// Deeper nesting is an error. Keep it well under (stack size / 3 KiB) in debug builds.
    pub max_depth: usize,
}

impl Default for ReadOptions {
    fn default() -> Self {
        ReadOptions { max_depth: 256 }
    }
}

/// Reads exactly one value; no-op bytes (`N`) before and after it are allowed.
pub fn decode(bytes: &[u8]) -> Result<JValue, Error> {
    decode_with(bytes, &ReadOptions::default())
}

/// [`decode`] with options.
pub fn decode_with(bytes: &[u8], o: &ReadOptions) -> Result<JValue, Error> {
    let mut r = Reader::new(bytes, 0, o);
    r.skip_noop();
    if r.at >= bytes.len() {
        return Err(Error::new("no data", r.at));
    }
    let v = r.value()?;
    r.skip_noop();
    if r.at != bytes.len() {
        return Err(Error::new("data after the value", r.at));
    }
    Ok(v)
}

/// Reads every root value of a buffer (jsonlab writes several roots one after another).
pub fn decode_all(bytes: &[u8], o: &ReadOptions) -> Result<Vec<JValue>, Error> {
    let mut r = Reader::new(bytes, 0, o);
    let mut out = Vec::new();
    loop {
        r.skip_noop();
        if r.at >= bytes.len() {
            break;
        }
        out.push(r.value()?);
    }
    Ok(out)
}

/// Reads one value starting at `*at` (no-ops before it skipped) and moves `*at` past it.
pub fn decode_at(bytes: &[u8], at: &mut usize, o: &ReadOptions) -> Result<JValue, Error> {
    let mut r = Reader::new(bytes, *at, o);
    let v = r.value()?;
    *at = r.at;
    Ok(v)
}

/// The byte size of a fixed-size marker, 0 for the others.
pub(crate) fn fixed_size(m: u8) -> usize {
    match m {
        b'i' | b'U' | b'C' | b'B' => 1,
        b'I' | b'u' | b'h' => 2,
        b'l' | b'm' | b'd' => 4,
        b'L' | b'M' | b'D' => 8,
        _ => 0,
    }
}

pub(crate) fn dtype_of_marker(m: u8) -> Option<DType> {
    Some(match m {
        b'i' => DType::Int8,
        b'U' => DType::UInt8,
        b'I' => DType::Int16,
        b'u' => DType::UInt16,
        b'l' => DType::Int32,
        b'm' => DType::UInt32,
        b'L' => DType::Int64,
        b'M' => DType::UInt64,
        b'h' => DType::Float16,
        b'd' => DType::Float32,
        b'D' => DType::Float64,
        b'C' => DType::Char,
        b'B' => DType::Byte,
        _ => return None,
    })
}

/// Whether `s` is a JSON number (RFC 8259 grammar).
pub(crate) fn is_json_number(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    if b.get(i) == Some(&b'-') {
        i += 1;
    }
    match b.get(i) {
        Some(b'0') => i += 1,
        Some(b'1'..=b'9') => {
            while matches!(b.get(i), Some(b'0'..=b'9')) {
                i += 1;
            }
        }
        _ => return false,
    }
    if b.get(i) == Some(&b'.') {
        i += 1;
        let s0 = i;
        while matches!(b.get(i), Some(b'0'..=b'9')) {
            i += 1;
        }
        if i == s0 {
            return false;
        }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let s0 = i;
        while matches!(b.get(i), Some(b'0'..=b'9')) {
            i += 1;
        }
        if i == s0 {
            return false;
        }
    }
    i == b.len()
}

struct Reader<'a> {
    p: &'a [u8],
    at: usize,
    depth: usize,
    max_depth: usize,
}

impl<'a> Reader<'a> {
    fn new(p: &'a [u8], at: usize, o: &ReadOptions) -> Self {
        Reader {
            p,
            at,
            depth: 0,
            max_depth: o.max_depth,
        }
    }

    fn bad<T>(&self, what: impl Into<String>) -> Result<T, Error> {
        Err(Error::new(what, self.at))
    }

    fn eod<T>(&self) -> Result<T, Error> {
        Err(Error::new("unexpected end of data", self.p.len()))
    }

    fn remaining(&self) -> usize {
        self.p.len() - self.at
    }

    fn need(&self, k: u64) -> Result<(), Error> {
        if k > self.remaining() as u64 {
            self.eod()
        } else {
            Ok(())
        }
    }

    fn peek(&self) -> Result<u8, Error> {
        match self.p.get(self.at) {
            Some(&c) => Ok(c),
            None => self.eod(),
        }
    }

    fn next(&mut self) -> Result<u8, Error> {
        let c = self.peek()?;
        self.at += 1;
        Ok(c)
    }

    fn skip_noop(&mut self) {
        while self.p.get(self.at) == Some(&b'N') {
            self.at += 1;
        }
    }

    fn take(&mut self, k: usize) -> Result<&'a [u8], Error> {
        self.need(k as u64)?;
        let s = &self.p[self.at..self.at + k];
        self.at += k;
        Ok(s)
    }

    fn le(&mut self, nb: usize) -> Result<u64, Error> {
        let b = self.take(nb)?;
        Ok(b.iter().rev().fold(0u64, |v, &x| (v << 8) | x as u64))
    }

    /// An integer of marker `t`, as i64 (uint64 values above i64::MAX wrap, and are rejected
    /// where they are counts).
    fn integer_of(&mut self, t: u8) -> Result<i64, Error> {
        let (nb, signed) = match t {
            b'i' => (1, true),
            b'U' => (1, false),
            b'I' => (2, true),
            b'u' => (2, false),
            b'l' => (4, true),
            b'm' => (4, false),
            b'L' => (8, true),
            b'M' => (8, false),
            _ => return self.bad(format!("expected an integer marker, found 0x{t:02X}")),
        };
        let mut v = self.le(nb)?;
        if signed && nb < 8 && (v >> (8 * nb - 1)) & 1 == 1 {
            v |= u64::MAX << (8 * nb);
        }
        Ok(v as i64)
    }

    fn count(&mut self) -> Result<u64, Error> {
        let m = self.next()?;
        let c = self.integer_of(m)?;
        if c < 0 {
            return self.bad("a negative length or count");
        }
        Ok(c as u64)
    }

    fn utf8(&self, b: &'a [u8], start: usize) -> Result<&'a str, Error> {
        std::str::from_utf8(b).map_err(|e| Error::new("a string that is not UTF-8", start + e.valid_up_to()))
    }

    fn text(&mut self) -> Result<&'a str, Error> {
        let len = self.count()?;
        self.need(len)?;
        let start = self.at;
        let b = self.take(len as usize)?;
        self.utf8(b, start)
    }

    /// A number of fixed-size marker `m`.
    fn number_of(&mut self, m: u8) -> Result<JValue, Error> {
        Ok(match m {
            b'i' | b'U' | b'I' | b'u' | b'l' | b'm' | b'L' | b'B' => {
                let t = if m == b'B' { b'U' } else { m };
                JValue::Int(self.integer_of(t)?)
            }
            b'M' => {
                let u = self.le(8)?;
                if u <= i64::MAX as u64 {
                    JValue::Int(u as i64)
                } else {
                    JValue::UInt(u)
                }
            }
            b'h' => JValue::Float(f32_to_f64_shortest(f16_to_f32(self.le(2)? as u16))),
            b'd' => JValue::Float(f32_to_f64_shortest(f32::from_bits(self.le(4)? as u32))),
            b'D' => JValue::Float(f64::from_bits(self.le(8)?)),
            b'C' => {
                let start = self.at;
                let b = self.take(1)?;
                JValue::Str(self.utf8(b, start)?.into())
            }
            _ => return self.bad("not a number marker"),
        })
    }

    /// The value whose marker `m` was just read.
    fn value_of(&mut self, m: u8) -> Result<JValue, Error> {
        if fixed_size(m) != 0 {
            return self.number_of(m);
        }
        match m {
            b'Z' => Ok(JValue::Null),
            b'T' => Ok(JValue::Bool(true)),
            b'F' => Ok(JValue::Bool(false)),
            b'S' => Ok(JValue::Str(self.text()?.into())),
            b'H' => {
                let start = self.at;
                let t = self.text()?;
                if !is_json_number(t) {
                    return Err(Error::new("a high-precision number that is not a number", start));
                }
                Ok(JValue::BigNum(t.into()))
            }
            b'[' => self.array(),
            b'{' => self.object(),
            b'E' => {
                let kind = self.count()?;
                let len = self.count()?;
                self.need(len)?;
                Ok(JValue::Ext {
                    kind,
                    bytes: self.take(len as usize)?.to_vec(),
                })
            }
            _ => {
                self.at -= 1;
                self.bad(format!("an unknown marker 0x{m:02X}"))
            }
        }
    }

    fn value(&mut self) -> Result<JValue, Error> {
        self.skip_noop();
        self.depth += 1;
        if self.depth > self.max_depth {
            return self.bad("the data are nested too deeply");
        }
        let m = self.next()?;
        let v = self.value_of(m)?;
        self.depth -= 1;
        Ok(v)
    }

    // ---- N-D dimensions ----

    /// A list of nonnegative integers in array syntax, '[' already read. The second result says
    /// whether it was the column-major wrapper `[[dims]]`.
    fn dims_list(&mut self, allow_nested: bool) -> Result<(Vec<u64>, bool), Error> {
        let mut t = 0u8;
        let mut counted = None;
        if self.peek()? == b'$' {
            self.at += 1;
            t = self.next()?;
            if self.next()? != b'#' {
                return self.bad("a typed dimension list without a count");
            }
            counted = Some(self.count()?);
        } else if self.peek()? == b'#' {
            self.at += 1;
            counted = Some(self.count()?);
        }
        if t == 0 && allow_nested && self.peek()? == b'[' {
            self.at += 1;
            let (d, _) = self.dims_list(false)?;
            let ok = match counted {
                Some(k) => k == 1,
                None => self.next()? == b']',
            };
            if !ok {
                return self.bad("a column-major dimension list must wrap exactly one list");
            }
            return Ok((d, true));
        }
        let mut d = Vec::new();
        if let Some(k) = counted {
            if k > self.remaining() as u64 {
                return self.bad("a dimension list longer than the data");
            }
            for _ in 0..k {
                let m = if t != 0 { t } else { self.next()? };
                let x = self.integer_of(m)?;
                if x < 0 {
                    return self.bad("a negative dimension");
                }
                d.push(x as u64);
            }
            return Ok((d, false));
        }
        while self.peek()? != b']' {
            let m = self.next()?;
            let x = self.integer_of(m)?;
            if x < 0 {
                return self.bad("a negative dimension");
            }
            d.push(x as u64);
        }
        self.at += 1;
        Ok((d, false))
    }

    /// What follows '#': a count (1-D) or an N-D list, with its memory order.
    fn dims_after_hash(&mut self) -> Result<(Vec<u64>, Order), Error> {
        if self.peek()? != b'[' {
            return Ok((vec![self.count()?], Order::RowMajor));
        }
        self.at += 1;
        let (d, nested) = self.dims_list(true)?;
        Ok((d, if nested { Order::ColMajor } else { Order::RowMajor }))
    }

    fn typed_array(&mut self, t: u8, mut dims: Vec<u64>, order: Order) -> Result<JValue, Error> {
        // `#[]` holds one element, as in jdai: read it as `[1]`, which is how it re-encodes
        if dims.is_empty() {
            dims.push(1);
        }
        let dt = dtype_of_marker(t).expect("fixed-size marker");
        let total = dims
            .iter()
            .try_fold(1u64, |a, &d| a.checked_mul(d))
            .ok_or_else(|| Error::new("array dimensions are too large", self.at))?;
        let es = dt.size() as u64;
        if total > self.remaining() as u64 / es {
            return self.eod();
        }
        let start = self.at;
        let bytes = self.take((total * es) as usize)?;
        if dt == DType::Char && dims.len() == 1 {
            return Ok(JValue::Str(self.utf8(bytes, start)?.into()));
        }
        Ok(JValue::NdArray(Box::new(NdArray {
            dtype: dt,
            dims,
            order,
            complex: false,
            data: bytes.to_vec(),
        })))
    }

    fn array(&mut self) -> Result<JValue, Error> {
        if self.peek()? == b'$' {
            self.at += 1;
            let t = self.next()?;
            if t == b'{' {
                self.at -= 1;
                return self.soa(false);
            }
            if self.next()? != b'#' {
                return self.bad("a typed array without a count");
            }
            let (dims, order) = self.dims_after_hash()?;
            if fixed_size(t) == 0 {
                return self.bad(format!("0x{t:02X} is not allowed as an array type"));
            }
            return self.typed_array(t, dims, order);
        }
        let mut items = Vec::new();
        if self.peek()? == b'#' {
            self.at += 1;
            let k = self.count()?;
            if k > self.remaining() as u64 {
                return self.bad("a count larger than the data");
            }
            items.reserve((k as usize).min(4096));
            for _ in 0..k {
                items.push(self.value()?);
            }
            return Ok(JValue::Array(items));
        }
        loop {
            self.skip_noop();
            if self.peek()? == b']' {
                self.at += 1;
                break;
            }
            items.push(self.value()?);
        }
        Ok(JValue::Array(items))
    }

    /// An object member's key, no-ops before it skipped. In an untyped object, a no-op may not
    /// stand between the key and its value (spec, No-Op).
    /// Reads a member's key (of an untyped object): whether it is `key`. Its bytes are
    /// compared as they are: equal to a string's, they are text.
    fn member_key_is(&mut self, key: &str) -> Result<bool, Error> {
        self.skip_noop();
        let len = self.count()?;
        self.need(len)?;
        let b = self.take(len as usize)?;
        if self.p.get(self.at) == Some(&b'N') {
            return self.bad("a no-op between a key and its value");
        }
        Ok(b == key.as_bytes())
    }

    fn member_key(&mut self, typed: bool) -> Result<&'a str, Error> {
        self.skip_noop();
        let key = self.text()?;
        if !typed && self.p.get(self.at) == Some(&b'N') {
            return self.bad("a no-op between a key and its value");
        }
        Ok(key)
    }

    fn object(&mut self) -> Result<JValue, Error> {
        let mut m = Object::new();
        let mut t = 0u8;
        if self.peek()? == b'$' {
            self.at += 1;
            t = self.next()?;
            if t == b'{' {
                self.at -= 1;
                return self.soa(true);
            }
            if fixed_size(t) == 0 {
                return self.bad(format!("0x{t:02X} is not allowed as an object type"));
            }
            if self.peek()? != b'#' {
                return self.bad("a typed object without a count");
            }
        }
        if self.peek()? == b'#' {
            self.at += 1;
            let k = self.count()?;
            if k > self.remaining() as u64 {
                return self.bad("a count larger than the data");
            }
            m.reserve((k as usize).min(4096));
            for _ in 0..k {
                let key = self.member_key(t != 0)?;
                let v = if t != 0 { self.value_of(t)? } else { self.value()? };
                m.insert(key.into(), v);
            }
            return Ok(JValue::Object(m));
        }
        loop {
            self.skip_noop();
            if self.peek()? == b'}' {
                self.at += 1;
                break;
            }
            let key = self.member_key(false)?;
            let v = self.value()?;
            m.insert(key.into(), v);
        }
        Ok(JValue::Object(m))
    }
}

/// How many values (records, members, elements, and the bytes of repeated dictionary text) a
/// structure-of-arrays container may expand to per byte of the document. Its records can be a
/// byte each, a schema of `Z` fields takes no bytes at all, and a dictionary index repeats its
/// text: without a bound, a few bytes could ask for any number of values.
pub const SOA_EXPANSION: usize = 4;

/// A field of a structure-of-arrays schema.
struct Field {
    name: String,
    /// `f` a fixed-size number (`marker`), `T` a boolean, `Z` null, `S`/`H` fixed-width text,
    /// `d` a dictionary index, `O` an offset-table index, `{` members, `[` elements
    kind: u8,
    marker: u8,
    /// payload bytes per record
    width: usize,
    /// `{` members, `[` elements
    sub: Vec<Field>,
    /// `d`: the strings (or high-precision numbers)
    dict: Vec<JValue>,
    /// `O`: which of the offset tables after the payload
    oslot: usize,
    /// record `e`'s bytes are at `col + e * stride` (leaves only)
    col: usize,
    stride: usize,
}

impl Field {
    fn new(name: String) -> Field {
        Field {
            name,
            kind: 0,
            marker: 0,
            width: 0,
            sub: Vec::new(),
            dict: Vec::new(),
            oslot: 0,
            col: 0,
            stride: 0,
        }
    }
}

/// An offset table (`O` field): record `k`'s text is `text + off[k] .. text + off[k + 1]`.
struct TextTable {
    off: Vec<u64>,
    text: usize,
}

/// A uniform array field: its element type, whether the leaves are booleans, its shape, and
/// the path from the field to each leaf, row-major.
type Uniform = (DType, bool, Vec<u64>, Vec<Vec<usize>>);

/// The index width of a dictionary of `k` entries.
fn dict_width(k: usize) -> usize {
    match usize::BITS - k.leading_zeros() {
        0..=8 => 1,
        9..=16 => 2,
        17..=32 => 4,
        _ => 8,
    }
}

fn field_at<'f>(fs: &'f [Field], path: &[usize]) -> &'f Field {
    let mut f = &fs[path[0]];
    for &k in &path[1..] {
        f = &f.sub[k];
    }
    f
}

fn field_at_mut<'f>(fs: &'f mut [Field], path: &[usize]) -> &'f mut Field {
    let mut f = &mut fs[path[0]];
    for &k in &path[1..] {
        f = &mut f.sub[k];
    }
    f
}

impl Reader<'_> {
    fn width_sum(&self, a: usize, b: usize) -> Result<usize, Error> {
        a.checked_add(b)
            .ok_or_else(|| Error::new("a structure-of-arrays record too large", self.at))
    }

    /// One type-spec of a schema, after its name.
    fn type_spec(&mut self, f: &mut Field) -> Result<(), Error> {
        let m = self.next()?;
        if fixed_size(m) != 0 {
            f.kind = b'f';
            f.marker = m;
            f.width = fixed_size(m);
        } else if m == b'T' {
            f.kind = b'T';
            f.width = 1;
        } else if m == b'Z' {
            f.kind = b'Z';
        } else if m == b'S' || m == b'H' {
            let w = self.count()?;
            self.need(w)?;
            f.kind = m;
            f.width = w as usize;
        } else if m == b'{' {
            self.at -= 1;
            f.kind = b'{';
            f.sub = self.schema()?;
            for k in 0..f.sub.len() {
                f.width = self.width_sum(f.width, f.sub[k].width)?;
            }
        } else if m == b'[' && self.peek()? == b'$' {
            self.at += 1;
            let t = self.next()?;
            if t == b'S' || t == b'H' {
                if self.next()? != b'#' {
                    return self.bad("a dictionary without a count");
                }
                let k = self.count()?;
                if k > self.remaining() as u64 {
                    return self.bad("a dictionary larger than the data");
                }
                f.kind = b'd';
                for _ in 0..k {
                    let v = self.value_of(t)?;
                    f.dict.push(v);
                }
                f.width = dict_width(f.dict.len());
            } else if matches!(t, b'i' | b'U' | b'I' | b'u' | b'l' | b'm' | b'L' | b'M') && self.next()? == b']' {
                // the slot is assigned once the schema is complete
                f.kind = b'O';
                f.width = fixed_size(t);
            } else {
                return self.bad("a malformed offset-table field");
            }
        } else if m == b'[' {
            // element type-specs nest as schemas do, and count toward the same depth limit
            self.depth += 1;
            if self.depth > self.max_depth {
                return self.bad("the schema is nested too deeply");
            }
            f.kind = b'[';
            while self.peek()? != b']' {
                let mut e = Field::new(String::new());
                self.type_spec(&mut e)?;
                f.width = self.width_sum(f.width, e.width)?;
                f.sub.push(e);
            }
            self.at += 1;
            self.depth -= 1;
            if f.sub.is_empty() {
                return self.bad("an empty array field");
            }
        } else {
            self.at -= 1;
            return self.bad(format!("0x{m:02X} is not allowed in a schema"));
        }
        Ok(())
    }

    /// A schema `{name type-spec ...}`, nested schemas counting toward the depth limit.
    fn schema(&mut self) -> Result<Vec<Field>, Error> {
        self.depth += 1;
        if self.depth > self.max_depth {
            return self.bad("the schema is nested too deeply");
        }
        if self.next()? != b'{' {
            return self.bad("a structure-of-arrays without a schema");
        }
        let mut fs = Vec::new();
        while self.peek()? != b'}' {
            let name = self.text()?.to_string();
            let mut f = Field::new(name);
            self.type_spec(&mut f)?;
            fs.push(f);
        }
        self.at += 1;
        if fs.is_empty() {
            return self.bad("an empty schema");
        }
        self.depth -= 1;
        Ok(fs)
    }

    /// The paths of a schema's `O` fields, depth first in field order.
    fn collect_offsets(fs: &[Field], out: &mut Vec<Vec<usize>>, prefix: &[usize]) {
        for (k, f) in fs.iter().enumerate() {
            let mut here = prefix.to_vec();
            here.push(k);
            if f.kind == b'O' {
                out.push(here);
            } else if f.kind == b'{' || f.kind == b'[' {
                Self::collect_offsets(&f.sub, out, &here);
            }
        }
    }

    /// A little-endian unsigned integer of `nb` bytes at `q`.
    fn word(&self, q: usize, nb: usize) -> u64 {
        self.p[q..q + nb].iter().rev().fold(0u64, |v, &x| (v << 8) | x as u64)
    }

    /// Text at `q..q + len`, checked as a string (`S`) or a high-precision number (`H`) is.
    fn text_at(&self, kind: u8, q: usize, len: usize) -> Result<JValue, Error> {
        let t = self.utf8(&self.p[q..q + len], q)?;
        if kind == b'H' {
            if !is_json_number(t) {
                return Err(Error::new("a high-precision number that is not a number", q));
            }
            return Ok(JValue::BigNum(t.into()));
        }
        Ok(JValue::Str(t.into()))
    }

    /// Spends `n` of the expansion budget.
    fn spend(&self, budget: &mut usize, n: usize) -> Result<(), Error> {
        *budget = budget
            .checked_sub(n)
            .ok_or_else(|| Error::new("a structure-of-arrays container expands to too many values", self.at))?;
        Ok(())
    }

    /// The value of leaf field `f` for the record whose field bytes start at `q`.
    fn field_value(
        &self,
        f: &Field,
        q: usize,
        tables: &[TextTable],
        count: u64,
        budget: &mut usize,
    ) -> Result<JValue, Error> {
        self.spend(budget, 1)?;
        match f.kind {
            b'f' => {
                let mut r = Reader {
                    p: self.p,
                    at: q,
                    depth: 0,
                    max_depth: 0,
                };
                r.number_of(f.marker)
            }
            b'T' => Ok(JValue::Bool(self.p[q] == b'T')),
            b'S' | b'H' => {
                // the text runs to its first NUL, or to the end of the field
                let len = self.p[q..q + f.width].iter().position(|&b| b == 0).unwrap_or(f.width);
                self.spend(budget, len)?;
                self.text_at(f.kind, q, len)
            }
            b'd' => {
                let k = self.word(q, f.width);
                let v = f
                    .dict
                    .get(k as usize)
                    .ok_or_else(|| Error::new("a dictionary index out of range", q))?;
                if let JValue::Str(s) | JValue::BigNum(s) = v {
                    self.spend(budget, s.len())?;
                }
                Ok(v.clone())
            }
            b'O' => {
                let k = self.word(q, f.width);
                if k >= count {
                    return Err(Error::new("a string index out of range", q));
                }
                let tt = &tables[f.oslot];
                let (a, b) = (tt.off[k as usize] as usize, tt.off[k as usize + 1] as usize);
                self.spend(budget, b - a)?;
                self.text_at(b'S', tt.text + a, b - a)
            }
            _ => Ok(JValue::Null),
        }
    }

    /// An array field of one element type in a rectangular shape: its type, shape and leaves;
    /// `None` for a ragged or mixed one.
    fn uniform(f: &Field) -> Option<Uniform> {
        let mut shape = vec![f.sub.len() as u64];
        let mut leaves: Vec<Vec<usize>> = Vec::new();
        let (mut marker, mut bools) = (0u8, false);
        let mut inner: Vec<u64> = Vec::new();
        for (k, s) in f.sub.iter().enumerate() {
            let (sm, sb, sh) = if s.kind == b'[' {
                let (sd, sb, sdims, slv) = Self::uniform(s)?;
                leaves.extend(slv.into_iter().map(|v| {
                    let mut p = vec![k];
                    p.extend(v);
                    p
                }));
                let sm = if sb { b'T' } else { marker_of(sd) };
                (sm, sb, sdims)
            } else if (s.kind == b'f' && s.marker != b'C') || s.kind == b'T' {
                leaves.push(vec![k]);
                (if s.kind == b'T' { b'T' } else { s.marker }, s.kind == b'T', Vec::new())
            } else {
                return None;
            };
            if k == 0 {
                (marker, bools, inner) = (sm, sb, sh);
            } else if sm != marker || sh != inner {
                return None;
            }
        }
        shape.extend(inner);
        let dt = if bools { DType::Bool } else { dtype_of_marker(marker)? };
        Some((dt, bools, shape, leaves))
    }

    /// Field `path` of record `e`: a leaf from its column; a nested object or array from the
    /// columns of its members or elements.
    fn record_value(
        &self,
        fs: &[Field],
        path: &[usize],
        e: u64,
        tables: &[TextTable],
        count: u64,
        budget: &mut usize,
    ) -> Result<JValue, Error> {
        let f = field_at(fs, path);
        if f.kind == b'{' {
            self.spend(budget, 1)?;
            let mut m = Object::new();
            for (k, s) in f.sub.iter().enumerate() {
                let mut sub = path.to_vec();
                sub.push(k);
                let v = self.record_value(fs, &sub, e, tables, count, budget)?;
                m.insert(s.name.as_str().into(), v);
            }
            return Ok(JValue::Object(m));
        }
        if f.kind != b'[' {
            return self.field_value(f, f.col + e as usize * f.stride, tables, count, budget);
        }
        // one numeric type in a rectangular shape: a typed (N-D) array; otherwise a list
        if let Some((dt, bools, shape, leaves)) = Self::uniform(f) {
            self.spend(budget, 1)?;
            let es = dt.size();
            let mut data = vec![0u8; leaves.len() * es];
            for (j, lp) in leaves.iter().enumerate() {
                let mut leaf = path.to_vec();
                leaf.extend(lp.iter().copied());
                let lf = field_at(fs, &leaf);
                let q = lf.col + e as usize * lf.stride;
                if bools {
                    data[j] = u8::from(self.p[q] == b'T');
                } else {
                    data[j * es..j * es + es].copy_from_slice(&self.p[q..q + es]);
                }
            }
            return Ok(JValue::NdArray(Box::new(NdArray {
                dtype: dt,
                dims: shape,
                order: Order::RowMajor,
                complex: false,
                data,
            })));
        }
        self.spend(budget, 1)?;
        let mut items = Vec::with_capacity(f.sub.len());
        for k in 0..f.sub.len() {
            let mut sub = path.to_vec();
            sub.push(k);
            items.push(self.record_value(fs, &sub, e, tables, count, budget)?);
        }
        Ok(JValue::Array(items))
    }

    /// Where each leaf's bytes lie: interleaved records (`rec` bytes apart) or columns, one
    /// per leaf, in schema order.
    fn place(
        fs: &mut [Field],
        base: usize,
        rec: usize,
        columnar: bool,
        count: u64,
        inrec: &mut usize,
        colstart: &mut usize,
    ) {
        for f in fs.iter_mut() {
            if f.kind == b'{' || f.kind == b'[' {
                Self::place(&mut f.sub, base, rec, columnar, count, inrec, colstart);
            } else if columnar {
                f.col = base + *colstart;
                f.stride = f.width;
                *colstart += count as usize * f.width;
            } else {
                f.col = base + *inrec;
                f.stride = rec;
                *inrec += f.width;
            }
        }
    }

    /// Records as nested lists for an N-D count (a column-major count reorders them first).
    fn nest(&self, flat: Vec<JValue>, dims: &[u64], order: Order, budget: &mut usize) -> Result<JValue, Error> {
        if dims.len() <= 1 {
            return Ok(JValue::Array(flat));
        }
        let mut level = flat;
        if order == Order::ColMajor {
            let nd = dims.len();
            let mut idx = vec![0u64; nd];
            let mut out = Vec::with_capacity(level.len());
            for _ in 0..level.len() {
                let (mut c, mut s) = (0u64, 1u64);
                for k in 0..nd {
                    c += idx[k] * s;
                    s *= dims[k];
                }
                out.push(std::mem::replace(&mut level[c as usize], JValue::Null));
                for k in (0..nd).rev() {
                    idx[k] += 1;
                    if idx[k] < dims[k] {
                        break;
                    }
                    idx[k] = 0;
                }
            }
            level = out;
        }
        // group the innermost dimension first
        for k in (1..dims.len()).rev() {
            let g = dims[k] as usize;
            let up = if let Some(n) = level.len().checked_div(g) {
                let mut up = Vec::with_capacity(n);
                let mut it = level.into_iter();
                loop {
                    let chunk: Vec<JValue> = it.by_ref().take(g).collect();
                    if chunk.len() < g {
                        break;
                    }
                    up.push(JValue::Array(chunk));
                }
                up
            } else {
                // a zero extent: the outer dimensions hold empty lists, each spent from the budget
                let outer = dims[..k]
                    .iter()
                    .try_fold(1u64, |a, &d| a.checked_mul(d))
                    .unwrap_or(u64::MAX);
                self.spend(budget, usize::try_from(outer).unwrap_or(usize::MAX))?;
                vec![JValue::Array(Vec::new()); outer as usize]
            };
            level = up;
        }
        Ok(JValue::Array(level))
    }

    /// A structure-of-arrays container, at its `$`: `columnar` for `{$` (columns) rather than
    /// `[$` (interleaved records). Read as a list of records.
    fn soa(&mut self, columnar: bool) -> Result<JValue, Error> {
        let mut fs = self.schema()?;
        if self.next()? != b'#' {
            return self.bad("a structure-of-arrays without a count");
        }
        let (dims, order) = self.dims_after_hash()?;
        let count = dims
            .iter()
            .try_fold(1u64, |a, &d| a.checked_mul(d))
            .ok_or_else(|| Error::new("array dimensions are too large", self.at))?;
        let mut rec = 0usize;
        for f in &fs {
            rec = self.width_sum(rec, f.width)?;
        }
        // a record of no bytes leaves the count unbounded by the data
        if rec == 0 {
            return self.bad("a structure-of-arrays schema whose records take no bytes");
        }
        if count > (self.remaining() / rec) as u64 {
            return self.eod();
        }
        let mut budget = self.p.len().saturating_mul(SOA_EXPANSION).saturating_add(1 << 16);
        let base = self.at;
        self.at += count as usize * rec;
        // the offset tables and their text follow the payload, in field order
        let mut slots = Vec::new();
        Self::collect_offsets(&fs, &mut slots, &[]);
        let mut tables = Vec::with_capacity(slots.len());
        for (s, slot) in slots.iter().enumerate() {
            let f = field_at_mut(&mut fs, slot);
            let w = f.width;
            f.oslot = s;
            if count + 1 > (self.remaining() / w) as u64 {
                return self.eod();
            }
            let off: Vec<u64> = (0..=count as usize).map(|k| self.word(self.at + k * w, w)).collect();
            self.at += (count as usize + 1) * w;
            if off.windows(2).any(|p| p[0] > p[1]) {
                return self.bad("a decreasing string offset");
            }
            let total = off[count as usize];
            self.need(total)?;
            let text = self.at;
            self.at += total as usize;
            tables.push(TextTable { off, text });
        }
        let (mut inrec, mut colstart) = (0, 0);
        Self::place(&mut fs, base, rec, columnar, count, &mut inrec, &mut colstart);
        let mut records = Vec::with_capacity(count as usize);
        for e in 0..count {
            self.spend(&mut budget, 1)?;
            let mut m = Object::new();
            for k in 0..fs.len() {
                let v = self.record_value(&fs, &[k], e, &tables, count, &mut budget)?;
                m.insert(fs[k].name.as_str().into(), v);
            }
            records.push(JValue::Object(m));
        }
        self.nest(records, &dims, order, &mut budget)
    }
}

/// The BJData marker of a fixed-size element type.
fn marker_of(dt: DType) -> u8 {
    match dt {
        DType::Int8 => b'i',
        DType::UInt8 => b'U',
        DType::Int16 => b'I',
        DType::UInt16 => b'u',
        DType::Int32 => b'l',
        DType::UInt32 => b'm',
        DType::Int64 => b'L',
        DType::UInt64 => b'M',
        DType::Float16 => b'h',
        DType::Float32 => b'd',
        DType::Float64 => b'D',
        DType::Char => b'C',
        DType::Byte => b'B',
        DType::Bool => b'T',
    }
}

/// One step of a path into a value: an object member, or an array item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step<'s> {
    Key(&'s str),
    Index(usize),
}

/// The value at a path, decoding only that value: other members and items are skipped where
/// they lie, as JSON-Mmap reads one member of a large document. `Ok(None)` when the path
/// leads nowhere (a missing member, an index past the end, a step into a scalar). A key step
/// on an array tries the key as an index, as CouchDB's field paths do. Typed (`$`)
/// containers are decoded whole when a path goes through them.
pub fn get_path(bytes: &[u8], path: &[Step<'_>], o: &ReadOptions) -> Result<Option<JValue>, Error> {
    let mut r = Reader::new(bytes, 0, o);
    for (i, step) in path.iter().enumerate() {
        r.skip_noop();
        let found = match (r.peek()?, step) {
            (b'{', Step::Key(k)) => r.seek_member(k)?,
            (b'[', Step::Index(n)) => r.seek_item(*n)?,
            (b'[', Step::Key(k)) => match k.parse::<usize>() {
                Ok(n) => r.seek_item(n)?,
                Err(_) => Seek::Missing,
            },
            _ => Seek::Missing,
        };
        match found {
            Seek::Here => {}
            Seek::Missing => return Ok(None),
            // a typed container: the rest of the path (this step too) in its decoded value
            Seek::Whole(v) => return Ok(walk(Some(v), &path[i..])),
        }
    }
    r.skip_noop();
    Ok(Some(r.value()?))
}

/// Where a step of [`get_path`] led.
enum Seek {
    /// The reader is at the value.
    Here,
    /// A typed container, decoded.
    Whole(JValue),
    Missing,
}

fn walk(v: Option<JValue>, path: &[Step<'_>]) -> Option<JValue> {
    let mut cur = v?;
    for step in path {
        cur = match (cur, step) {
            (JValue::Object(mut o), Step::Key(k)) => o.shift_remove(*k)?,
            (JValue::Array(mut a), Step::Index(n)) if *n < a.len() => a.swap_remove(*n),
            (JValue::Array(mut a), Step::Key(k)) => {
                let n: usize = k.parse().ok()?;
                if n >= a.len() {
                    return None;
                }
                a.swap_remove(n)
            }
            (JValue::NdArray(a), step) => {
                let n = match step {
                    Step::Index(n) => *n,
                    Step::Key(k) => k.parse().ok()?,
                };
                let JValue::Array(mut items) = a.to_nested()? else {
                    return None;
                };
                if n >= items.len() {
                    return None;
                }
                items.swap_remove(n)
            }
            _ => return None,
        };
    }
    Some(cur)
}

/// Skips one value at `*at` without building it, and returns its byte range (after leading
/// no-ops). This is a full syntax check, as jdai's `skip_bjdata`.
pub fn skip(bytes: &[u8], at: &mut usize, o: &ReadOptions) -> Result<std::ops::Range<usize>, Error> {
    let mut r = Reader::new(bytes, *at, o);
    r.skip_noop();
    let start = r.at;
    r.skip_value()?;
    *at = r.at;
    Ok(start..r.at)
}

impl Reader<'_> {
    /// At an object: moves to the value of member `key`.
    fn seek_member(&mut self, key: &str) -> Result<Seek, Error> {
        let start = self.at;
        self.at += 1;
        if self.peek()? == b'$' {
            self.at = start;
            return Ok(Seek::Whole(self.value()?));
        }
        if self.peek()? == b'#' {
            self.at += 1;
            let k = self.count()?;
            if k > self.remaining() as u64 {
                return self.bad("a count larger than the data");
            }
            for _ in 0..k {
                if self.member_key_is(key)? {
                    return Ok(Seek::Here);
                }
                self.skip_value()?;
            }
            return Ok(Seek::Missing);
        }
        loop {
            self.skip_noop();
            if self.peek()? == b'}' {
                return Ok(Seek::Missing);
            }
            if self.member_key_is(key)? {
                return Ok(Seek::Here);
            }
            self.skip_value()?;
        }
    }

    /// At an array: moves to item `n`.
    fn seek_item(&mut self, n: usize) -> Result<Seek, Error> {
        let start = self.at;
        self.at += 1;
        if self.peek()? == b'$' {
            self.at = start;
            return Ok(Seek::Whole(self.value()?));
        }
        if self.peek()? == b'#' {
            self.at += 1;
            let k = self.count()?;
            if n as u64 >= k {
                return Ok(Seek::Missing);
            }
            for _ in 0..n {
                self.skip_value()?;
            }
            return Ok(Seek::Here);
        }
        let mut i = 0;
        loop {
            self.skip_noop();
            if self.peek()? == b']' {
                return Ok(Seek::Missing);
            }
            if i == n {
                return Ok(Seek::Here);
            }
            self.skip_value()?;
            i += 1;
        }
    }

    fn skip_value(&mut self) -> Result<(), Error> {
        self.skip_noop();
        self.depth += 1;
        if self.depth > self.max_depth {
            return self.bad("the data are nested too deeply");
        }
        let m = self.next()?;
        self.skip_of(m)?;
        self.depth -= 1;
        Ok(())
    }

    fn skip_of(&mut self, m: u8) -> Result<(), Error> {
        match m {
            b'[' => {
                if self.peek()? == b'$' {
                    // a typed array holds no nested values: read it whole
                    let _ = self.array()?;
                    return Ok(());
                }
                if self.peek()? == b'#' {
                    self.at += 1;
                    let k = self.count()?;
                    if k > self.remaining() as u64 {
                        return self.bad("a count larger than the data");
                    }
                    for _ in 0..k {
                        self.skip_value()?;
                    }
                    return Ok(());
                }
                loop {
                    self.skip_noop();
                    if self.peek()? == b']' {
                        self.at += 1;
                        return Ok(());
                    }
                    self.skip_value()?;
                }
            }
            b'{' => {
                if self.peek()? == b'$' {
                    let _ = self.object()?;
                    return Ok(());
                }
                if self.peek()? == b'#' {
                    self.at += 1;
                    let k = self.count()?;
                    if k > self.remaining() as u64 {
                        return self.bad("a count larger than the data");
                    }
                    for _ in 0..k {
                        self.member_key(false)?;
                        self.skip_value()?;
                    }
                    return Ok(());
                }
                loop {
                    self.skip_noop();
                    if self.peek()? == b'}' {
                        self.at += 1;
                        return Ok(());
                    }
                    self.member_key(false)?;
                    self.skip_value()?;
                }
            }
            _ => {
                self.value_of(m)?;
                Ok(())
            }
        }
    }
}

/// The members of the object `bytes` holds, written as JSON (`"k":v,...`, without the
/// braces) just as [`decode`] then [`JValue::write_json`] would write them, without building
/// the value; returns how many. None, with `out` as it was, when the bytes are not such an
/// object, are malformed, or hold what JSON shows another way (typed arrays, extensions,
/// high-precision numbers) or a repeated key: the caller decodes them instead.
pub fn write_json_members(bytes: &[u8], o: &ReadOptions, out: &mut Vec<u8>) -> Option<usize> {
    let mark = out.len();
    let mut r = Reader::new(bytes, 0, o);
    let done = (|| {
        r.skip_noop();
        if r.next().ok()? != b'{' {
            return None;
        }
        r.depth = 1;
        let n = r.json_members(out)?;
        r.skip_noop();
        (r.at == bytes.len()).then_some(n)
    })();
    if done.is_none() {
        out.truncate(mark);
    }
    done
}

/// Whether a value holds no extension (`E`) values anywhere: None when the bytes are not one
/// well-formed value. Typed and other optimized containers are skipped whole (they hold
/// numbers).
pub fn has_no_ext(bytes: &[u8], o: &ReadOptions) -> Option<bool> {
    let mut r = Reader::new(bytes, 0, o);
    let plain = r.no_ext_value()?;
    r.skip_noop();
    (r.at == bytes.len()).then_some(plain)
}

impl Reader<'_> {
    /// Past one value; false when it holds an extension value.
    fn no_ext_value(&mut self) -> Option<bool> {
        self.skip_noop();
        self.depth += 1;
        if self.depth > self.max_depth {
            return None;
        }
        let plain = match self.peek().ok()? {
            b'E' => {
                self.skip_value().ok()?;
                false
            }
            m @ (b'[' | b'{') => {
                let close = if m == b'[' { b']' } else { b'}' };
                let start = self.at;
                self.at += 1;
                if self.peek().ok()? == b'$' {
                    // typed: numbers (or the SoA records' fields), skipped whole
                    self.at = start;
                    self.skip_value().ok()?;
                    true
                } else {
                    let counted = self.peek().ok()? == b'#';
                    let k = if counted {
                        self.at += 1;
                        Some(self.count().ok()?)
                    } else {
                        None
                    };
                    let mut plain = true;
                    let mut i = 0u64;
                    loop {
                        if let Some(k) = k {
                            if i == k {
                                break;
                            }
                        } else {
                            self.skip_noop();
                            if self.peek().ok()? == close {
                                self.at += 1;
                                break;
                            }
                        }
                        if m == b'{' {
                            self.member_key(false).ok()?;
                        }
                        plain &= self.no_ext_value()?;
                        i += 1;
                    }
                    plain
                }
            }
            _ => {
                self.skip_value().ok()?;
                true
            }
        };
        self.depth -= 1;
        Some(plain)
    }
}

/// The members of an object (`{...}`, not a typed one), each key with the byte range of its
/// value, without decoding them. None when the bytes are not such an object, are malformed,
/// or repeat a key (decoding keeps a repeated key's first place and last value).
pub fn object_members(bytes: &[u8], o: &ReadOptions) -> Option<Vec<(String, std::ops::Range<usize>)>> {
    let mut r = Reader::new(bytes, 0, o);
    r.skip_noop();
    if r.next().ok()? != b'{' || r.peek().ok()? == b'$' {
        return None;
    }
    r.depth = 1;
    let mut out: Vec<(String, std::ops::Range<usize>)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut member = |r: &mut Reader<'_>, out: &mut Vec<(String, std::ops::Range<usize>)>| -> Option<()> {
        let key = r.member_key(false).ok()?.to_string();
        r.skip_noop();
        let start = r.at;
        r.skip_value().ok()?;
        if !seen.insert(key.clone()) {
            return None;
        }
        out.push((key, start..r.at));
        Some(())
    };
    if r.peek().ok()? == b'#' {
        r.at += 1;
        let k = r.count().ok()?;
        if k > r.remaining() as u64 {
            return None;
        }
        for _ in 0..k {
            member(&mut r, &mut out)?;
        }
    } else {
        loop {
            r.skip_noop();
            if r.peek().ok()? == b'}' {
                r.at += 1;
                break;
            }
            member(&mut r, &mut out)?;
        }
    }
    r.skip_noop();
    (r.at == bytes.len()).then_some(out)
}

/// One value's bytes as JSON, as [`write_json_members`] writes a member's. None, with `out`
/// as it was, when they hold what JSON shows another way or are malformed.
pub fn write_json_value(bytes: &[u8], o: &ReadOptions, out: &mut Vec<u8>) -> Option<()> {
    let mark = out.len();
    let mut r = Reader::new(bytes, 0, o);
    let done = (|| {
        r.json_value(out)?;
        r.skip_noop();
        (r.at == bytes.len()).then_some(())
    })();
    if done.is_none() {
        out.truncate(mark);
    }
    done
}

impl<'a> Reader<'a> {
    fn json_value(&mut self, out: &mut Vec<u8>) -> Option<()> {
        self.skip_noop();
        self.depth += 1;
        if self.depth > self.max_depth {
            return None;
        }
        let m = self.next().ok()?;
        match m {
            b'Z' => out.extend_from_slice(b"null"),
            b'T' => out.extend_from_slice(b"true"),
            b'F' => out.extend_from_slice(b"false"),
            b'S' => fairdb_jvalue::write_json_str(self.text().ok()?, out),
            b'[' => self.json_array(out)?,
            b'{' => {
                out.push(b'{');
                self.json_members(out)?;
                out.push(b'}');
            }
            _ if fixed_size(m) != 0 => self.number_of(m).ok()?.write_json(out),
            // H, E and the unknown
            _ => return None,
        }
        self.depth -= 1;
        Some(())
    }

    /// An array's items as JSON, '[' already read; typed arrays are not for this path.
    fn json_array(&mut self, out: &mut Vec<u8>) -> Option<()> {
        out.push(b'[');
        match self.peek().ok()? {
            b'$' => return None,
            b'#' => {
                self.at += 1;
                let k = self.count().ok()?;
                if k > self.remaining() as u64 {
                    return None;
                }
                for i in 0..k {
                    if i > 0 {
                        out.push(b',');
                    }
                    self.json_value(out)?;
                }
            }
            _ => {
                let mut first = true;
                loop {
                    self.skip_noop();
                    if self.peek().ok()? == b']' {
                        self.at += 1;
                        break;
                    }
                    if !first {
                        out.push(b',');
                    }
                    first = false;
                    self.json_value(out)?;
                }
            }
        }
        out.push(b']');
        Some(())
    }

    /// An object's members as JSON, '{' already read; returns how many.
    fn json_members(&mut self, out: &mut Vec<u8>) -> Option<usize> {
        let mut t = 0u8;
        if self.peek().ok()? == b'$' {
            self.at += 1;
            t = self.next().ok()?;
            if fixed_size(t) == 0 || self.peek().ok()? != b'#' {
                return None;
            }
        }
        let mut keys = Keys::default();
        let member = |r: &mut Self, out: &mut Vec<u8>, keys: &mut Keys<'a>| -> Option<()> {
            let key = r.member_key(t != 0).ok()?;
            // a repeated key: decode keeps its first place and last value
            if !keys.insert(key) {
                return None;
            }
            if keys.len > 1 {
                out.push(b',');
            }
            fairdb_jvalue::write_json_str(key, out);
            out.push(b':');
            if t != 0 {
                r.number_of(t).ok()?.write_json(out);
                Some(())
            } else {
                r.json_value(out)
            }
        };
        if self.peek().ok()? == b'#' {
            self.at += 1;
            let k = self.count().ok()?;
            if k > self.remaining() as u64 {
                return None;
            }
            for _ in 0..k {
                member(self, out, &mut keys)?;
            }
        } else {
            loop {
                self.skip_noop();
                if self.peek().ok()? == b'}' {
                    self.at += 1;
                    break;
                }
                member(self, out, &mut keys)?;
            }
        }
        Some(keys.len)
    }
}

/// The keys of an object seen so far: a list while short, a set once long.
#[derive(Default)]
struct Keys<'a> {
    len: usize,
    few: [&'a str; FEW_KEYS],
    many: std::collections::HashSet<&'a str>,
}

const FEW_KEYS: usize = 16;

impl<'a> Keys<'a> {
    /// False when the key was seen before.
    fn insert(&mut self, k: &'a str) -> bool {
        let new = if self.len < FEW_KEYS {
            !self.few[..self.len].contains(&k) && {
                self.few[self.len] = k;
                true
            }
        } else {
            if self.many.is_empty() {
                self.many.extend(self.few.iter().copied());
            }
            self.many.insert(k)
        };
        self.len += new as usize;
        new
    }
}
