//! Native ABI. See include/translations.h for the ownership and threading contract.
//! All entry points are private to Rust callers. Raw pointers originate at the C boundary.
#[cfg(feature = "engine")]
mod engine;
use std::{
    ffi::c_char,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr, slice, str,
    sync::{
        Mutex, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
};
use translations::{Error, Model, ModelBytes, Translator, Vocabulary};

#[repr(C)]
#[derive(Clone, Copy)]
struct TrBytes {
    data: *const u8,
    len: usize,
}
struct TrModel(Model);
struct TrSession(Mutex<Translator>);
struct TrCancel(
    AtomicBool,
    #[cfg(feature = "engine")] translations_engine::Cancel,
);
struct TrResult(
    Vec<String>,
    #[cfg(feature = "engine")] Option<engine::Details>,
);
type Status = i32;
type Call<T> = Result<T, Status>;

const INVALID: Status = 1;
const LIMIT: Status = 7;
const PANIC: Status = 11;

fn mapped(error: Error) -> Status {
    match error {
        Error::Io(..) => 2,
        Error::Missing(_) => 3,
        Error::Ambiguous(_) => 4,
        Error::Corrupt(_) => 5,
        Error::Unsupported(_) => 6,
        Error::ResourceLimit(_) => LIMIT,
        Error::OutputLimit => 8,
        Error::Cancelled => 9,
        Error::Batch { source, .. } => mapped(*source),
        _ => INVALID,
    }
}
fn boundary(f: impl FnOnce() -> Call<()>) -> Status {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => e,
        Err(_) => PANIC,
    }
}

#[unsafe(no_mangle)]
extern "C" fn tr_abi_version() -> u32 {
    1
}
#[unsafe(no_mangle)]
extern "C" fn tr_error_message(status: Status) -> *const c_char {
    match status {
        0 => c"success",
        1 => c"invalid argument or UTF-8",
        2 => c"model I/O error",
        3 => c"missing model file",
        4 => c"ambiguous model directory",
        5 => c"corrupt model",
        6 => c"unsupported model",
        7 => c"resource limit exceeded",
        8 => c"generation limit reached",
        9 => c"cancelled",
        10 => c"session busy",
        11 => c"internal panic",
        12 => c"invalid inventory",
        13 => c"unsupported language",
        14 => c"unsupported direction",
        15 => c"unsupported script conversion",
        16 => c"model not allowed",
        17 => c"version unavailable",
        18 => c"tier unavailable",
        19 => c"model integrity error",
        20 => c"unknown memory budget",
        21 => c"engine closed",
        22 => c"stale plan",
        23 => c"invalid UTF-8",
        24 => c"empty pivot",
        25 => c"incomplete pivot",
        26 => c"installation required",
        _ => c"unknown error",
    }
    .as_ptr()
}

