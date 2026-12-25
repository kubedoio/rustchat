#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IOS_DIR="$ROOT/ios"
BUILD_DIR="$IOS_DIR/build"
GENERATED_DIR="$BUILD_DIR/generated"
FRAMEWORK_DIR="$BUILD_DIR/RustChatLiteFFI.xcframework"
HEADERS_DIR="$BUILD_DIR/ffi-headers"

rm -rf "$GENERATED_DIR" "$FRAMEWORK_DIR" "$HEADERS_DIR"
mkdir -p "$GENERATED_DIR" "$HEADERS_DIR"

"$ROOT/scripts/generate-bindings.sh" "$GENERATED_DIR"
cargo build --locked --release --target aarch64-apple-ios -p rustchat-lite-ffi
cargo build --locked --release --target aarch64-apple-ios-sim -p rustchat-lite-ffi
cargo build --locked --release --target x86_64-apple-ios -p rustchat-lite-ffi

cp "$GENERATED_DIR/rustchat_lite_ffiFFI.h" "$HEADERS_DIR/"
cp "$GENERATED_DIR/rustchat_lite_ffiFFI.modulemap" "$HEADERS_DIR/module.modulemap"
SIMULATOR_LIBRARY="$BUILD_DIR/librustchat_lite_ffi-ios-simulator.a"
lipo -create \
  "$ROOT/target/aarch64-apple-ios-sim/release/librustchat_lite_ffi.a" \
  "$ROOT/target/x86_64-apple-ios/release/librustchat_lite_ffi.a" \
  -output "$SIMULATOR_LIBRARY"
xcodebuild -create-xcframework \
  -library "$ROOT/target/aarch64-apple-ios/release/librustchat_lite_ffi.a" \
  -headers "$HEADERS_DIR" \
  -library "$SIMULATOR_LIBRARY" \
  -headers "$HEADERS_DIR" \
  -output "$FRAMEWORK_DIR"
