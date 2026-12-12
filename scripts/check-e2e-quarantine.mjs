#!/usr/bin/env node
/**
 * Validate the checked E2E quarantine list.
 *
 * Every entry must name the spec and test, an accountable owner, an ISO
 * expiry date and a reason/issue reference. An entry whose expiry is in the
 * past is an error: quarantines are temporary and must be renewed or removed
 * explicitly. An empty list is valid.
 *
 * Usage: node scripts/check-e2e-quarantine.mjs [path-to-quarantine.json]
 */
import { readFileSync } from 'node:fs'
import path from 'node:path'

const DEFAULT_PATH = path.resolve(process.cwd(), 'frontend', 'e2e', 'quarantine.json')
const ISO_DATE = /^\d{4}-\d{2}-\d{2}$/

function fail(message) {
  console.error(`e2e quarantine: ${message}`)
  process.exit(1)
}

function nonEmptyString(value) {
  return typeof value === 'string' && value.trim().length > 0
}

function todayIso(now = new Date()) {
  return now.toISOString().slice(0, 10)
}

const quarantinePath = process.argv[2] ? path.resolve(process.argv[2]) : DEFAULT_PATH
const today = todayIso()

let raw
try {
  raw = readFileSync(quarantinePath, 'utf8')
} catch (error) {
  fail(`cannot read ${quarantinePath}: ${error.message}`)
}

let entries
try {
  entries = JSON.parse(raw)
} catch (error) {
  fail(`malformed JSON in ${quarantinePath}: ${error.message}`)
}

if (!Array.isArray(entries)) {
  fail(`${quarantinePath} must contain a JSON array of quarantine entries`)
}

const seen = new Set()

entries.forEach((entry, index) => {
  const at = `entry ${index + 1}`
  if (entry === null || typeof entry !== 'object' || Array.isArray(entry)) {
    fail(`${at} must be an object`)
  }

  for (const field of ['spec', 'test', 'owner']) {
    if (!nonEmptyString(entry[field])) {
      fail(`${at} is missing a non-empty "${field}"`)
    }
  }

  if (!nonEmptyString(entry.issue) && !nonEmptyString(entry.reason)) {
    fail(`${at} is missing a non-empty "issue" or "reason"`)
  }

  if (!nonEmptyString(entry.expires) || !ISO_DATE.test(entry.expires)) {
    fail(`${at} must set "expires" to an ISO date (YYYY-MM-DD)`)
  }

  const parsedExpiry = new Date(`${entry.expires}T00:00:00Z`)
  if (Number.isNaN(parsedExpiry.getTime()) || parsedExpiry.toISOString().slice(0, 10) !== entry.expires) {
    fail(`${at} has an invalid "expires" date: ${entry.expires}`)
  }

  if (entry.expires < today) {
    fail(`${at} expired on ${entry.expires} (today is ${today}); renew or remove it`)
  }

  const key = `${entry.spec}\u0000${entry.test}`
  if (seen.has(key)) {
    fail(`${at} duplicates the quarantine for ${entry.spec} :: ${entry.test}`)
  }
  seen.add(key)
})

console.log(
  `e2e quarantine: OK (${entries.length} entr${entries.length === 1 ? 'y' : 'ies'}, checked ${quarantinePath})`
)
