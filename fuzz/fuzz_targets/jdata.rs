//! JData arrays a client sends: the first line is a JSON array object (its type, size,
//! codec, chunking), the rest a payload; reading its layout and a region of it, and
//! decompressing payloads, refuse bad input without panicking or allocating without bound.
//! (The check itself is in fuzz/checks.rs, shared with the corpus replay test.)
#![no_main]

#[path = "../checks.rs"]
mod checks;

libfuzzer_sys::fuzz_target!(|data: &[u8]| checks::jdata(data));
