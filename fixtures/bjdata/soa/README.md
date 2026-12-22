# Structure-of-arrays fixtures

`soa_*.bjd` are jdai-rs 0.2.0's reference files (`crates/jdai/tests/reference/bjdata`): records
written as BJData structure-of-arrays containers by MATLAB-side `savebj` (`NAME.bjd`) and by led's
BJData writer (`NAME.led.bjd`). `NAME.json` is what jdai-rs 0.2.0 reads from each, as a list of
records; `crates/bjdata/tests/soa.rs` checks that FairDB reads the same.
