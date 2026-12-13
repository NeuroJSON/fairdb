//! A JSON body as a document: `Doc::from_json` refuses or accepts without panicking; the
//! value writes back as JSON that reads as the same value; a JSON object as a Mango selector
//! parses or is refused, and matching it against the value does not panic.
//! (The check itself is in fuzz/checks.rs, shared with the corpus replay test.)
#![no_main]

#[path = "../checks.rs"]
mod checks;

libfuzzer_sys::fuzz_target!(|data: &[u8]| checks::json_doc(data));
