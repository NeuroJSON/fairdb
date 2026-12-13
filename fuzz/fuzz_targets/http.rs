//! Requests from anywhere through the whole router: a method, a path (with its query), headers
//! and a body, one per line until an empty line. No handler may panic (a panic in a blocking
//! handler comes back as a 500 that says so). One in-memory server serves every input, so
//! documents, design documents and indexes made by earlier inputs are there for later ones.
//! (The check itself is in fuzz/checks.rs, shared with the corpus replay test.)
#![no_main]

#[path = "../checks.rs"]
mod checks;

libfuzzer_sys::fuzz_target!(|data: &[u8]| checks::http(data));
