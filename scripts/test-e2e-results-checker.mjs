#!/usr/bin/env node
/**
 * Self-test for `scripts/check-e2e-results.mjs` and quarantine matching.
 *
 * Usage:
 *   node scripts/test-e2e-results-checker.mjs [playwright-report.json]
 *
 * With no argument it builds a small Playwright-shaped report. With a real
 * report it uses the report's actual suite nesting. In both cases it marks one
 * described test as skipped, then verifies that a quarantine entry using the
 * documented `describe › test` form matches and is not reported unused, while
 * a near miss still fails. Bare titles and file-prefixed full titles remain
 * supported for backwards compatibility.
 */
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { collectReportTests, isFileSuite, normalizeSpecPath } from './lib/e2e-report.mjs'

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const CHECKER = path.join(ROOT, 'scripts', 'check-e2e-results.mjs')
const suppliedReport = process.argv[2] ? path.resolve(process.argv[2]) : undefined
const reportSource = suppliedReport || '<synthetic>'

function makeFixture() {
  return {
    errors: [],
    stats: { expected: 2, skipped: 0, unexpected: 0, flaky: 0 },
    suites: [
      {
        title: 'example.spec.ts',
        file: 'example.spec.ts',
        specs: [],
        suites: [
          {
            title: 'Example describe',
            file: 'example.spec.ts',
            specs: [
              {
                title: 'example test one',
                file: 'example.spec.ts',
                tests: [{ status: 'expected', results: [{ status: 'passed' }] }],
              },
              {
                title: 'example test two',
                file: 'example.spec.ts',
                tests: [{ status: 'expected', results: [{ status: 'passed' }] }],
              },
            ],
            suites: [],
          },
        ],
      },
    ],
  }
}

function markFirstDescribedTestSkipped(suites, inheritedFile, describeDepth = 0) {
  for (const suite of suites || []) {
    if (!suite || typeof suite !== 'object') {
      continue
    }

    const file = suite.file || inheritedFile
    const fileSuite = isFileSuite(suite, file)
    const nextDepth = describeDepth + (suite.title && !fileSuite ? 1 : 0)

    if (nextDepth > 0 && Array.isArray(suite.specs)) {
      for (const spec of suite.specs) {
        const test = Array.isArray(spec?.tests)
          ? spec.tests.find(candidate => candidate && candidate.status !== 'skipped')
          : undefined
        if (test) {
          test.status = 'skipped'
          test.results = []
          return true
        }
      }
    }

    if (markFirstDescribedTestSkipped(suite.suites, file, nextDepth)) {
      return true
    }
  }

  return false
}

function futureIso() {
  const date = new Date()
  date.setUTCDate(date.getUTCDate() + 30)
  return date.toISOString().slice(0, 10)
}

function policySpec(spec) {
  const normalized = normalizeSpecPath(spec)
  return normalized.startsWith('e2e/') ? normalized : `e2e/${normalized}`
}

const originalReport = suppliedReport
  ? JSON.parse(readFileSync(suppliedReport, 'utf8'))
  : makeFixture()
const report = structuredClone(originalReport)

assert.ok(
  markFirstDescribedTestSkipped(report.suites, undefined),
  'self-test report has no test nested under a describe'
)

const tests = collectReportTests(report)
const skipped = tests.filter(test => test.status === 'skipped')
assert.equal(skipped.length, 1, 'self-test must produce exactly one skipped test')
const target = skipped[0]
assert.notEqual(
  target.describeFullTitle,
  target.title,
  'self-test target must have a describe title'
)

const expectedTests = tests.length

const tempDir = mkdtempSync(path.join(os.tmpdir(), 'e2e-results-selftest-'))
const reportPath = path.join(tempDir, 'report.json')
writeFileSync(reportPath, JSON.stringify(report))

let policyCounter = 0
function runChecker(testTitle) {
  policyCounter += 1
  const policyPath = path.join(tempDir, `policy-${policyCounter}.json`)
  writeFileSync(
    policyPath,
    JSON.stringify(
      {
        expectedTests,
        quarantine: [
          {
            spec: policySpec(target.spec),
            test: testTitle,
            owner: 'e2e-tooling',
            expires: futureIso(),
            reason: 'self-test',
          },
        ],
      },
      null,
      2
    )
  )

  const result = spawnSync(process.execPath, [CHECKER, reportPath, policyPath], {
    encoding: 'utf8',
  })
  return {
    code: result.status,
    stdout: result.stdout || '',
    stderr: result.stderr || '',
  }
}

try {
  for (const [form, title] of [
    ['describe › test', target.describeFullTitle],
    ['bare title', target.title],
    ['file-prefixed full title', target.fullTitle],
  ]) {
    const result = runChecker(title)
    assert.equal(result.code, 0, `${form} should match:\n${result.stderr}`)
    assert.match(result.stdout, /quarantined skip/, `${form} should be reported as used`)
  }

  const nearMiss = `${target.describeFullTitle} (near miss)`
  const rejected = runChecker(nearMiss)
  assert.equal(rejected.code, 1, 'near-miss title must fail')
  assert.match(rejected.stderr, /skipped without a quarantine entry/)
  assert.match(rejected.stderr, /is unused/)

  console.log(
    `e2e results self-test: OK (${tests.length} tests; describe › test, bare, and file-prefixed forms matched; near miss rejected; source=${reportSource})`
  )
} finally {
  rmSync(tempDir, { recursive: true, force: true })
}
