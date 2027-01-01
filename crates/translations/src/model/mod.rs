//! Bounded Marian v1 loader. No YAML sidecars or native libraries are required.
mod config;
mod container;
#[cfg(all(
    target_arch = "aarch64",
    any(
        target_os = "macos",
        target_os = "ios",
        target_os = "android",
        target_env = "ohos"
    )
))]
mod mapped;
mod shortlist;
mod weights;

use crate::{Error, tokenizer::Vocab};
use shortlist::Shortlist;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
pub(crate) use weights::*;

const MAX_MODEL: usize = 96 << 20;
const MAX_LEX: usize = 32 << 20;
const MAX_VOCAB: usize = 8 << 20;

pub enum Vocabulary {
    Shared(Vec<u8>),
    Separate { source: Vec<u8>, target: Vec<u8> },
}
pub struct ModelBytes {
    pub weights: Vec<u8>,
    pub shortlist: Vec<u8>,
    pub vocab: Vocabulary,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub format_version: u64,
    pub file_bytes: usize,
    pub parameters: usize,
    pub data_offset: usize,
    pub entries: usize,
    pub intgemm8: usize,
    pub fp32: usize,
    pub config_entries: usize,
    pub source_vocab: usize,
    pub target_vocab: usize,
    /// The same vocabulary is used on both sides, so source IDs enter the shortlist.
    pub shared: bool,
    pub encoder_layers: usize,
    pub decoder_layers: usize,
    pub dimension: usize,
    pub heads: usize,
    pub ffn: usize,
    pub shortlist_first: usize,
    pub shortlist_best: usize,
    pub shortlist_offsets: usize,
    pub shortlist_ids: usize,
    pub exporter: String,
    pub language_pair: Option<String>,
    pub release: Option<String>,
}

pub(crate) struct Inner {
    pub info: ModelInfo,
    pub net: Network,
    pub source: Vocab,
    pub target: Option<Vocab>,
    pub shortlist: Shortlist,
}

/// Immutable model. Cloning a handle shares all weights and vocabulary tables.
#[derive(Clone)]
pub struct Model(pub(crate) Arc<Inner>);

impl Model {
    pub fn info(&self) -> &ModelInfo {
        &self.0.info
    }
    /// Files in role order (weights, shortlist, shared or source vocabulary,
    /// optional target vocabulary). Only use with immutable host installations.
    pub fn resource_paths(path: impl AsRef<Path>) -> Result<Vec<PathBuf>, Error> {
        let files = Files::locate(path.as_ref())?;
        let mut paths = vec![files.weights, files.shortlist, files.source];
        paths.extend(files.target);
        Ok(paths)
    }

    pub fn from_dir(path: impl AsRef<Path>) -> Result<Self, Error> {
        Self::from_dir_cancellable(path, &AtomicBool::new(false))
    }
    /// Interrupt directory loading between reads and resource parsers.
    pub fn from_dir_cancellable(
        path: impl AsRef<Path>,
        cancel: &AtomicBool,
    ) -> Result<Self, Error> {
        Self::from_dir_checked(path, cancel, None)
    }

