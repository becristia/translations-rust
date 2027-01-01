use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use translations::{Model, ModelVerifier};

struct Verifier<'a> {
    files: &'a [FileSpec],
    hash: hash::Hash,
}
impl ModelVerifier for Verifier<'_> {
    fn size(&self, index: usize) -> Option<u64> {
        self.files.get(index).map(|f| f.bytes)
    }
    fn update(&mut self, bytes: &[u8]) {
        self.hash.update(bytes);
    }
    fn finish(&mut self, index: usize) -> bool {
        let hash = std::mem::replace(&mut self.hash, hash::Hash::new());
        hash.finish() == self.files[index].digest
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LoadError {
    Code(Code),
    MapEstablish,
}

pub(super) fn load(
    m: &Descriptor,
    install: &Installation,
    mapped: bool,
    stop: &AtomicBool,
) -> std::result::Result<Model, LoadError> {
    let check = || {
        if stop.load(Ordering::Acquire) {
            Err(LoadError::Code(Code::Cancelled))
        } else {
            Ok(())
        }
    };
    let io = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => LoadError::Code(Code::IntegrityError),
        _ => LoadError::Code(Code::Io),
    };
    let model_error = |e: translations::Error| match e {
        translations::Error::Io("mmap", _) => LoadError::MapEstablish,
        translations::Error::Io(_, error) => io(error),
        translations::Error::Cancelled => LoadError::Code(Code::Cancelled),
        translations::Error::ResourceLimit(_) => LoadError::Code(Code::ResourceLimit),
        translations::Error::Unsupported(_) => LoadError::Code(Code::UnsupportedModel),
        _ => LoadError::Code(Code::IntegrityError),
    };
    check()?;
    // Hash the bytes seen by the parser. No pre-pass or reopening by path.
    let mut verifier = Verifier {
        files: &m.files,
        hash: hash::Hash::new(),
    };
    let model = if mapped {
        #[cfg(all(
            target_arch = "aarch64",
            any(
                target_os = "macos",
                target_os = "ios",
                target_os = "android",
                target_env = "ohos"
            )
        ))]
        // SAFETY: opt-in via EngineConfig::mapped, including future updates.
        unsafe {
            Model::from_mapped_dir_checked(&install.directory, stop, Some(&mut verifier))
        }
        #[cfg(not(all(
            target_arch = "aarch64",
            any(
                target_os = "macos",
                target_os = "ios",
                target_os = "android",
                target_env = "ohos"
            )
        )))]
        return Err(LoadError::Code(Code::UnsupportedModel));
    } else {
        Model::from_dir_checked(&install.directory, stop, Some(&mut verifier))
    }
    .map_err(model_error)?;
    check()?;
    let width = match m.architecture {
        Architecture::Tiny => 256,
        Architecture::BaseMemory => 384,
        Architecture::Base => 512,
    };
    if model.info().dimension != width {
        return Err(LoadError::Code(Code::IntegrityError));
    }
    Ok(model)
}
