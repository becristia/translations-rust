//! macOS system SHA-256. No external crate or build step.
//! The SDK's CommonCrypto/CommonDigest.h specifies 26 uint32_t words
//! (count[2], hash[8], wbuf[16]) and an invariant success return of 1.
#[repr(C)]
pub(super) struct Hash([u32; 26]);

unsafe extern "C" {
    fn CC_SHA256_Init(ctx: *mut Hash) -> i32;
    fn CC_SHA256_Update(ctx: *mut Hash, data: *const u8, len: u32) -> i32;
    fn CC_SHA256_Final(out: *mut u8, ctx: *mut Hash) -> i32;
}

impl Hash {
    pub fn new() -> Self {
        let mut hash = Self([0; 26]);
        // SAFETY: uniquely borrowed context with the SDK size and alignment.
        unsafe {
            CC_SHA256_Init(&mut hash);
        }
        hash
    }

    pub fn update(&mut self, bytes: &[u8]) {
        for block in bytes.chunks(u32::MAX as usize) {
            // SAFETY: lengths are representable, inputs stay live throughout
            // the synchronous call and do not alias this mutable context.
            unsafe {
                CC_SHA256_Update(self, block.as_ptr(), block.len() as u32);
            }
        }
    }

    pub fn finish(mut self) -> [u8; 32] {
        let mut out = [0; 32];
        // SAFETY: the full 32-byte digest fits; the context is consumed once.
        unsafe {
            CC_SHA256_Final(out.as_mut_ptr(), &mut self);
        }
        out
    }
}

#[cfg(test)]
#[path = "hash.rs"]
mod portable;

#[test]
fn matches_portable_for_streamed_resource_sizes() {
    for n in [0, 1, 55, 56, 63, 64, 65, 32767, 32768, 65537, 131093] {
        let bytes: Vec<_> = (0..n).map(|i| (i % 251) as u8).collect();
        let mut expected = portable::Hash::new();
        expected.update(&bytes);
        let expected = expected.finish();
        for size in [17, 64, 32768, 65536] {
            let mut h = Hash::new();
            for block in bytes.chunks(size) {
                h.update(block)
            }
            assert_eq!(h.finish(), expected);
        }
    }
}
