//! The compression codecs of JData `_ArrayZipType_` (jdai's `codec.hpp`, `lzcodecs.cpp`), and
//! byte shuffling (`_ArrayShuffle_`).

use std::io::{Read, Write};

use crate::Error;

/// A codec named by `_ArrayZipType_`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Codec {
    Zlib,
    Gzip,
    Zstd,
    /// A raw LZ4 block (no frame, no size prefix), as jdai writes it.
    Lz4,
    /// Read as LZ4; written as LZ4 too (the stream format is the same).
    Lz4hc,
    /// No compression (`base64`/`identity`: the payload is the data).
    Identity,
}

impl Codec {
    pub fn from_name(name: &str) -> Result<Codec, Error> {
        Ok(match name {
            "zlib" => Codec::Zlib,
            "gzip" => Codec::Gzip,
            "zstd" => Codec::Zstd,
            "lz4" => Codec::Lz4,
            "lz4hc" => Codec::Lz4hc,
            "base64" | "identity" => Codec::Identity,
            other => return Err(Error::Unsupported(format!("_ArrayZipType_ {other:?}"))),
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Codec::Zlib => "zlib",
            Codec::Gzip => "gzip",
            Codec::Zstd => "zstd",
            Codec::Lz4 => "lz4",
            Codec::Lz4hc => "lz4hc",
            Codec::Identity => "base64",
        }
    }

    /// The most bytes `n` bytes of this codec's payload can decode to: DEFLATE's 1032:1 and
    /// LZ4's 255:1, with room for headers. Zstandard has no bound worth checking (`None`).
    pub fn bound(self, n: usize) -> Option<usize> {
        match self {
            Codec::Identity => Some(n),
            Codec::Zlib | Codec::Gzip => Some(n.saturating_mul(1032).saturating_add(1 << 10)),
            Codec::Lz4 | Codec::Lz4hc => Some(n.saturating_mul(255).saturating_add(16)),
            Codec::Zstd => None,
        }
    }

    /// Decompresses a payload that must hold exactly `size` bytes.
    ///
    /// `size` is the document's to declare: a size the payload cannot decode to ([`Codec::bound`])
    /// is refused before anything is allocated, and the output buffer is only reserved, never
    /// filled ahead of the data, so a false declaration costs no more than the data produce.
    pub fn decompress(self, data: &[u8], size: usize) -> Result<Vec<u8>, Error> {
        let bad = |m: &str| Error::Corrupt(format!("{} payload: {m}", self.name()));
        if self.bound(data.len()).is_some_and(|b| size > b) {
            return Err(bad(&format!(
                "{} bytes cannot decode to the {size} declared",
                data.len()
            )));
        }
        let out = match self {
            Codec::Identity => data.to_vec(),
            Codec::Zlib | Codec::Gzip => {
                let mut out = crate::try_buffer(size)?;
                let r: Box<dyn Read> = if self == Codec::Zlib {
                    Box::new(flate2::read::ZlibDecoder::new(data))
                } else {
                    Box::new(flate2::read::MultiGzDecoder::new(data))
                };
                // never more than the array needs
                r.take(size as u64 + 1)
                    .read_to_end(&mut out)
                    .map_err(|e| bad(&e.to_string()))?;
                out
            }
            Codec::Zstd => {
                let mut out = crate::try_buffer(size)?;
                zstd::bulk::Decompressor::new()
                    .and_then(|mut d| d.decompress_to_buffer(data, &mut out))
                    .map_err(|e| bad(&e.to_string()))?;
                out
            }
            Codec::Lz4 | Codec::Lz4hc => {
                let mut out = crate::try_zeroed(size)?;
                let n = lz4_flex::block::decompress_into(data, &mut out).map_err(|e| bad(&e.to_string()))?;
                out.truncate(n);
                out
            }
        };
        if out.len() != size {
            return Err(bad(&format!("{} bytes where {size} were expected", out.len())));
        }
        Ok(out)
    }

    /// Compresses at the codec's default level.
    pub fn compress(self, data: &[u8]) -> Result<Vec<u8>, Error> {
        let io = |e: std::io::Error| Error::Corrupt(e.to_string());
        Ok(match self {
            Codec::Identity => data.to_vec(),
            Codec::Zlib => {
                let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                e.write_all(data).map_err(io)?;
                e.finish().map_err(io)?
            }
            Codec::Gzip => {
                let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                e.write_all(data).map_err(io)?;
                e.finish().map_err(io)?
            }
            Codec::Zstd => zstd::bulk::compress(data, 3).map_err(io)?,
            Codec::Lz4 | Codec::Lz4hc => lz4_flex::block::compress(data),
        })
    }
}

/// `_ArrayShuffle_`'s byte shuffle: byte `b` of element `i` goes to `b * count + i`.
pub fn shuffle(src: &[u8], es: usize) -> Vec<u8> {
    if es <= 1 || !src.len().is_multiple_of(es) {
        return src.to_vec();
    }
    let count = src.len() / es;
    let mut out = vec![0u8; src.len()];
    for (i, e) in src.chunks_exact(es).enumerate() {
        for (b, &byte) in e.iter().enumerate() {
            out[b * count + i] = byte;
        }
    }
    out
}

/// The inverse of [`shuffle`].
pub fn unshuffle(src: &[u8], es: usize) -> Vec<u8> {
    if es <= 1 || !src.len().is_multiple_of(es) {
        return src.to_vec();
    }
    let count = src.len() / es;
    let mut out = vec![0u8; src.len()];
    for (i, e) in out.chunks_exact_mut(es).enumerate() {
        for (b, byte) in e.iter_mut().enumerate() {
            *byte = src[b * count + i];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codecs_round_trip() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8 ^ (i / 1000) as u8).collect();
        for c in [
            Codec::Zlib,
            Codec::Gzip,
            Codec::Zstd,
            Codec::Lz4,
            Codec::Lz4hc,
            Codec::Identity,
        ] {
            let z = c.compress(&data).unwrap();
            assert_eq!(c.decompress(&z, data.len()).unwrap(), data, "{c:?}");
            assert!(c.decompress(&z, data.len() - 1).is_err(), "{c:?}: the size is checked");
            assert_eq!(Codec::from_name(c.name()).unwrap().name(), c.name());
        }
        assert!(Codec::Zlib.decompress(b"not zlib", 10).is_err());
        assert!(Codec::Identity.decompress(b"abc", 4).is_err());
    }

    #[test]
    fn declared_sizes_past_the_payload_are_refused() {
        // tiny payloads declaring 4 GiB and 800 GiB: an error, never an allocation of that
        // size (800 GiB used to end the process)
        for c in [Codec::Zlib, Codec::Gzip, Codec::Zstd, Codec::Lz4, Codec::Identity] {
            let z = c.compress(&[0u8; 16]).unwrap();
            for size in [4usize << 30, 800 << 30, usize::MAX] {
                assert!(c.decompress(&z, size).is_err(), "{c:?} {size}");
            }
        }
        // the bound itself: a payload of zeros near DEFLATE's limit still decodes
        let zeros = vec![0u8; 1 << 22];
        let z = Codec::Zlib.compress(&zeros).unwrap();
        assert!(Codec::Zlib.bound(z.len()).unwrap() >= zeros.len());
        assert_eq!(Codec::Zlib.decompress(&z, zeros.len()).unwrap(), zeros);
        let z = Codec::Lz4.compress(&zeros).unwrap();
        assert_eq!(Codec::Lz4.decompress(&z, zeros.len()).unwrap(), zeros);
        assert!(Codec::from_name("lzma").is_err());
    }

    #[test]
    fn shuffle_is_byte_planes() {
        let src = [1u8, 2, 3, 4, 5, 6];
        assert_eq!(shuffle(&src, 2), [1, 3, 5, 2, 4, 6]);
        assert_eq!(unshuffle(&shuffle(&src, 3), 3), src);
        assert_eq!(shuffle(&src, 4), src, "not a whole number of elements: unchanged");
    }
}
