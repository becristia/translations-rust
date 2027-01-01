//! Only compiled for the three LP64 targets checked by tools/compat/mmap_abi.c.
use crate::Error;
use std::{ffi::c_void, fs::File, io, ops::Deref, os::fd::AsRawFd, ptr};

unsafe extern "C" {
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64)
    -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
}
const PROT_READ: i32 = 1;
const MAP_PRIVATE: i32 = 2;

pub(crate) struct Mapping {
    address: ptr::NonNull<c_void>,
    len: usize,
    _file: File,
}

// SAFETY: no writable views, fixed backing file for the lifetime of the
// mapping (caller's contract), and unmap only after the last Arc is gone.
unsafe impl Send for Mapping {}
// SAFETY: shared reads have no mutable state and cannot outlive the mapping.
unsafe impl Sync for Mapping {}

impl Mapping {
    pub(super) unsafe fn new(file: File, len: usize) -> Result<Self, Error> {
        if len == 0 {
            return Err(Error::Corrupt("empty model"));
        }
        // SAFETY: caller guarantees immutable contents. The handle was checked
        // as a regular file of exactly len bytes, bounded below isize::MAX.
        // Offset zero is page aligned on all targets. The OS picks the address.
        let address = unsafe {
            mmap(
                ptr::null_mut(),
                len,
                PROT_READ,
                MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if address.addr() == usize::MAX {
            return Err(Error::Io("mmap", io::Error::last_os_error()));
        }
        let Some(address) = ptr::NonNull::new(address) else {
            // SAFETY: successful mapping, but a null address cannot form a slice.
            if unsafe { munmap(address, len) } != 0 {
                return Err(Error::Io("munmap", io::Error::last_os_error()));
            }
            return Err(Error::Io("mmap", io::Error::other("null mapping")));
        };
        Ok(Self {
            address,
            len,
            _file: file,
        })
    }
}
impl Deref for Mapping {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        // SAFETY: initialized mapped bytes, alignment 1, immutable until Drop.
        unsafe { std::slice::from_raw_parts(self.address.as_ptr().cast(), self.len) }
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: exact base and length from mmap; no outstanding borrows.
        if unsafe { munmap(self.address.as_ptr(), self.len) } != 0 {
            let error = io::Error::last_os_error();
            debug_assert!(false, "munmap: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn establishment_failure_is_distinct_from_a_corrupt_file() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("translations-map-{}", std::process::id()));
        let file = File::options()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.set_len(1).unwrap();
        // SAFETY: private test file retained unchanged until the attempt exits.
        // PROT_READ must fail on a write-only descriptor.
        let result = unsafe { Mapping::new(file, 1) };
        std::fs::remove_file(path).unwrap();
        assert!(matches!(result, Err(Error::Io("mmap", _))));
    }
}
