#!/bin/zsh
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
ENGINE="$ROOT/engine"
TARGET="aarch64-apple-ios-sim"
LIB="$ENGINE/target/$TARGET/release"

cd "$ENGINE"
cargo build --release --target "$TARGET"

cd "$ROOT/CHIFIPlayer"
xcodegen generate
xcodebuild \
  -project CHIFIPlayer.xcodeproj \
  -scheme CHIFIPlayer \
  -configuration Debug \
  -sdk iphonesimulator \
  -destination "platform=iOS Simulator,name=iPhone 27.2" \
  -derivedDataPath "$ROOT/build" \
  CHIFI_ENGINE_LIB="$LIB" \
  CODE_SIGNING_ALLOWED=NO \
  build
