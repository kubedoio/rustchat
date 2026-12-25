# Decision Note: G1b Android shell and CI prototype

**Date:** 2026-12-25
**PR:** #669
**Risk tier:** architectural

## What was decided

Add a minimal Android Compose shell under `mobile/android` that invokes the existing UniFFI `normalize_id` function. Build the Rust `cdylib` for `arm64-v8a` and `x86_64`, generate Kotlin bindings at build time, and package them with JNA. Add Linux CI for Rust checks, an emulator FFI smoke test, and release APK/AAB builds; do not add backend networking, authentication, or credential storage.

## Why

G1a established the Rust core and FFI contract but did not prove Android packaging or runtime loading. A hosted Linux workflow supplies pinned JDK, SDK, NDK, and Gradle tools absent from the current host, while an x86_64 emulator checks that the generated JNA binding reaches the Rust library. Emulator success is build evidence only and does not qualify a physical device or satisfy #574's device and budget criteria.

## Scope and removal condition

This remains a disposable G1 feasibility shell under accepted ADR-011. It ends at G1 exit and does not start #575 production work; network transport, authenticated backend smoke, iOS, and device measurements remain later, separately gated steps.
