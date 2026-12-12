import { readFileSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { normalizeSpecPath } from './e2e-report.mjs'

export { normalizeSpecPath }

/**
 * Shared loader/validator for the checked live-E2E policy.
 *
 * The policy is `frontend/e2e/quarantine.json`:
 *
 *   {
 *     "expectedTests": 37,
 *     "quarantine": [ { spec, test, owner, expires, issue|reason } ]
 *   }
 *
 * `scripts/check-e2e-quarantine.mjs` validates the metadata before a run and
 * `scripts/check-e2e-results.mjs` also verifies the Playwright JSON report
 * against the same file after every run.
 */

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..')
export const DEFAULT_POLICY_PATH = path.join(REPO_ROOT, 'frontend', 'e2e', 'quarantine.json')

const ISO_DATE = /^\d{4}-\d{2}-\d{2}$/

export function nonEmptyString(value) {
  return typeof value === 'string' && value.trim().length > 0
}

export function todayIso(now = new Date()) {
  return now.toISOString().slice(0, 10)
}

export function loadPolicy(filePath = DEFAULT_POLICY_PATH) {
  let raw
  try {
    raw = readFileSync(filePath, 'utf8')
  } catch (error) {
    throw new Error(`cannot read ${filePath}: ${error.message}`)
  }

  try {
    return JSON.parse(raw)
  } catch (error) {
    throw new Error(`malformed JSON in ${filePath}: ${error.message}`)
  }
}

/**
 * Validate the policy metadata. Returns an array of human-readable errors
 * (empty when valid) so both CLIs can report every problem at once.
 */
export function validatePolicy(policy, { today = todayIso() } = {}) {
  if (policy === null || typeof policy !== 'object' || Array.isArray(policy)) {
    return ['policy must be a JSON object with "expectedTests" and "quarantine" fields']
  }

  const errors = []

  if (!Number.isInteger(policy.expectedTests) || policy.expectedTests <= 0) {
    errors.push('"expectedTests" must be a positive integer')
  }

  if (!Array.isArray(policy.quarantine)) {
    errors.push('"quarantine" must be an array')
    return errors
  }

  const seen = new Set()

  policy.quarantine.forEach((entry, index) => {
    const at = `quarantine entry ${index + 1}`
    if (entry === null || typeof entry !== 'object' || Array.isArray(entry)) {
      errors.push(`${at} must be an object`)
      return
    }

    for (const field of ['spec', 'test', 'owner']) {
      if (!nonEmptyString(entry[field])) {
        errors.push(`${at} is missing a non-empty "${field}"`)
      }
    }

    if (!nonEmptyString(entry.issue) && !nonEmptyString(entry.reason)) {
      errors.push(`${at} is missing a non-empty "issue" or "reason"`)
    }

    if (!nonEmptyString(entry.expires) || !ISO_DATE.test(entry.expires)) {
      errors.push(`${at} must set "expires" to an ISO date (YYYY-MM-DD)`)
    } else {
      const parsedExpiry = new Date(`${entry.expires}T00:00:00Z`)
      if (
        Number.isNaN(parsedExpiry.getTime()) ||
        parsedExpiry.toISOString().slice(0, 10) !== entry.expires
      ) {
        errors.push(`${at} has an invalid "expires" date: ${entry.expires}`)
      } else if (entry.expires < today) {
        errors.push(`${at} expired on ${entry.expires} (today is ${today}); renew or remove it`)
      }
    }

    if (nonEmptyString(entry.spec) && nonEmptyString(entry.test)) {
      const key = `${entry.spec}\u0000${entry.test}`
      if (seen.has(key)) {
        errors.push(`${at} duplicates the quarantine for ${entry.spec} :: ${entry.test}`)
      }
      seen.add(key)
    }
  })

  return errors
}

/**
 * Match a Playwright test against one quarantine entry.
 *
 * `test.title` is the bare test title, `test.describeFullTitle` is the
 * documented `describe › test` form, and `test.fullTitle` is the legacy
 * file-prefixed full title. Every accepted form is an exact string match:
 * substrings, wildcards, and near misses are not supported.
 */
export function quarantineMatches(entry, test) {
  const entrySpec = normalizeSpecPath(entry.spec)
  const testSpec = normalizeSpecPath(test.spec)
  // Playwright reports files relative to `testDir` (`dm-consistency.spec.ts`)
  // while the policy uses repo-relative paths (`e2e/dm-consistency.spec.ts`).
  const sameSpec =
    entrySpec === testSpec ||
    entrySpec.endsWith(`/${testSpec}`) ||
    testSpec.endsWith(`/${entrySpec}`)
  if (!sameSpec) {
    return false
  }

  const candidates = [test.title, test.describeFullTitle, test.fullTitle].filter(nonEmptyString)
  return candidates.includes(entry.test)
}
