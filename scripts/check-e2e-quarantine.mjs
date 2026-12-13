#!/usr/bin/env node
/**
 * Validate the checked live-E2E policy metadata.
 *
 * Every quarantine entry must name the spec and test, an accountable owner,
 * an ISO expiry date and a reason/issue reference. An entry whose expiry is in
 * the past is an error: quarantines are temporary and must be renewed or
 * removed explicitly. The quarantine list may be empty.
 *
 * Usage: node scripts/check-e2e-quarantine.mjs [path-to-quarantine.json]
 */
import path from 'node:path'
import { DEFAULT_POLICY_PATH, loadPolicy, validatePolicy } from './lib/e2e-quarantine.mjs'

const policyPath = process.argv[2] ? path.resolve(process.argv[2]) : DEFAULT_POLICY_PATH

let policy
try {
  policy = loadPolicy(policyPath)
} catch (error) {
  console.error(`e2e quarantine: ${error.message}`)
  process.exit(1)
}

const errors = validatePolicy(policy)
if (errors.length > 0) {
  for (const error of errors) {
    console.error(`e2e quarantine: ${error}`)
  }
  process.exit(1)
}

const count = policy.quarantine.length
console.log(
  `e2e quarantine: OK (${count} entr${count === 1 ? 'y' : 'ies'}, expectedTests=${policy.expectedTests}, checked ${policyPath})`
)
