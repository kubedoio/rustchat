# Mattermost Mobile Compatibility Tests

This directory contains contract tests and trace-based replay tools for verifying 
RustChat's compatibility with the Mattermost Mobile client.

## Structure

```
compat/
├── traces/          # mitmproxy captures from real mobile sessions
├── contracts/       # JSON schemas for expected response shapes
└── tests/           # Integration test implementations
```

## Running Tests

### Contract Tests (Rust)
```bash
cargo test --lib compat::
```

### Capability manifest
```bash
# Schema, route inventory, stub scan and version checks
python3 tools/mm-compat/validate_capabilities.py --check

# Named contract-test existence plus docs/manifest sync
python3 tools/mm-compat/check_contract_tests.py

# Tooling unit tests (stdlib only)
python3 -m unittest discover -s tools/mm-compat/tests
```

The manifest at `backend/compat/capabilities.json` is embedded in the backend
and is the single source of truth for advertised capabilities. CI enforces
that every `contract_test` names a real Rust test and that the compatibility
docs match the manifest; see the
[capability-manifest contract](../../docs/plans/production-safe-2026-12/contracts/capability-manifest.md).

### Trace Replay
```bash
python3 replay_traces.py \
  --trace traces/mobile_session.mitm \
  --target http://localhost:8080 \
  --output diff_report.json
```

## Capturing Traces

```bash
# Start mitmproxy as reverse proxy
mitmproxy --mode reverse:http://rustchat:8080 \
          -w traces/session.mitm \
          --set flow_detail=3

# Point mobile to mitmproxy address
```

## Schema Validation

JSON schemas in `contracts/` define expected response shapes.
See `contracts/user.schema.json` for examples.
