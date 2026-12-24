//! fairdb-bjdata: a BJData Draft 4 (<https://neurojson.org/bjdata/draft4>) reader and writer for
//! fairdb's document bodies, ported from the C++ library jdai.

pub mod decode;
pub mod encode;

pub use decode::{
    decode, decode_all, decode_at, decode_with, get_path, has_no_ext, object_members, skip, write_json_members,
    write_json_value, ReadOptions, Step,
};
pub use encode::{encode, encode_into, encode_object, write_key, write_string, WriteOptions};

/// A malformed or unsupported document, with the byte offset where reading stopped.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("bjdata: {msg} (at byte {offset})")]
pub struct Error {
    pub msg: String,
    pub offset: usize,
}

impl Error {
    pub fn new(msg: impl Into<String>, offset: usize) -> Self {
        Error {
            msg: msg.into(),
            offset,
        }
    }
}

pub use fairdb_jvalue::{f16_to_f32, f32_to_f64_shortest};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_values_found() {
        use fairdb_jvalue::{JValue, Object};
        let o = WriteOptions::storage();
        let ext = JValue::Ext {
            kind: 7,
            bytes: vec![1, 2, 3],
        };
        let mut inner = Object::new();
        inner.insert("e".into(), ext.clone());
        let cases = [
            (JValue::Str("x".into()), true),
            (
                JValue::Array(vec![JValue::Int(1), JValue::Array(vec![]), JValue::Str("s".into())]),
                true,
            ),
            (JValue::Array(vec![JValue::Int(1), ext.clone()]), false),
            (JValue::Object(inner.clone()), false),
            (
                JValue::Array(vec![JValue::Object(Object::new()), JValue::Object(inner)]),
                false,
            ),
            (JValue::Array((0..300).map(|i| JValue::Int(i % 7)).collect()), true),
            (JValue::BigNum("123456789012345678901234567890".into()), true),
            (ext, false),
        ];
        for (v, plain) in cases {
            let b = encode(&v, &o).unwrap();
            assert_eq!(has_no_ext(&b, &ReadOptions::default()), Some(plain), "{v:?}");
        }
        // counted containers, as other writers make them
        assert_eq!(has_no_ext(b"[#U\x02i\x01i\x02", &ReadOptions::default()), Some(true));
        assert_eq!(has_no_ext(b"{#U\x01U\x01aZ", &ReadOptions::default()), Some(true));
        assert_eq!(has_no_ext(b"[i\x01", &ReadOptions::default()), None);
    }

    #[test]
    fn half_precision() {
        assert_eq!(f16_to_f32(0x3C00), 1.0);
        assert_eq!(f16_to_f32(0xC000), -2.0);
        assert_eq!(f16_to_f32(0x3555), 0.333_251_95);
        assert_eq!(f16_to_f32(0x0001), 5.960_464_5e-8);
        assert_eq!(f16_to_f32(0x7C00), f32::INFINITY);
        assert!(f16_to_f32(0x7E00).is_nan());
        assert_eq!(f16_to_f32(0x8000).to_bits(), 0x8000_0000);
    }
}
