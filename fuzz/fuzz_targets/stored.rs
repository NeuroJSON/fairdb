//! Records as the store holds them, damaged: a stored body and a document's revision
//! information decode to an error rather than a panic.
//! (The check itself is in fuzz/checks.rs, shared with the corpus replay test.)
#![no_main]

#[path = "../checks.rs"]
mod checks;

libfuzzer_sys::fuzz_target!(|data: &[u8]| checks::stored(data));
