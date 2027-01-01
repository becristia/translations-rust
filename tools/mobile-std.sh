#!/bin/sh
# Install verified rust-std slices under target/ without changing rustup state.
set -eu
root=$(rustc --print sysroot)
manifest=$root/lib/rustlib/multirust-channel-manifest.toml
dest="$PWD/target/mobile-sysroot"
mkdir -p "$dest/lib/rustlib"
for target in aarch64-apple-ios aarch64-apple-ios-sim aarch64-linux-android; do
  test ! -f "$dest/.$target" || continue
  field() {
    awk -F '"' -v header="[pkg.rust-std.target.$target]" -v name="$1" '
      $0 == header {found=1}
      found && $1 == name " = " {print $2; exit}
    ' "$manifest"
  }
  url=$(field xz_url)
  hash=$(field xz_hash)
  archive="$dest/${url##*/}"
  curl -fsSL --retry 2 "$url" -o "$archive"
  echo "$hash  $archive" | shasum -a 256 -c -
  tar -xf "$archive" -C "$dest" --strip-components 2 "rust-std-$(rustc --version | cut -d' ' -f2)-$target/rust-std-$target/lib/rustlib/$target"
  touch "$dest/.$target"
done
