//! Test-only, thread-local decoder prefix. Never enabled by the acceptance driver.
use std::cell::Cell;
#[derive(Clone, Copy)]
struct Injection {
    hop: usize,
    row: usize,
    selected: (usize, usize),
    token: u32,
}
thread_local! {static CURRENT:Cell<Option<Injection>>=const { Cell::new(None) };}
pub fn with_token<T>(hop: usize, row: usize, token: u32, f: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            CURRENT.set(None)
        }
    }
    assert!(CURRENT.get().is_none());
    let _reset = Reset;
    CURRENT.set(Some(Injection {
        hop: 0,
        row: 0,
        selected: (hop, row),
        token,
    }));
    f()
}
pub(crate) fn phase(name: &str) {
    if let Some(mut i) = CURRENT.get() {
        match name {
            "tokenize" => {
                i.hop += 1;
                i.row = 0
            }
            "encoder" => i.row += 1,
            _ => return,
        }
        CURRENT.set(Some(i))
    }
}
pub(crate) fn token() -> Option<u32> {
    CURRENT
        .get()
        .and_then(|i| ((i.hop, i.row) == i.selected).then_some(i.token))
}