    /// Load with per-resource validation, using the exact bytes parsed.
    #[doc(hidden)]
    pub fn from_dir_checked<'a>(
        path: impl AsRef<Path>,
        cancel: &'a AtomicBool,
        verifier: Option<&'a mut dyn ModelVerifier>,
    ) -> Result<Self, Error> {
        let mut disk = Directory::new(path.as_ref(), cancel, verifier)?;
        let bytes = disk.read(0)?;
        Self::load(Weights::Owned(bytes), disk)
    }

    /// Experimental read-only mapping of the weight file. No implicit fallback.
    /// Only a mapping establishment error (Io("mmap", _)) is eligible for a
    /// separately budgeted retry via from_dir.
    ///
    /// # Safety
    /// The caller must guarantee that the selected install is immutable and
    /// accessible until the last model, clone and session has been dropped.
    /// In-place writes violate Rust's aliasing rules. Truncation and I/O
    /// failures can cause a fatal SIGBUS even after validation.
    #[cfg(all(
        target_arch = "aarch64",
        any(
            target_os = "macos",
            target_os = "ios",
            target_os = "android",
            target_env = "ohos"
        )
    ))]
    pub unsafe fn from_mapped_dir(path: impl AsRef<Path>) -> Result<Self, Error> {
        // SAFETY: identical lifetime and accessibility contract.
        unsafe { Self::from_mapped_dir_cancellable(path, &AtomicBool::new(false)) }
    }
    /// Cancellable variant of the experimental read-only mapping.
    ///
    /// # Safety
    /// Keep the installation immutable and accessible for the lifetime of all
    /// model and session clones, exactly as for from_mapped_dir.
    #[cfg(all(
        target_arch = "aarch64",
        any(
            target_os = "macos",
            target_os = "ios",
            target_os = "android",
            target_env = "ohos"
        )
    ))]
    pub unsafe fn from_mapped_dir_cancellable(
        path: impl AsRef<Path>,
        cancel: &AtomicBool,
    ) -> Result<Self, Error> {
        // SAFETY: the caller promises immutable, accessible storage.
        unsafe { Self::from_mapped_dir_checked(path, cancel, None) }
    }

    /// Validate and map the same immutable file descriptor, without faulting
    /// the entire mapping into this process just to compute the digest.
    ///
    /// # Safety
    /// The entire installation must remain immutable and accessible until
    /// the last model and session are gone, just as for from_mapped_dir.
    #[doc(hidden)]
    #[cfg(all(
        target_arch = "aarch64",
        any(
            target_os = "macos",
            target_os = "ios",
            target_os = "android",
            target_env = "ohos"
        )
    ))]
    pub unsafe fn from_mapped_dir_checked<'a>(
        path: impl AsRef<Path>,
        cancel: &'a AtomicBool,
        verifier: Option<&'a mut dyn ModelVerifier>,
    ) -> Result<Self, Error> {
        let mut disk = Directory::new(path.as_ref(), cancel, verifier)?;
        let (file, len, role) = disk.open(0)?;
        let file = if disk.verifier.is_some() {
            let mut reader = disk.reader(file);
            // Keep large streaming buffers off small mobile worker stacks (e.g. 128 KiB musl).
            let mut buf = Vec::new();
            buf.try_reserve_exact(256 * 1024)
                .map_err(|_| Error::ResourceLimit(role))?;
            buf.resize(256 * 1024, 0);
            let mut remaining = len;
            while remaining != 0 {
                let count = remaining.min(buf.len());
                let read = reader.read(&mut buf[..count]);
                check(cancel)?;
                let n = read.map_err(|e| Error::Io(role, e))?;
                if n == 0 {
                    return Err(Error::Corrupt(role));
                }
                remaining -= n;
            }
            let tail = reader.read(&mut buf[..1]);
            check(cancel)?;
            if tail.map_err(|e| Error::Io(role, e))? != 0 {
                return Err(Error::Corrupt(role));
            }
            let file = reader.file;
            disk.finish(0)?;
            file
        } else {
            file
        };
        // SAFETY: the same verified, immutable inode is retained. mmap uses
        // offset zero independently of the current file cursor.
        let mapping = unsafe { mapped::Mapping::new(file, len) }?;
        Self::load(Weights::Mapped(mapping), disk)
    }

    pub fn from_bytes(bytes: ModelBytes) -> Result<Self, Error> {
        if bytes.weights.len() > MAX_MODEL || bytes.shortlist.len() > MAX_LEX {
            return Err(Error::ResourceLimit("model files"));
        }
        Self::load(
            Weights::Owned(bytes.weights),
            (bytes.vocab, bytes.shortlist),
        )
    }

    fn load(weights: Weights, source: impl Resources) -> Result<Self, Error> {
        let weights = Arc::new(weights);
        let mut container = container::Container::parse(&weights)?;
        let cfg = config::parse(container.config()?)?;
        let (source, target, shortlist) = source.parse(cfg.src, cfg.tgt)?;
        // A tied Wemb can still index two distinct SPM vocabularies.
        if target.is_none() && !cfg.tied_embeddings {
            return Err(Error::Corrupt("vocabulary layout"));
        }
        let out = target.as_ref().unwrap_or(&source);
        if source.len() != cfg.src || out.len() != cfg.tgt {
            return Err(Error::Corrupt("vocabulary dimensions"));
        }
        if shortlist.first <= out.eos as usize {
            return Err(Error::Corrupt("shortlist EOS"));
        }
        let info = ModelInfo {
            format_version: 1,
            file_bytes: weights.len(),
            parameters: container.parameters,
            data_offset: container.offset,
            entries: container.ints + container.floats + 1,
            intgemm8: container.ints,
            fp32: container.floats,
            config_entries: 1,
            source_vocab: cfg.src,
            target_vocab: cfg.tgt,
            shared: target.is_none(),
            encoder_layers: 6,
            decoder_layers: cfg.layers,
            dimension: cfg.dim,
            heads: 8,
            ffn: cfg.ffn,
            shortlist_first: shortlist.first,
            shortlist_best: shortlist.best,
            shortlist_offsets: shortlist.offsets.len(),
            shortlist_ids: shortlist.ids.len(),
            exporter: cfg.export.clone(),
            language_pair: None,
            release: None,
        };
        let net = container.bind(&cfg)?;
        Ok(Self(Arc::new(Inner {
            info,
            net,
            source,
            target,
            shortlist,
        })))
    }
}

