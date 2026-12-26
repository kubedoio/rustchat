# Decision Note: G1c iOS SwiftUI shell and CI prototype

**Date:** 2026-12-25
**PR:** #670
**Risk tier:** architectural

## What was decided

Add a minimal SwiftUI shell under `mobile/ios` that calls the existing UniFFI `normalize_id` function. Build Rust static libraries for iOS device and Apple Silicon Simulator, package them with generated UniFFI headers as an XCFramework, then build the simulator app and unsigned device Release configuration in macOS CI.

## Why

G1a established the Rust core and FFI contract, and G1b proved the Android packaging path. This slice checks the matching Swift and Apple framework integration without adding transport, authentication, or credential storage. Unsigned builds do not qualify physical-device installation or satisfy #574's device and budget criteria.

## Scope and removal condition

This remains a disposable G1 feasibility shell under accepted ADR-011. It ends at G1 exit and does not start #575 production work; network transport, authenticated backend smoke, signing, device measurements, and product release remain separately gated steps.

**Follow-up:** The G1 iOS CI job now runs XCTest calls through the generated Swift/UniFFI binding on an iPhone Simulator. This validates FFI runtime loading only; physical-device installation, backend transport, signing, and #574 budget evidence remain open.
