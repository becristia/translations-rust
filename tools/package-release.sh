#!/bin/sh
# Assemble 3 integratable mobile SDK packages + 3 demo packages + SHA-256 checksums.
set -eu
cd "$(dirname "$0")/.."

VERSION=${1:-v0.1.0}
OUT="$PWD/target/release-bundle/$VERSION"
rm -rf "$OUT"
mkdir -p "$OUT"

echo "==> [1/6] Building Apple SDK (XCFramework + Swift Package)..."
CARGO_NET_OFFLINE=true sh bindings/apple/build.sh
cp target/apple/Translations.zip "$OUT/translations-apple-$VERSION.zip"

echo "==> [2/6] Building Apple macOS Demo (Offline Translate.app)..."
sh bindings/apple/build-demo.sh
cp target/apple/OfflineTranslate-macOS.zip "$OUT/translations-apple-demo-$VERSION.zip"

echo "==> [3/6 & 4/6] Building Android SDK (16 KiB AAR) + Android Demo APK + Host JNI check..."
python3 bindings/android/build.py --host-test
cp target/android/translations.aar "$OUT/translations-android-$VERSION.aar"
cp target/android/sample-unsigned.apk "$OUT/translations-android-demo-$VERSION-unsigned.apk"

echo "==> [5/6 & 6/6] Building HarmonyOS SDK (HAR) + Standalone HarmonyOS Demo Project..."
DEMO_STAGE="$PWD/target/harmony/translations-harmony-demo"
python3 bindings/harmony/build.py --stage-demo "$DEMO_STAGE"
COPYFILE_DISABLE=1 tar -C target/harmony -czf "$OUT/translations-harmony-har-$VERSION.tar.gz" translations-har
COPYFILE_DISABLE=1 tar -C target/harmony -czf "$OUT/translations-harmony-demo-$VERSION.tar.gz" translations-harmony-demo

(
  cd "$OUT"
  shasum -a 256 \
    "translations-apple-$VERSION.zip" \
    "translations-android-$VERSION.aar" \
    "translations-harmony-har-$VERSION.tar.gz" \
    "translations-apple-demo-$VERSION.zip" \
    "translations-android-demo-$VERSION-unsigned.apk" \
    "translations-harmony-demo-$VERSION.tar.gz" > SHA256SUMS.txt
)

echo "==> Release bundle ready (3 SDKs + 3 Demos) at: target/release-bundle/$VERSION"
cat "$OUT/SHA256SUMS.txt"
