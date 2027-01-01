#!/bin/sh
set -eu
cargo build --release --locked -p translations-ffi
clang -std=c11 -O2 -Wall -Wextra -Werror -I crates/translations-ffi/include \
  crates/translations-ffi/tests/host.c target/release/libtranslations_ffi.a \
  -framework Security -framework CoreFoundation -o target/ffi-host
target/ffi-host "$@"
