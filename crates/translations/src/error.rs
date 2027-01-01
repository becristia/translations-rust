use std::{fmt, io};

/// Diagnostic fields identify the failed validation, never the input text.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    Io(&'static str, io::Error),
    Missing(&'static str),
    Ambiguous(&'static str),
    Corrupt(&'static str),
    Unsupported(&'static str),
    ResourceLimit(&'static str),
    OutputLimit,
    Cancelled,
    Batch { index: usize, source: Box<Error> },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(field, e) => write!(f, "{field}: {e}"),
            Self::Missing(field) => write!(f, "missing {field}"),
            Self::Ambiguous(field) => write!(f, "ambiguous {field}"),
            Self::Corrupt(field) => write!(f, "invalid {field}"),
            Self::Unsupported(field) => write!(f, "unsupported {field}"),
            Self::ResourceLimit(field) => write!(f, "{field} exceeds resource limit"),
            Self::OutputLimit => f.write_str("generation limit reached before EOS"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Batch { index, source } => write!(f, "input {index}: {source}"),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(_, e) => Some(e),
            Self::Batch { source, .. } => Some(source),
            _ => None,
        }
    }
}
