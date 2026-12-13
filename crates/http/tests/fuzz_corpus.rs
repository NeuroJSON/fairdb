//! The fuzzers' minimized corpus (fixtures/fuzz/<target>, made by `compat/run-fuzz.sh min`)
//! through the fuzz targets' own checks (fuzz/checks.rs): what fuzzing found reachable is
//! run again by every `cargo test`, without nightly Rust or libFuzzer.

#[path = "../../../fuzz/checks.rs"]
mod checks;

use std::path::PathBuf;

fn corpus(target: &str) -> Vec<(String, Vec<u8>)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/fuzz")
        .join(target);
    let mut out: Vec<(String, Vec<u8>)> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().is_file())
                .map(|e| {
                    (
                        e.file_name().to_string_lossy().into_owned(),
                        std::fs::read(e.path()).unwrap(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// Every input of a target through its check; the inputs that fail are named.
fn replay(target: &str, check: fn(&[u8])) {
    let inputs = corpus(target);
    assert!(!inputs.is_empty(), "no corpus in fixtures/fuzz/{target}");
    let mut failed = Vec::new();
    for (name, data) in &inputs {
        if std::panic::catch_unwind(|| check(data)).is_err() {
            failed.push(name.clone());
        }
    }
    assert!(
        failed.is_empty(),
        "{} of {} inputs of {target} fail: {failed:?}",
        failed.len(),
        inputs.len()
    );
}

#[test]
fn bjdata_decode() {
    replay("bjdata_decode", checks::bjdata_decode);
}

#[test]
fn collate() {
    replay("collate", checks::collate);
}

#[test]
fn jdata() {
    replay("jdata", checks::jdata);
}

#[test]
fn json_doc() {
    replay("json_doc", checks::json_doc);
}

#[test]
fn lenient() {
    replay("lenient", checks::lenient);
}

#[test]
fn stored() {
    replay("stored", checks::stored);
}

#[test]
fn http() {
    replay("http", checks::http);
}
