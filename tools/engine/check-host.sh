#!/bin/sh
# Mac only. Reference model directories are read-only.
set -eu
cd "$(dirname "$0")/../.."
root=$1
previous=${2:-}
out="$PWD/target/engine-swift"
# Confirm the layout and C prototypes used by hash_macos.rs.
clang -std=c11 -Werror -x c -fsyntax-only - <<'C'
#include <CommonCrypto/CommonDigest.h>
#include <stdint.h>
_Static_assert(sizeof(CC_SHA256_CTX)==104 && _Alignof(CC_SHA256_CTX)==4,"context ABI");
_Static_assert(CC_SHA256_DIGEST_LENGTH==32,"digest ABI");
int (*i)(CC_SHA256_CTX*)=CC_SHA256_Init;
int (*u)(CC_SHA256_CTX*,const void*,uint32_t)=CC_SHA256_Update;
int (*f)(unsigned char*,CC_SHA256_CTX*)=CC_SHA256_Final;
C
export CARGO_TARGET_DIR="$PWD/target"
export TMPDIR="$PWD/.tmp/runtime"
mkdir -p "$out/include" "$out/module-cache" "$TMPDIR"
cp crates/translations-ffi/include/*.h bindings/apple/module.modulemap "$out/include/"
cargo build --offline --locked --release -p translations-ffi
python3 -B - "$out/mobile.bin" <<'PY'
from pathlib import Path
import sys
sys.path.insert(0, "tools/engine")
import catalog
Path(sys.argv[1]).write_bytes(catalog.compile_catalog(catalog.json.loads(catalog.LOCK.read_bytes())["models"],"test-mobile"))
PY
lib="$PWD/target/release/libtranslations_ffi.a"
set -- "$out/mobile.bin" "$root/models/zh-en--cjk_retrain_base-memory_cNY_yaJCStGwnTeXgW8A5w" \
    "$root/models/en-ja--llmaat_finetune10M_qe8_f2_ApiGGQIwTKuF9i_k3n9Q2Q"
clang -std=c11 -O2 -Wall -Wextra -Werror -I "$out/include" crates/translations-ffi/tests/engine.c \
    "$lib" -framework Security -framework CoreFoundation -o "$out/engine-host"
"$out/engine-host" "$@"
swiftc -swift-version 6 -warnings-as-errors -parse-as-library -emit-module -emit-library -static \
    -module-cache-path "$out/module-cache" -I "$out/include" -module-name Translations \
    -emit-module-path "$out/Translations.swiftmodule" -o "$out/libTranslations.a" \
    bindings/apple/Sources/Translations/*.swift
swiftc -swift-version 6 -warnings-as-errors -parse-as-library -module-cache-path "$out/module-cache" \
    -I "$out/include" -I "$out" tools/engine/check.swift "$out/libTranslations.a" "$lib" \
    -framework Security -framework CoreFoundation -o "$out/swift-host"
"$out/swift-host" "$@"
swiftc -swift-version 6 -warnings-as-errors -module-cache-path "$out/module-cache" \
    -I "$out/include" -I "$out" bindings/apple/Examples/MacCheck/main.swift \
    "$out/libTranslations.a" "$lib" -framework Security -framework CoreFoundation -o "$out/swift-legacy"
"$out/swift-legacy" "$root/../models"

# Optional binary compatibility check. Compile clients using the old headers
# and Swift module, then link those exact object files with the new libraries.
if test -n "$previous"; then
  old="$previous/target/engine-swift"
  clang -std=c11 -O2 -Wall -Wextra -Werror -I "$old/include" -c \
    "$previous/crates/translations-ffi/tests/engine.c" -o "$out/previous-engine.o"
  clang "$out/previous-engine.o" "$lib" -framework Security -framework CoreFoundation \
    -o "$out/previous-engine"
  "$out/previous-engine" "$@"
  # Optimized Swift can read original stored fields directly. In particular,
  # a local error must keep the old, empty repair array.
  swiftc -O -D LEGACY_ENGINE_ABI -swift-version 6 -warnings-as-errors -parse-as-library -emit-object \
    -I "$old/include" -I "$old" -module-cache-path "$out/module-cache" \
    tools/engine/check.swift -o "$out/previous-swift.o"
  swiftc "$out/previous-swift.o" "$out/libTranslations.a" "$lib" \
    -framework Security -framework CoreFoundation -o "$out/previous-swift"
  "$out/previous-swift" "$@"
fi
