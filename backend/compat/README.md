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

Run these from the repository root.

### Contract Tests (Rust)
```bash
cargo test --manifest-path backend/Cargo.toml --test contract_validation
```

### Contract schemas
```bash
# Validate contracts/*.schema.json against reviewed required fields and
# representative payloads (stdlib only)
python3 tools/mm-compat/check_contract_schemas.py
```

The checker supports only this JSON Schema subset:

`$schema`, `$id`, `$comment`, `$ref`, `title`, `description`, `default`,
`examples`, `deprecated`, `readOnly`, `writeOnly`, `type`, `properties`,
`required`, `items`, `enum`, `minLength`, `format` (only `email`),
`definitions`, `$defs`, `allOf`, `anyOf`, and `oneOf`.

Unsupported constraint keywords — such as `pattern`, numeric bounds,
`additionalProperties`, `not`, `if`/`then`/`else`, or other `format` values —
fail closed with a bounded `unsupported JSON Schema keyword` error. The checker
does not ignore unknown keywords. It also always compares the reviewed
`required` set, so a missing or empty `required` list fails even when the
representative payload omits the same fields.

### Capability manifest
```bash
# Schema, route inventory, stub scan and version checks
python3 tools/mm-compat/validate_capabilities.py --check

# Fast pre-check: named contract-test functions plus docs/manifest sync
python3 tools/mm-compat/check_contract_tests.py

# Authoritative: the tests are actually built by Cargo (Integration Tests)
(cd backend && cargo test --all-targets -- --list > /tmp/cargo-test-list.txt)
python3 tools/mm-compat/check_contract_tests.py --cargo-test-list /tmp/cargo-test-list.txt

# Route-inventory/OpenAPI drift after generating output/endpoints_baseline.json
python3 tools/mm-compat/check_route_drift.py

# Tooling unit tests (stdlib only)
python3 -m unittest discover -s tools/mm-compat/tests
```

The manifest at `backend/compat/capabilities.json` is embedded in the backend
and is the single source of truth for advertised capabilities. CI enforces
that every `contract_test` names a real Rust test and that the compatibility
docs match the manifest; see the
[capability-manifest contract](../../docs/plans/production-safe-2026-12/contracts/capability-manifest.md).

The default source scan rejects `#[test]` functions carrying `#[ignore]`, but
it cannot see a test that is cfg-disabled or lives in a target Cargo does not
build. The `--cargo-test-list` mode checks `cargo test -- --list` output (list
mode only, tests are not executed) and is the authoritative "built by Cargo"
gate.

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
`tools/mm-compat/check_contract_schemas.py` maps each schema to its contract
test and a representative payload, and fails on a malformed schema, a dropped
required field, or an unreferenced schema.
See `contracts/user.schema.json` for examples.
