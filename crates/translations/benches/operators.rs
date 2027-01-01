//! Run with cargo bench -p translations --bench operators --features diagnostics.
fn main() {
    translations::diagnostics::benchmark();
}
