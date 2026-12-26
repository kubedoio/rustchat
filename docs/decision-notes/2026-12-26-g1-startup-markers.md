# Decision Note: G1 startup timing marker interpretation

**Date:** 2026-12-26
**Tracking:** [#574](https://github.com/kubedoio/rustchat/issues/574)
**Risk tier:** standard — measurement instrumentation

## What changed

Android records the first frame after submission to its render pipeline. iOS
records the timestamp of the last displayed frame. Both emit paired monotonic
nanosecond markers with a per-process launch ID and no user or credential data.

## How to interpret measurements

Report Android and iOS startup p95 separately against the same provisional
1.5-second target. The endpoints have different presentation boundaries, so do
not compare their p95 values directly. These markers measure the current
signed-out G1 prototype screen; they do not measure authenticated or
post-bootstrap startup and do not satisfy #574's real-device, backend,
transport, or full budget gates.