// SAFETY: the host must supply a writable, non-aliasing address. Never
// leave a stale result in it, including when construction unwinds.
unsafe fn create<T>(out: *mut *mut T, make: impl FnOnce() -> Call<T>) -> Status {
    boundary(|| {
        if out.is_null() || !out.is_aligned() {
            return Err(INVALID);
        }
        unsafe { out.write(ptr::null_mut()) };
        let value = make()?;
        unsafe { out.write(Box::into_raw(Box::new(value))) };
        Ok(())
    })
}
// SAFETY: non-null pointers are readable for count elements and valid for
// the duration of the call. Borrowed slices never escape a native call.
unsafe fn borrow<'a, T>(data: *const T, count: usize, max: usize) -> Call<&'a [T]> {
    if count == 0 {
        return Ok(&[]);
    }
    if data.is_null() || !data.is_aligned() {
        return Err(INVALID);
    }
    if count > max || count > isize::MAX as usize / size_of::<T>() {
        return Err(LIMIT);
    }
    Ok(unsafe { slice::from_raw_parts(data, count) })
}
unsafe fn text<'a>(value: TrBytes) -> Call<&'a str> {
    str::from_utf8(unsafe { borrow(value.data, value.len, 1 << 20) }?).map_err(|_| INVALID)
}
// SAFETY: a non-null pointer is a unique live Box allocated by create.
// No concurrent or outstanding borrows are permitted during destruction.
unsafe fn free<T>(raw: *mut T) {
    if !raw.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(raw) })));
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn tr_model_load(path: TrBytes, out: *mut *mut TrModel) -> Status {
    unsafe {
        create(out, || {
            let path = text(path)?;
            if path.is_empty() || path.contains('\0') {
                return Err(INVALID);
            }
            Model::from_dir(path).map(TrModel).map_err(mapped)
        })
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_model_load_from_memory(
    weights: TrBytes,
    shortlist: TrBytes,
    source: TrBytes,
    target: TrBytes,
    out: *mut *mut TrModel,
) -> Status {
    unsafe {
        create(out, || {
            let weights = borrow(weights.data, weights.len, 96 << 20)?;
            let shortlist = borrow(shortlist.data, shortlist.len, 32 << 20)?;
            let source = borrow(source.data, source.len, 8 << 20)?;
            let target = borrow(target.data, target.len, 8 << 20)?;
            if weights.is_empty() || shortlist.is_empty() || source.is_empty() {
                return Err(INVALID);
            }
            let source = source.to_vec();
            let vocab = if target.is_empty() {
                Vocabulary::Shared(source)
            } else {
                Vocabulary::Separate {
                    source,
                    target: target.to_vec(),
                }
            };
            Model::from_bytes(ModelBytes {
                weights: weights.to_vec(),
                shortlist: shortlist.to_vec(),
                vocab,
            })
            .map(TrModel)
            .map_err(mapped)
        })
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_model_free(p: *mut TrModel) {
    unsafe { free(p) }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_session_create(model: *const TrModel, out: *mut *mut TrSession) -> Status {
    unsafe {
        create(out, || {
            let model = model.as_ref().ok_or(INVALID)?;
            Ok(TrSession(Mutex::new(model.0.translator().map_err(mapped)?)))
        })
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_session_free(p: *mut TrSession) {
    unsafe { free(p) }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_cancel_create(out: *mut *mut TrCancel) -> Status {
    unsafe {
        create(out, || {
            Ok(TrCancel(
                AtomicBool::new(false),
                #[cfg(feature = "engine")]
                translations_engine::Cancel::new(),
            ))
        })
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_cancel(p: *const TrCancel) {
    if let Some(flag) = unsafe { p.as_ref() } {
        flag.0.store(true, Ordering::Relaxed);
        #[cfg(feature = "engine")]
        {
            let _ = boundary(|| {
                flag.1.cancel();
                Ok(())
            });
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_cancel_free(p: *mut TrCancel) {
    unsafe { free(p) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn tr_translate(
    session: *mut TrSession,
    input: TrBytes,
    cancel: *const TrCancel,
    out: *mut *mut TrResult,
) -> Status {
    unsafe { tr_translate_batch(session, &input, 1, cancel, out, ptr::null_mut()) }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_translate_batch(
    session: *mut TrSession,
    inputs: *const TrBytes,
    count: usize,
    cancel: *const TrCancel,
    out: *mut *mut TrResult,
    failed_index: *mut usize,
) -> Status {
    // SAFETY: live opaque handles are borrowed and never aliased mutably.
    // The mutex makes a simultaneous call fail instead of racing the workspace.
    unsafe {
        create(out, || {
            if !failed_index.is_null() && !failed_index.is_aligned() {
                return Err(INVALID);
            }
            let set_index = |i| {
                if !failed_index.is_null() {
                    failed_index.write(i)
                }
            };
            set_index(usize::MAX);
            let session = session.as_ref().ok_or(INVALID)?;
            let local = AtomicBool::new(false);
            let flag = cancel.as_ref().map_or(&local, |s| &s.0);
            let mut translator = session.0.try_lock().map_err(|e| match e {
                TryLockError::WouldBlock => 10,
                TryLockError::Poisoned(_) => PANIC,
            })?;
            let input = borrow(inputs, count, 4096)?;
            let mut rows = Vec::with_capacity(count);
            let mut bytes = 0;
            for (i, &v) in input.iter().enumerate() {
                if v.len > (1 << 20) - bytes {
                    set_index(i);
                    return Err(LIMIT);
                }
                bytes += v.len;
                rows.push(text(v).inspect_err(|_| set_index(i))?);
            }
            translator
                .translate_batch_cancellable(&rows, flag)
                .map(|rows| {
                    TrResult(
                        rows,
                        #[cfg(feature = "engine")]
                        None,
                    )
                })
                .map_err(|e| {
                    if let Error::Batch { index, .. } = &e {
                        set_index(*index)
                    }
                    mapped(e)
                })
        })
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_result_count(result: *const TrResult) -> usize {
    unsafe { result.as_ref() }.map_or(0, |r| r.0.len())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_result_get(
    result: *const TrResult,
    index: usize,
    out: *mut TrBytes,
) -> Status {
    boundary(|| {
        if out.is_null() || !out.is_aligned() {
            return Err(INVALID);
        }
        unsafe {
            out.write(TrBytes {
                data: ptr::null(),
                len: 0,
            })
        };
        let s = unsafe { result.as_ref() }
            .and_then(|r| r.0.get(index))
            .ok_or(INVALID)?;
        unsafe {
            out.write(TrBytes {
                data: s.as_ptr(),
                len: s.len(),
            })
        };
        Ok(())
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_result_free(p: *mut TrResult) {
    unsafe { free(p) }
}
