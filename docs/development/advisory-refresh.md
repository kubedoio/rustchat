# Advisory database refreshes

PR and push CI must stay green on code that has not changed. RustSec advisories
are published (and crate releases yanked) at any time, so a live-fetching
`cargo audit` / `cargo deny` gate turns red on every open PR without a commit.
That happened twice in 24 hours:

- a yanked `nostr` release, and
- **RUSTSEC-2026-0620** (curve25519-dalek AVX-512).

Because `main` is branch-protected with strict status checks, a red advisory job
blocks every PR. The fix is twofold:

1. **Pin** the advisory database for PR/push CI to a commit recorded in the
   repository (`.github/advisory-db.lock`), so the required gate only reflects
   code changes.
2. **Report** drift on a schedule against the **live** database
   (`.github/workflows/advisory-refresh.yml`) in a single tracking issue, so the
   pin is refreshed deliberately rather than by an unrelated red check.

## How the pin works

`scripts/ci/pin-advisory-db.sh`:

1. Reads the 40-hex SHA from `.github/advisory-db.lock` (default lock path).
2. Creates a throwaway repository at `$RUNNER_TEMP/rustsec-advisory-db`
   (`mktemp -d` outside CI), fetches *only* that commit from
   `https://github.com/rustsec/advisory-db`, checks it out on branch `main`, and
   asserts that `git rev-parse HEAD` matches the lock. Any RustSec `insteadOf`
   rules left by an earlier run are removed first, so a stale destination cannot
   redirect the fetch.
3. Registers two global git rewrite rules, because cargo's tools hard-code the
   URL and git `insteadOf` matching is case-sensitive:

   ```text
   url.file://<dest>.insteadOf = https://github.com/RustSec/advisory-db
   url.file://<dest>.insteadOf = https://github.com/rustsec/advisory-db
   ```

4. Prints the resolved database directory.

`cargo audit` is then run as `cargo audit --db <dest> --no-fetch`. `cargo deny
check` is left untouched: cargo-deny always shells out to `git`, so the rewrite
makes it clone/fetch from the local path instead of GitHub.

The script intentionally writes to the runner's global `~/.gitconfig`
(`git config --global`); in CI that state is scoped to the ephemeral runner. The
local workflow below shows how to remove the rules again.

Verified with the network namespace removed (`unshare -n`): after materialising
the pin, both `cargo audit --db <dest> --no-fetch` and `cargo deny check` pass
in `backend/` and `push-proxy/` for the locked commit.

## Day-to-day: what runs where

| Workflow | Database | Behaviour on drift |
|---|---|---|
| `security.yml` (`cargo-audit-*`, `cargo-deny-*`) | pinned (`.github/advisory-db.lock`) | fails only when the code changes |
| `advisory-refresh.yml` (daily 05:17 UTC + manual) | live | files/updates one tracking issue, closes it when clean, exits 0 |

The refresh job keeps at most one open issue carrying the HTML marker
`<!-- advisory-refresh -->`; later runs edit that issue in place instead of
opening duplicates, and the first clean run comments on it and closes it with
`--reason completed`, so an open issue means drift is still present. The full
report is also written to the job's step summary.

## When the scheduled issue appears

1. Read the report: it names the workspace(s) that failed, the advisory IDs,
   crates/versions, and the trimmed `cargo audit` / `cargo deny check` output.
2. Reproduce against the live database:

   ```bash
   bash scripts/ci/advisory-refresh-report.sh   # 0 clean, 1 drift
   ```

3. **Preferred:** upgrade or replace the affected crate so no advisory applies.
   Land that as a normal PR.
   - `cargo update -p <crate>` in the affected workspace, then
     `cargo test --lib` in `backend/`, and `cargo test` in `push-proxy/` if it
     changed there.
4. **Otherwise:** if the advisory does not apply (unused feature, unreachable
   code path, no fixed release), document a justified ignore. The ignore lists
   are the four config files:

   - `deny.toml`
   - `push-proxy/deny.toml`
   - `backend/.cargo/audit.toml`
   - `push-proxy/.cargo/audit.toml`

   Follow the existing comment style: advisory ID, why it does not apply, the
   tracking URL, and the condition that lets the ignore be removed.
