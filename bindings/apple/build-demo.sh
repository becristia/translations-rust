#!/bin/sh
# Build the standalone macOS ARM64 Offline Translate.app demo bundle from the staged Apple SDK.
set -eu
cd "$(dirname "$0")/../.."
root=$PWD
pkg_dir="$root/target/apple/Translations"
if [ ! -d "$pkg_dir/CTranslations.xcframework" ]; then
  sh bindings/apple/build.sh
fi

out_dir="$root/target/apple"
stage=$(mktemp -d "$out_dir/.mac-demo.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT

mkdir -p "$stage/pkg/Sources"
cp bindings/apple/Examples/iOS/TranslationDemo.swift "$stage/pkg/Sources/TranslationDemo.swift"
cat > "$stage/pkg/Package.swift" << EOF
// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "OfflineTranslateMac",
    platforms: [.macOS(.v14)],
    dependencies: [
        .package(path: "$pkg_dir")
    ],
    targets: [
        .executableTarget(
            name: "OfflineTranslateMac",
            dependencies: [
                .product(name: "Translations", package: "Translations")
            ],
            path: "Sources",
            linkerSettings: [.linkedLibrary("z")]
        )
    ]
)
EOF

swift build --package-path "$stage/pkg" -c release --product OfflineTranslateMac
bin="$stage/pkg/.build/release/OfflineTranslateMac"

app="$stage/Offline Translate.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/OfflineTranslateMac"
cp "$pkg_dir/Examples/iOS/Resources/mobile.bin" "$app/Contents/Resources/mobile.bin"
cp "$pkg_dir/Examples/iOS/Resources/downloads.json" "$app/Contents/Resources/downloads.json"
cp LICENSE THIRD_PARTY_NOTICES.md "$app/Contents/Resources/"
cat > "$app/Contents/Info.plist" << 'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleExecutable</key><string>OfflineTranslateMac</string>
  <key>CFBundleIdentifier</key><string>org.translationsrust.OfflineTranslate</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>Offline Translate</string>
  <key>CFBundleDisplayName</key><string>Offline Translate</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF

codesign --force --deep --sign - "$app"
rm -f "$out_dir/OfflineTranslate-macOS.zip"
ditto -c -k --keepParent "$app" "$out_dir/OfflineTranslate-macOS.zip"
shasum -a 256 "$out_dir/OfflineTranslate-macOS.zip"
