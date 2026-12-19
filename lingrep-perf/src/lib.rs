//! Performance campaign adjudication, planning, reporting, and counted-work screening.
//!
//! Modules that depend on `lingrep-core` (`orchestrate` and `work`) are gated behind the
//! `screen` feature because Cargo workspace feature unification would otherwise compile
//! `lingrep-core`'s `bench-instrumentation` counters into the `ling` binary.

pub mod calibration;
pub mod campaign;
pub mod plan;
pub mod report;
pub mod stats;

#[cfg(feature = "screen")]
pub mod orchestrate;

#[cfg(feature = "screen")]
pub mod work;
