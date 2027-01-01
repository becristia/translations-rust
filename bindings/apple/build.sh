#!/bin/sh
# Build a local Swift package. Rust targets can be supplied by tools/mobile-std.sh.
set -eu
cd "$(dirname "$0")/../.."
root=$PWD
src="$root/bindings/apple"
dest="$root/target/apple"
mkdir -p "$dest"
stage=$(mktemp -d "$dest/.stage.XXXXXXXX")
trap 'rm -R "$stage"' EXIT
package="$stage/Translations"
mkdir -p "$stage/include" "$package"
cp crates/translations-ffi/include/translations.h crates/translations-ffi/include/translations_engine.h "$src/module.modulemap" "$stage/include/"
cp "$src/Package.swift" LICENSE THIRD_PARTY_NOTICES.md "$package/"
if [ -f "$src/README.md" ]; then cp "$src/README.md" "$package/"; fi
cp -R "$src/Sources" "$src/Examples" "$package/"
python3 tools/engine/catalog.py "$package/Examples/iOS/Resources/mobile.bin" \
  --profile test-mobile \
  --downloads-json "$package/Examples/iOS/Resources/downloads.json" --overwrite >/dev/null

export MACOSX_DEPLOYMENT_TARGET=13.0 IPHONEOS_DEPLOYMENT_TARGET=16.0
exports="$stage/exports.txt"
set -- -create-xcframework
for target in aarch64-apple-darwin aarch64-apple-ios aarch64-apple-ios-sim; do
  if [ "$target" = "$(rustc -vV | sed -n 's/^host: //p')" ]; then
    cargo build --locked --release -p translations-ffi
    lib=target/release
    nm -gUj "$lib/libtranslations_ffi.dylib" | grep '^_tr_' | sort -u > "$exports"
    if [ "$(wc -l < "$exports")" -lt 30 ]; then
      echo "unexpected export count in $exports" >&2
      exit 1
    fi
  else
    flags=${RUSTFLAGS:-}
    if [ -d "target/mobile-sysroot/lib/rustlib/$target" ]; then
      flags="$flags --sysroot $root/target/mobile-sysroot"
    fi
    RUSTFLAGS="$flags" cargo build --locked --release -p translations-ffi --target "$target"
    lib="target/$target/release"
  fi
  case "$target" in
    aarch64-apple-darwin) plat=macos; minver="$MACOSX_DEPLOYMENT_TARGET" ;;
    aarch64-apple-ios) plat=ios; minver="$IPHONEOS_DEPLOYMENT_TARGET" ;;
    aarch64-apple-ios-sim) plat=ios-simulator; minver="$IPHONEOS_DEPLOYMENT_TARGET" ;;
  esac
  mkdir "$stage/$target"
  # Collapse into a single relocatable object exporting only the _tr_* C ABI,
  # dropping unused Rust stdlib object members, bitcode, and local symbols.
  u_flags=$(awk '{printf " -u %s", $1}' "$exports")
  # shellcheck disable=SC2086
  xcrun ld -r -arch arm64 -platform_version "$plat" "$minver" "$minver" \
    -exported_symbols_list "$exports" $u_flags \
    "$lib/libtranslations_ffi.a" -o "$stage/$target/merged.o"
  xcrun strip -S -x "$stage/$target/merged.o"
  xcrun libtool -static -o "$stage/$target/libCTranslations.a" "$stage/$target/merged.o"
  rm -f "$stage/$target/merged.o"
  set -- "$@" -library "$stage/$target/libCTranslations.a" -headers "$stage/include"
done
xcodebuild "$@" -output "$package/CTranslations.xcframework"
plutil -p "$package/CTranslations.xcframework/Info.plist"
for lib in "$package"/CTranslations.xcframework/*/*.a; do
  xcrun lipo -verify_arch arm64 "$lib"
done
ditto "$package" "$dest/Translations"
ditto -c -k --keepParent "$package" "$dest/Translations.zip"
shasum -a 256 "$dest/Translations.zip"
