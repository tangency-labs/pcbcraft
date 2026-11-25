//! Frames, decodes and inventories arbitrary input; see `check.rs` for what must hold.
#![no_main]

#[path = "../check.rs"]
mod check;

libfuzzer_sys::fuzz_target!(|data: &[u8]| check::check(data));
