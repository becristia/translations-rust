use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Counting;
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
// SAFETY: System receives the original layout, pointer and size unmodified.
// The counter uses no heap allocation. This allocator only belongs to the CLI.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(p, l, n) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;
pub fn allocations() -> usize {
    ALLOCATIONS.load(Ordering::Relaxed)
}

#[derive(Default, Clone, Copy)]
pub struct Memory {
    pub current: Option<u64>,
    pub peak: Option<u64>,
    pub threads: Option<u32>,
}
#[cfg(target_os = "macos")]
pub fn sample() -> Memory {
    unsafe extern "C" {
        static mach_task_self_: u32;
        fn task_info(task: u32, flavor: u32, out: *mut i32, count: *mut u32) -> i32;
        fn proc_pidinfo(
            pid: i32,
            flavor: i32,
            arg: u64,
            buf: *mut std::ffi::c_void,
            size: i32,
        ) -> i32;
    }
    // SDK mach/task_info.h: TASK_VM_INFO (22), revision 3. In this ABI
    // phys_footprint and ledger_phys_footprint_peak start at 144 and 168.
    // libproc PROC_PIDTASKINFO (4) reports pti_threadnum at byte 84.
    let mut task = [0u64; 128];
    let mut count = (task.len() * 2) as u32;
    let mut proc = [0u32; 24];
    // SAFETY: private aligned buffers, bounded to their actual size (Mach
    // counts 32-bit words, libproc counts bytes). No borrowed data escapes.
    let status = unsafe { task_info(mach_task_self_, 22, task.as_mut_ptr().cast(), &mut count) };
    let n = unsafe {
        proc_pidinfo(
            std::process::id() as i32,
            4,
            0,
            proc.as_mut_ptr().cast(),
            96,
        )
    };
    let valid = status == 0 && count >= 44;
    Memory {
        current: valid.then_some(task[18]),
        peak: valid.then_some(task[21]),
        threads: (n == 96).then_some(proc[21]),
    }
}
#[cfg(not(target_os = "macos"))]
pub fn sample() -> Memory {
    Memory::default()
}
