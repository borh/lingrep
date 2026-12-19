#![no_main]
use libfuzzer_sys::fuzz_target;
use lingrep_core::fsm::{compile_catalog, CompileLimits, PatternSource};

fuzz_target!(|data: &[u8]| {
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = compile_catalog(PatternSource::named("fuzz.lx", s), CompileLimits::default());
    }
});