pub(crate) enum Weights {
    Owned(Vec<u8>),
    #[cfg(all(
        target_arch = "aarch64",
        any(
            target_os = "macos",
            target_os = "ios",
            target_os = "android",
            target_env = "ohos"
        )
    ))]
    Mapped(mapped::Mapping),
}
impl std::ops::Deref for Weights {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Owned(v) => v,
            #[cfg(all(
                target_arch = "aarch64",
                any(
                    target_os = "macos",
                    target_os = "ios",
                    target_os = "android",
                    target_env = "ohos"
                )
            ))]
            Self::Mapped(v) => v,
        }
    }
}

fn is_symlink_loop(e: &std::io::Error) -> bool {
    #[cfg(target_vendor = "apple")]
    const ELOOP: i32 = 62;
    #[cfg(any(target_os = "linux", target_os = "android", target_env = "ohos"))]
    const ELOOP: i32 = 40;
    #[cfg(any(
        target_vendor = "apple",
        target_os = "linux",
        target_os = "android",
        target_env = "ohos"
    ))]
    return e.raw_os_error() == Some(ELOOP);
    #[cfg(not(any(
        target_vendor = "apple",
        target_os = "linux",
        target_os = "android",
        target_env = "ohos"
    )))]
    {
        let _ = e;
        false
    }
}

fn open(
    path: &Path,
    role: &'static str,
    max: usize,
    verified: bool,
) -> Result<(fs::File, usize), Error> {
    let file_error = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Error::Missing(role)
        } else if verified && is_symlink_loop(&e) {
            Error::Corrupt(role)
        } else {
            Error::Io(role, e)
        }
    };
    // Reject devices, directories and FIFOs before open (a pipe can block).
    // Recheck the actual handle as well, since the directory can change.
    let meta = if verified {
        fs::symlink_metadata(path)
    } else {
        fs::metadata(path)
    };
    if !meta.map_err(file_error)?.is_file() {
        return Err(Error::Corrupt(role));
    }
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(target_vendor = "apple")]
    if verified {
        use std::os::unix::fs::OpenOptionsExt;
        // Darwin sys/fcntl.h (macOS & iOS): O_NOFOLLOW (0x100) | O_NONBLOCK (0x04).
        options.custom_flags(0x100 | 0x04);
    }
    #[cfg(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android", target_env = "ohos")
    ))]
    if verified {
        use std::os::unix::fs::OpenOptionsExt;
        // AArch64 Linux/Android/OHOS asm/fcntl.h: O_NOFOLLOW (0100000 = 0x8000) | O_NONBLOCK (04000 = 0x800).
        options.custom_flags(0x8000 | 0x800);
    }
    #[cfg(all(
        target_arch = "x86_64",
        any(target_os = "linux", target_os = "android")
    ))]
    if verified {
        use std::os::unix::fs::OpenOptionsExt;
        // x86_64 Linux/Android fcntl.h: O_NOFOLLOW (0400000 = 0x20000) | O_NONBLOCK (04000 = 0x800).
        options.custom_flags(0x20000 | 0x800);
    }
    let file = options.open(path).map_err(file_error)?;
    let info = file.metadata().map_err(|e| Error::Io(role, e))?;
    if !info.is_file() {
        return Err(Error::Corrupt(role));
    }
    if info.len() > max as u64 {
        return Err(if verified {
            Error::Corrupt(role)
        } else {
            Error::ResourceLimit(role)
        });
    }
    Ok((file, info.len() as usize))
}

