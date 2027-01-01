#!/bin/sh
# Exercise the distributed package. No app installation or signing.
set -eu
cd "$(dirname "$0")/../.."
out="$PWD/target/apple"
pkg="$out/Translations"
swift run --package-path "$pkg" --scratch-path "$out/swift-build" \
    -c release MacCheck "$PWD/references/models"
for sdk in iphoneos iphonesimulator; do
    destination="generic/platform=iOS"
    if [ "$sdk" = iphonesimulator ]; then destination="$destination Simulator"; fi
    xcodebuild -quiet -destination "$destination" -project "$pkg/Examples/iOS/TranslationDemo.xcodeproj" \
        -scheme TranslationDemo -configuration Release -sdk "$sdk" \
        -derivedDataPath "$out/DerivedData" ARCHS=arm64 ONLY_ACTIVE_ARCH=YES \
        CODE_SIGNING_ALLOWED=NO CODE_SIGNING_REQUIRED=NO build
    binary="$out/DerivedData/Build/Products/Release-$sdk/TranslationDemo.app/TranslationDemo"
    test "$(plutil -extract UIFileSharingEnabled raw -o - "$(dirname "$binary")/Info.plist")" = true
    file "$binary"
    xcrun vtool -show-build "$binary"
done
