//! fairdb-jdata: JData arrays (<https://neurojson.org/jdata/draft3>) as stored: the codecs of
//! `_ArrayZipType_`, byte shuffling, the tile grid of `_ArrayChunks_` (ported from jdai), JSON-Mmap
//! paths, and reading or writing a region of an array by decoding only the tiles it meets.

pub mod array;
pub mod codec;
pub mod grid;
pub mod path;

pub use array::Layout;
pub use codec::Codec;
pub use grid::Grid;

/// An empty buffer with room for `n` bytes, or an error when the process cannot have them.
///
/// The sizes these crates allocate are declared by the document (`_ArraySize_`, a region, a
/// payload's length), so they are the sender's to choose: where `Vec::with_capacity` or
/// `vec![0; n]` would end the whole server, this refuses the one request.
pub fn try_buffer(n: usize) -> Result<Vec<u8>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| too_large(n))?;
    Ok(v)
}

/// `n` zeroed bytes, or an error when the process cannot have them ([`try_buffer`]).
///
/// The buffer itself comes from the allocator's zeroing path, as `vec![0; n]`'s does, so pages
/// nothing writes are never touched; the reservation before it only asks whether `n` bytes can
/// be had at all.
pub fn try_zeroed(n: usize) -> Result<Vec<u8>, Error> {
    drop(try_buffer(n)?);
    Ok(vec![0u8; n])
}

fn too_large(n: usize) -> Error {
    Error::Invalid(format!("{n} bytes are more than this process can hold"))
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error("not supported: {0}")]
    Unsupported(String),
    #[error("corrupt: {0}")]
    Corrupt(String),
}