fn check(cancel: &AtomicBool) -> Result<(), Error> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}
/// Resource indices follow Model::resource_paths. Updates cover precisely
/// one file up to finish(), including all bytes in the streamed shortlist.
#[doc(hidden)]
pub trait ModelVerifier {
    fn size(&self, index: usize) -> Option<u64>;
    fn update(&mut self, bytes: &[u8]);
    fn finish(&mut self, index: usize) -> bool;
}

struct Interruptible<'a> {
    file: fs::File,
    cancel: &'a AtomicBool,
    verifier: Option<&'a mut dyn ModelVerifier>,
}
impl Read for Interruptible<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        let cap = if self.verifier.is_some() {
            256 * 1024
        } else {
            1024 * 1024
        };
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(std::io::Error::other("cancelled"));
            }
            let n = bytes.len().min(cap);
            match self.file.read(&mut bytes[..n]) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Ok(n) => {
                    if n != 0
                        && let Some(v) = self.verifier.as_mut()
                    {
                        v.update(&bytes[..n]);
                    }
                    return Ok(n);
                }
                Err(e) => return Err(e),
            }
        }
    }
}
fn read(path: &Path, role: &'static str, max: usize) -> Result<Vec<u8>, Error> {
    let (file, len) = open(path, role, max, false)?;
    read_bytes(file, len, role)
}
fn read_bytes(mut file: impl Read, len: usize, role: &'static str) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| Error::ResourceLimit(role))?;
    bytes.resize(len, 0);
    let mut read = 0;
    while read < len {
        match file.read(&mut bytes[read..]) {
            Ok(0) => return Err(Error::Corrupt(role)),
            Ok(n) => read += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(Error::Io(role, e)),
        }
    }
    let mut tail = [0u8; 1];
    loop {
        match file.read(&mut tail) {
            Ok(0) => return Ok(bytes),
            Ok(_) => return Err(Error::Corrupt(role)),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(Error::Io(role, e)),
        }
    }
}
trait Resources {
    fn parse(self, src: usize, tgt: usize) -> Result<(Vocab, Option<Vocab>, Shortlist), Error>;
}

impl Resources for (Vocabulary, Vec<u8>) {
    fn parse(self, src: usize, tgt: usize) -> Result<(Vocab, Option<Vocab>, Shortlist), Error> {
        let (a, b) = match self.0 {
            Vocabulary::Shared(v) => (Vocab::parse(v)?, None),
            Vocabulary::Separate { source, target } => {
                (Vocab::parse(source)?, Some(Vocab::parse(target)?))
            }
        };
        Ok((a, b, Shortlist::parse(&self.1, src, tgt)?))
    }
}

struct Files {
    weights: PathBuf,
    shortlist: PathBuf,
    source: PathBuf,
    target: Option<PathBuf>,
}

struct Directory<'a> {
    files: Files,
    cancel: &'a AtomicBool,
    verifier: Option<&'a mut dyn ModelVerifier>,
}
impl<'a> Directory<'a> {
    fn new(
        dir: &Path,
        cancel: &'a AtomicBool,
        verifier: Option<&'a mut dyn ModelVerifier>,
    ) -> Result<Self, Error> {
        check(cancel)?;
        let files = Files::locate(dir)?;
        if let Some(v) = &verifier
            && files.target.is_some() != v.size(3).is_some()
        {
            return Err(Error::Corrupt("vocabulary layout"));
        }
        Ok(Self {
            files,
            cancel,
            verifier,
        })
    }
    fn open(&self, index: usize) -> Result<(fs::File, usize, &'static str), Error> {
        check(self.cancel)?;
        let (path, role, limit) = match index {
            0 => (&self.files.weights, "model", MAX_MODEL),
            1 => (&self.files.shortlist, "shortlist", MAX_LEX),
            2 => (
                &self.files.source,
                if self.files.target.is_some() {
                    "source vocabulary"
                } else {
                    "shared vocabulary"
                },
                MAX_VOCAB,
            ),
            3 => (
                self.files
                    .target
                    .as_ref()
                    .ok_or(Error::Missing("target vocabulary"))?,
                "target vocabulary",
                MAX_VOCAB,
            ),
            _ => unreachable!(),
        };
        let (file, len) = open(path, role, limit, self.verifier.is_some())?;
        if let Some(v) = &self.verifier
            && v.size(index) != Some(len as u64)
        {
            return Err(Error::Corrupt(role));
        }
        Ok((file, len, role))
    }
    fn reader(&mut self, file: fs::File) -> Interruptible<'_> {
        Interruptible {
            file,
            cancel: self.cancel,
            verifier: self
                .verifier
                .as_mut()
                .map(|v| &mut **v as &mut dyn ModelVerifier),
        }
    }
    fn finish(&mut self, index: usize) -> Result<(), Error> {
        check(self.cancel)?;
        if let Some(v) = self.verifier.as_mut()
            && !v.finish(index)
        {
            return Err(Error::Corrupt("model resource digest"));
        }
        Ok(())
    }
    fn read(&mut self, index: usize) -> Result<Vec<u8>, Error> {
        let (file, len, role) = self.open(index)?;
        let data = read_bytes(self.reader(file), len, role);
        check(self.cancel)?;
        let bytes = data?;
        self.finish(index)?;
        Ok(bytes)
    }
}

