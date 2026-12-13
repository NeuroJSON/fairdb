//! BJData from anywhere (a client's request body, a corrupt store): decoding never panics;
//! what decodes re-encodes to bytes that decode to the same bytes again; `skip` spans what
//! `decode_at` reads; `get_path` agrees with a lookup in the decoded value.
//! (The check itself is in fuzz/checks.rs, shared with the corpus replay test.)
#![no_main]

#[path = "../checks.rs"]
mod checks;

libfuzzer_sys::fuzz_target!(|data: &[u8]| checks::bjdata_decode(data));
