# Decision Note: #577 iOS app entry root wiring

**Date:** 2026-12-30
**Tracking:** [#577](https://github.com/kubedoio/rustchat/issues/577)
**Risk tier:** elevated

## What was decided

ContentView now hosts LiteRootView with a single @StateObject LiteAppModel, restores persisted credentials on first task, forwards scenePhase changes to the foreground WebSocket bridge, and keeps FirstInteractiveFrameMarker attached to the root background. LiteStartupLog, RustChatLiteApp cold-start emission, and the frame marker view itself are unchanged byte-for-byte.

## Why

Owning one StateObject at the app entry preserves session and channel state across screen switches and drives background socket pause on scene lifecycle transitions. Retaining the G1 marker implementation keeps LITE_COLD_START_BEGIN and LITE_FIRST_INTERACTIVE contract tests and measurement tooling working unchanged.
