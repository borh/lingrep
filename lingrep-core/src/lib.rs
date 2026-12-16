pub mod analysis;
pub mod corpus;
pub mod dictionary;
pub mod digest;
pub mod error;
pub mod execution;
pub mod fsm;
#[cfg(feature = "bench-instrumentation")]
pub mod pipeline_work;
pub mod scope;
pub mod spill;
pub mod test_scale;
pub mod text_input;
pub mod token_match;
pub mod utils;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use error::PipelineError;
