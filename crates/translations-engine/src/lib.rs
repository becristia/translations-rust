//! Synchronous offline translation. The host owns immutable installations.
//! Catalog parsing, routing and plan validation never open model files.
mod cache;
mod catalog;
mod execute;
#[cfg(not(target_vendor = "apple"))]
mod hash;
#[cfg(target_vendor = "apple")]
#[path = "hash_macos.rs"]
mod hash;
mod language;
mod loader;
mod route;
pub use cache::*;
pub use catalog::*;
pub use execute::*;
pub use language::normalize;
pub use route::*;
pub use translations::{GenerationMode, PivotStatus as Status, StopReason, TextFormat};

use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    InvalidArgument,
    InvalidCatalog,
    UnsupportedLanguage,
    UnsupportedDirection,
    ScriptConversionUnsupported,
    ModelNotAllowed,
    VersionUnavailable,
    TierUnavailable,
    IntegrityError,
    BudgetUnknown,
    ResourceLimit,
    Busy,
    Closed,
    StalePlan,
    Io,
    Cancelled,
    InvalidUtf8,
    OutputLimit,
    EmptyPivot,
    IncompletePivot,
    UnsupportedModel,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Resolve,
    Acquire,
    Load,
    Tokenize,
    Decode,
    Compose,
}

#[derive(Clone, Debug)]
pub struct Error {
    pub code: Code,
    pub stage: Stage,
    pub hop: Option<u8>,
    pub direction: Option<Direction>,
    pub model: Option<ModelKey>,
    pub input: Option<usize>,
    pub segment: Option<usize>,
    pub stop: Option<StopReason>,
    pub width: Option<usize>,
    pub packages: Vec<ContentKey>,
}

pub type Result<T> = std::result::Result<T, Box<Error>>;
fn error(code: Code, stage: Stage) -> Box<Error> {
    Box::new(Error {
        code,
        stage,
        hop: None,
        direction: None,
        model: None,
        input: None,
        segment: None,
        stop: None,
        width: None,
        packages: Vec::new(),
    })
}
impl Error {
    fn at(mut self: Box<Self>, i: usize, d: &Direction, m: Option<&ModelKey>) -> Box<Self> {
        self.hop = Some(i as u8 + 1);
        self.direction = Some(d.clone());
        self.model = m.cloned();
        self
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:?} at {:?}, hop {:?}, input {:?}, segment {:?}",
            self.code, self.stage, self.hop, self.input, self.segment
        )
    }
}
impl std::error::Error for Error {}

pub type Direction = (Arc<str>, Arc<str>);
