#!/usr/bin/env bash
set -euo pipefail

# Static guard against silent ignored Rust tests.
#
# Usage:
#   scripts/check-ignored-tests.sh [repo-root]
#
# Scans backend/src/**/*.rs and backend/tests/**/*.rs for `#[ignore]`
# attributes. Every ignored test must be listed in the allowlist below as
# `path|test_name|reason`. The check fails when:
#   * an ignored test is not allowlisted;
#   * an allowlist entry has no matching ignored test (stale entry);
#   * an allowlist entry has an empty reason.
#
# The allowlist can be replaced for self-tests by setting
# IGNORED_TESTS_ALLOWLIST_FILE to a file in the same `path|test_name|reason`
# format. Comments (`#`) and blank lines are ignored in that file.
#
# Only Rust source is scanned, so the literal text `#[ignore]` in comments,
# markdown or documentation is not counted. Comments and string/char literals
# inside Rust files are stripped before attributes are matched.

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
ROOT="${1:-$(cd -- "${SCRIPT_DIR}/.." && pwd)}"

if [[ ! -d "${ROOT}" ]]; then
  printf 'FAIL: repository root does not exist: %s\n' "${ROOT}" >&2
  exit 1
fi
ROOT="$(cd -- "${ROOT}" && pwd)"

status=0

pass() { printf 'ok: %s\n' "$*"; }

fail() {
  printf 'FAIL: %s\n' "$*" >&2
  status=1
}

trim() {
  local s="$1"
  s="${s#"${s%%[![:space:]]*}"}"
  s="${s%"${s##*[![:space:]]}"}"
  printf '%s' "${s}"
}

# The intentional ignored tests. Keep this list sorted by file/name.
# Format: <repo-relative file>|<test function>|<non-empty reason>
DEFAULT_ALLOWLIST="$(
  cat <<'EOF'
backend/tests/test_api_key_auth.rs|test_api_key_auth_performance_with_entities|Performance benchmark: creates 100 entities; run manually from backend/ with `cargo test --test test_api_key_auth test_api_key_auth_performance_with_entities -- --ignored`
EOF
)"

if [[ -n "${IGNORED_TESTS_ALLOWLIST_FILE:-}" ]]; then
  if [[ ! -f "${IGNORED_TESTS_ALLOWLIST_FILE}" ]]; then
    printf 'FAIL: allowlist file does not exist: %s\n' "${IGNORED_TESTS_ALLOWLIST_FILE}" >&2
    exit 1
  fi
  ALLOWLIST="$(cat -- "${IGNORED_TESTS_ALLOWLIST_FILE}")"
else
  ALLOWLIST="${DEFAULT_ALLOWLIST}"
fi

