//! Synchronous CPU translation with local Mozilla models.
mod error;
mod model;
mod tokenizer;

pub use error::Error;
pub use model::{Model, ModelBytes, ModelInfo, ModelVerifier, Vocabulary};

#[cfg(feature = "diagnostics")]
pub mod diagnostics;
mod inference;
mod ops;
mod runtime;
pub use runtime::pivot::{
    Boundary, PivotBatch, PivotError, PivotFailure, PivotIssue, PivotOptions, PivotResult,
    PivotSegment, PivotStatus, Spacing, TextFormat, direct_detailed, from_pivot, pivot,
    pivot_complete, pivot_detailed, to_pivot, translate_checked,
};
pub use runtime::{GenerationMode, StopReason, Translation, Translator};

#[cfg(feature = "test-injection")]
#[doc(hidden)]
pub mod injection;