impl Resources for Directory<'_> {
    fn parse(mut self, src: usize, tgt: usize) -> Result<(Vocab, Option<Vocab>, Shortlist), Error> {
        let source = Vocab::parse(self.read(2)?)?;
        let target = if self.files.target.is_some() {
            Some(Vocab::parse(self.read(3)?)?)
        } else {
            None
        };
        let (file, len, _) = self.open(1)?;
        let shortlist = Shortlist::read(self.reader(file), len, src, tgt);
        check(self.cancel)?;
        let shortlist = shortlist?;
        self.finish(1)?;
        Ok((source, target, shortlist))
    }
}

impl Files {
    fn locate(dir: &Path) -> Result<Self, Error> {
        let mut id = None;
        let mut shared = false;
        let mut separate = false;
        let mut compressed = false;
        for entry in fs::read_dir(dir).map_err(|e| Error::Io("model directory", e))? {
            let name = entry
                .map_err(|e| Error::Io("model directory", e))?
                .file_name();
            let Some(name) = name.to_str() else { continue };
            compressed |= name.ends_with(".gz");
            for (prefix, suffix) in [
                ("model.", ".intgemm.alphas.bin"),
                ("lex.50.50.", ".s2t.bin"),
                ("vocab.", ".spm"),
                ("srcvocab.", ".spm"),
                ("trgvocab.", ".spm"),
            ] {
                let Some(key) = name
                    .strip_prefix(prefix)
                    .and_then(|s| s.strip_suffix(suffix))
                else {
                    continue;
                };
                if key.is_empty() || id.as_ref().is_some_and(|s| s != key) {
                    return Err(Error::Ambiguous("model identifiers"));
                }
                id = Some(key.to_owned());
                shared |= prefix == "vocab.";
                separate |= matches!(prefix, "srcvocab." | "trgvocab.");
            }
        }
        let key = id.ok_or(if compressed {
            Error::Unsupported("compressed files, decompress first")
        } else {
            Error::Missing("model files")
        })?;
        if shared && separate {
            return Err(Error::Ambiguous("vocabulary layout"));
        }
        let vocab_path = |prefix: &str| -> PathBuf { dir.join(format!("{prefix}vocab.{key}.spm")) };
        Ok(Self {
            weights: dir.join(format!("model.{key}.intgemm.alphas.bin")),
            shortlist: dir.join(format!("lex.50.50.{key}.s2t.bin")),
            source: vocab_path(if separate { "src" } else { "" }),
            target: separate.then(|| vocab_path("trg")),
        })
    }
    fn source_bytes(&self) -> Result<Vec<u8>, Error> {
        read(
            &self.source,
            if self.target.is_some() {
                "source vocabulary"
            } else {
                "shared vocabulary"
            },
            MAX_VOCAB,
        )
    }
    fn target_bytes(&self) -> Result<Option<Vec<u8>>, Error> {
        self.target
            .as_ref()
            .map(|p| read(p, "target vocabulary", MAX_VOCAB))
            .transpose()
    }
}

impl ModelBytes {
    /// Locate one uncompressed, consistently named set. The file name does not
    /// authenticate a release. Validate the install against a trusted manifest.
    pub fn from_dir(path: impl AsRef<Path>) -> Result<Self, Error> {
        let files = Files::locate(path.as_ref())?;
        let source = files.source_bytes()?;
        let vocab = match files.target_bytes()? {
            Some(target) => Vocabulary::Separate { source, target },
            None => Vocabulary::Shared(source),
        };
        Ok(Self {
            weights: read(&files.weights, "model", MAX_MODEL)?,
            shortlist: read(&files.shortlist, "shortlist", MAX_LEX)?,
            vocab,
        })
    }
}