# Emit the function name of every `#[ignore]` attribute in one Rust file.
# Comments are stripped first and line numbers are preserved, so the
# look-ahead below finds the `fn` immediately following the attribute.
ignored_tests_in_file() {
  awk '
    BEGIN {
      SQ = sprintf("%c", 39)
      DQ = sprintf("%c", 34)
      in_block = 0
    }

    function trim(s) {
      sub(/^[[:space:]]+/, "", s)
      sub(/[[:space:]]+$/, "", s)
      return s
    }

    # Remove // and /* */ comments while respecting string and char literals.
    function strip_comments(line,   i, n, c, nxt, out, in_s, in_d) {
      out = ""
      in_s = 0
      in_d = 0
      n = length(line)
      for (i = 1; i <= n; i++) {
        c = substr(line, i, 1)
        nxt = (i < n) ? substr(line, i + 1, 1) : ""
        if (in_block) {
          if (c == "*" && nxt == "/") { in_block = 0; i++ }
          continue
        }
        if (in_s) {
          out = out c
          if (c == "\\") { out = out nxt; i++; continue }
          if (c == SQ) in_s = 0
          continue
        }
        if (in_d) {
          out = out c
          if (c == "\\") { out = out nxt; i++; continue }
          if (c == DQ) in_d = 0
          continue
        }
        if (c == "/" && nxt == "/") break
        if (c == "/" && nxt == "*") { in_block = 1; i++; continue }
        if (c == DQ) { in_d = 1; out = out c; continue }
        if (c == SQ) { in_s = 1; out = out c; continue }
        out = out c
      }
      return out
    }

    function fn_name(s,   x) {
      if (match(s, /(^|[^[:alnum:]_])fn[[:space:]]+[[:alnum:]_]+/)) {
        x = substr(s, RSTART, RLENGTH)
        sub(/^.*fn[[:space:]]+/, "", x)
        return x
      }
      return ""
    }

    { code[NR] = strip_comments($0) }

    END {
      for (i = 1; i <= NR; i++) {
        t = trim(code[i])
        if (t !~ /^#\[ignore(\]|[[:space:]]*=)/) continue

        bracket = index(t, "]")
        rest = (bracket > 0) ? substr(t, bracket + 1) : ""
        name = fn_name(rest)

        if (name == "") {
          for (j = i + 1; j <= NR && j <= i + 12; j++) {
            u = trim(code[j])
            if (u == "") continue
            name = fn_name(u)
            if (name != "") break
          }
        }

        print (name == "" ? "<unresolved>" : name)
      }
    }
  ' "$1"
}

declare -A discovered=()
discovered_count=0

for dir in backend/src backend/tests; do
  [[ -d "${ROOT}/${dir}" ]] || continue
  while IFS= read -r -d '' file; do
    rel="${file#"${ROOT}/"}"
    while IFS= read -r name; do
      [[ -n "${name}" ]] || continue
      key="${rel}"$'\t'"${name}"
      if [[ -z "${discovered[$key]+x}" ]]; then
        discovered["${key}"]=1
        discovered_count=$((discovered_count + 1))
      fi
    done < <(ignored_tests_in_file "${file}")
  done < <(find "${ROOT}/${dir}" -type f -name '*.rs' -print0 | sort -z)
done

declare -A allowed=()
allow_count=0

while IFS= read -r raw_line || [[ -n "${raw_line}" ]]; do
  line="${raw_line%$'\r'}"
  line="$(trim "${line}")"
  [[ -z "${line}" ]] && continue
  [[ "${line}" == \#* ]] && continue

  IFS='|' read -r afile aname area <<<"${line}"
  afile="$(trim "${afile}")"
  aname="$(trim "${aname}")"
  area="$(trim "${area}")"
  afile="${afile#./}"

  if [[ -z "${afile}" || -z "${aname}" ]]; then
    fail "malformed allowlist entry (expected file|test|reason): ${line}"
    continue
  fi

  key="${afile}"$'\t'"${aname}"
  if [[ -n "${allowed[$key]+x}" ]]; then
    fail "duplicate allowlist entry: ${afile}::${aname}"
    continue
  fi

  allowed["${key}"]="${area}"
  allow_count=$((allow_count + 1))

  if [[ -z "${area}" ]]; then
    fail "allowlist entry has an empty reason: ${afile}::${aname}"
  fi
done <<<"${ALLOWLIST}"

unlisted=0
for key in "${!discovered[@]}"; do
  if [[ -z "${allowed[$key]+x}" ]]; then
    rel="${key%%$'\t'*}"
    name="${key#*$'\t'}"
    unlisted=$((unlisted + 1))
    if [[ "${name}" == "<unresolved>" ]]; then
      fail "ignored attribute at ${rel} has no resolvable test name and is not allowlisted"
    else
      fail "ignored test is not allowlisted: ${rel}::${name}"
    fi
  fi
done

if ((unlisted == 0)); then
  if ((discovered_count == 0)); then
    pass "no ignored tests in backend/src or backend/tests"
  else
    pass "all ${discovered_count} ignored test(s) are allowlisted"
  fi
fi

for key in "${!allowed[@]}"; do
  if [[ -z "${discovered[$key]+x}" ]]; then
    rel="${key%%$'\t'*}"
    name="${key#*$'\t'}"
    fail "stale allowlist entry (no matching ignored test): ${rel}::${name}"
  fi
done

if ((status == 0)); then
  pass "ignored-test allowlist is consistent (${allow_count} allowlist entry/entries)"
  exit 0
fi

exit 1