5. Bump the pin (see below) and verify that the pinned gate passes offline.
6. The next scheduled run that is clean closes this issue automatically: it
   comments that the pinned and live databases agree, then closes with
   `--reason completed`. Close it by hand only as a fallback (e.g. the next
   scheduled run is hours away, or the issue predates the auto-close).

**Do not** bump the pin just to make the nightly report go quiet: that only
moves the red check to whichever PR happens to run `security.yml` next.

## Refreshing the pin

```bash
# 1. Current upstream tip (no local checkout needed)
git ls-remote https://github.com/rustsec/advisory-db HEAD

# Equivalent, if cargo-audit has already cloned the database:
git -C ~/.cargo/advisory-db fetch && git -C ~/.cargo/advisory-db rev-parse HEAD
```

Then:

```bash
# 2. Write the new SHA (exactly one line, no comments)
printf '%s\n' '<new-sha>' > .github/advisory-db.lock

# 3. Verify the pin end-to-end against the pinned database
dest="$(bash scripts/ci/pin-advisory-db.sh)"
(cd backend && cargo audit --db "$dest" --no-fetch)
(cd backend && cargo deny check)
(cd push-proxy && cargo audit --db "$dest" --no-fetch)
(cd push-proxy && cargo deny check)
```

For a hard proof that no network is involved:

```bash
unshare -n bash -c '(cd backend && cargo deny check)'
```

4. Commit the lock file and open a PR, e.g.
   `ci(security): refresh RustSec advisory pin to <short-sha>`. Mention which
   advisories the refresh resolves or introduces and link the tracking issue.

## Running the pinned checks locally

```bash
# From any cwd; the script resolves the repo root itself.
dest="$(bash scripts/ci/pin-advisory-db.sh)"
echo "pinned DB: $dest"

(cd backend && cargo audit --db "$dest" --no-fetch && cargo deny check)
(cd push-proxy && cargo audit --db "$dest" --no-fetch && cargo deny check)

# Clean up the global git rewrites afterwards. Both rules live under the same
# key, so --unset-all removes the pair.
git config --global --unset-all "url.file://$dest.insteadOf"
git config --global --list | grep -i 'advisory-db' || echo "no advisory rewrites left"
```

If you forget the cleanup step, cargo keeps resolving the advisory URL to that
stale local checkout instead of GitHub. Run the `--unset-all` line above, or
remove the block from `~/.gitconfig` by hand.

## Notes and known limits

- `cargo deny` caches its clone under `~/.cargo/advisory-dbs/advisory-db-<hash>`;
  the hash is derived from the configured URL, so a stale cache can survive a
  pin bump. `cargo deny check` re-fetches from the rewritten URL and picks up the
  new commit; delete the directory only if you suspect a corrupted cache.
- `cargo audit`'s own default remote is `https://github.com/RustSec/advisory-db.git`
  (with a `.git` suffix) and the prefix rewrite would map that to a non-existent
  `<dest>.git`, so always invoke it as
  `cargo audit --db <dest> --no-fetch`; that is exactly what `security.yml` does.
  `cargo deny` uses the suffix-free URL and needs no extra flags.
- The pin trades freshness for determinism at PR time. An advisory that is
  *already* in the pinned database still fails the gate, but one published
  **after** `.github/advisory-db.lock` was set is invisible to PR CI: a
  dependency added in a PR can carry it and pass. The scheduled live check files
  the tracking issue within 24 hours. Keep the pin recent — bump it whenever the
  live report is clean (monthly is a reasonable default) — to keep that window
  small.
- Bumping the pin is only safe once the live report is clean, because the pinned
  gate is what every open PR runs. Bump the pin *after* the fix or justified
  ignore lands, not before.
- The scheduled job depends on the `security` label only if it exists; when the
  label is missing the issue is filed unlabeled. The marker in the body is the
  source of truth for "is this our tracking issue".
