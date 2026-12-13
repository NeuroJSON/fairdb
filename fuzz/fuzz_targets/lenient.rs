//! The request-line rewriter (raw `"` in targets) on arbitrary bytes read in arbitrary
//! pieces: it never panics, never loses or invents bytes outside request targets, and reads
//! the same however the input is split.
//! (The check itself is in fuzz/checks.rs, shared with the corpus replay test.)
#![no_main]

#[path = "../checks.rs"]
mod checks;

libfuzzer_sys::fuzz_target!(|data: &[u8]| checks::lenient(data));
