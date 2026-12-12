#!/usr/bin/env node
/**
 * Enforce the live Playwright JSON report against the checked E2E policy.
 *
 * Usage:
 *   node scripts/check-e2e-results.mjs <playwright-json> [policy.json]
 *
 * The checker fails when:
 * - the report contains a different number of tests than `expectedTests`;
 * - a test is `unexpected` or `flaky`, or a retry result failed/timed out;
 * - a test is skipped/pending without a matching quarantine entry;
 * - a quarantine entry is expired, malformed, missing owner/expiry/reason,
 *   or unused (the quarantined test did not actually skip);
 * - the JSON report is missing/empty, which also catches a lost
 *   `PLAYWRIGHT_LIVE=1` because the live suite would otherwise skip silently.
 */
import { readFileSync } from 'node:fs'
import path from 'node:path'
import {
  DEFAULT_POLICY_PATH,
  loadPolicy,
  quarantineMatches,
  validatePolicy,
} from './lib/e2e-quarantine.mjs'

const resultsPath = path.resolve(
  process.argv[2] || path.join('frontend', 'test-results', 'live-results.json')
)
const policyPath = process.argv[3] ? path.resolve(process.argv[3]) : DEFAULT_POLICY_PATH

function fail(errors) {
  for (const error of errors) {
    console.error(`e2e results: ${error}`)
  }
  process.exit(1)
}

let policy
try {
  policy = loadPolicy(policyPath)
} catch (error) {
  fail([error.message])
}

const policyErrors = validatePolicy(policy)
if (policyErrors.length > 0) {
  fail(policyErrors)
}

let report
try {
  report = JSON.parse(readFileSync(resultsPath, 'utf8'))
} catch (error) {
  fail([`cannot read ${resultsPath}: ${error.message}`])
}

const errors = []

if (!report || typeof report !== 'object' || Array.isArray(report)) {
  fail([`${resultsPath} must contain a Playwright JSON report object`])
}

if (Array.isArray(report.errors)) {
  report.errors.forEach((error, index) => {
    const message =
      error && typeof error === 'object' && typeof error.message === 'string'
        ? error.message
        : JSON.stringify(error)
    errors.push(`runner error ${index + 1}: ${message}`)
  })
}

/** Flatten nested suites/specs/tests into one comparable list. */
function collectTests(suites, inheritedFile, ancestors, out) {
  if (!Array.isArray(suites)) {
    return
  }

  for (const suite of suites) {
    if (!suite || typeof suite !== 'object') {
      continue
    }

    const file = suite.file || inheritedFile
    const titles = suite.title ? [...ancestors, suite.title] : ancestors

    if (Array.isArray(suite.specs)) {
      for (const spec of suite.specs) {
        if (!spec || typeof spec !== 'object') {
          continue
        }

        const specFile = spec.file || file
        const title = spec.title || ''
        const fullTitle = [...titles, title].filter(Boolean).join(' › ')
        const tests = Array.isArray(spec.tests) && spec.tests.length > 0 ? spec.tests : [{}]

        for (const test of tests) {
          out.push({
            spec: specFile || '<unknown spec>',
            title,
            fullTitle: fullTitle || title,
            status: test.status || 'unknown',
            results: Array.isArray(test.results) ? test.results : [],
          })
        }
      }
    }

    collectTests(suite.suites, file, titles, out)
  }
}

const tests = []
collectTests(report.suites, undefined, [], tests)

if (tests.length === 0) {
  errors.push('no tests were reported; the live suite did not execute (is PLAYWRIGHT_LIVE=1 set?)')
}

if (tests.length !== policy.expectedTests) {
  errors.push(
    `reported ${tests.length} test(s) but policy expects ${policy.expectedTests}; update expectedTests only for intentional suite changes`
  )
}

const SKIP_STATUSES = new Set(['skipped', 'pending'])
const PASS_STATUS = 'expected'

const skipped = []
for (const test of tests) {
  if (SKIP_STATUSES.has(test.status)) {
    skipped.push(test)
    continue
  }

  const failedResult = test.results.find(result =>
    ['failed', 'timedOut', 'interrupted'].includes(result.status)
  )
  if (test.status !== PASS_STATUS || failedResult) {
    const detail =
      test.status === 'unexpected'
        ? 'failed'
        : test.status === 'flaky'
          ? 'was flaky'
          : failedResult
            ? `had a ${failedResult.status} result`
            : `reported unexpected status "${test.status}"`
    errors.push(`${detail}: ${test.spec} :: ${test.fullTitle || test.title}`)
  }
}

const usedEntries = new Set()
for (const test of skipped) {
  const entryIndex = policy.quarantine.findIndex(
    (entry, index) => !usedEntries.has(index) && quarantineMatches(entry, test)
  )
  if (entryIndex === -1) {
    errors.push(
      `skipped without a quarantine entry: ${test.spec} :: ${test.fullTitle || test.title}`
    )
    continue
  }
  usedEntries.add(entryIndex)
}

policy.quarantine.forEach((entry, index) => {
  if (!usedEntries.has(index)) {
    errors.push(
      `quarantine entry ${index + 1} is unused: ${entry.spec} :: ${entry.test} (the test did not skip, so renew or remove the entry)`
    )
  }
})

const executedCount = tests.length - skipped.length
const expectedExecuted = policy.expectedTests - usedEntries.size
if (executedCount !== expectedExecuted) {
  errors.push(
    `executed ${executedCount} test(s) but expected ${expectedExecuted} (${policy.expectedTests} total - ${usedEntries.size} quarantined skip(s))`
  )
}

if (errors.length > 0) {
  fail(errors)
}

console.log(
  `e2e results: OK (${tests.length} tests: ${executedCount} executed, ${skipped.length} quarantined skip(s); expectedTests=${policy.expectedTests}; checked ${resultsPath})`
)
