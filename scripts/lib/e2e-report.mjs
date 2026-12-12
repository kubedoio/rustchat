/**
 * Shared Playwright JSON report parsing for the live-E2E checkers.
 *
 * A Playwright report nests a file suite (`title` is the spec filename)
 * around one or more `test.describe` suites. The collector keeps both the
 * documented `describe › test` title and the legacy file-prefixed full title
 * so quarantine matching can accept either form exactly.
 */

export function normalizeSpecPath(spec) {
  return String(spec).replace(/\\/g, '/').replace(/^\.\//, '')
}

export function isFileSuite(suite, file) {
  if (!suite.title || !file) {
    return false
  }

  const title = normalizeSpecPath(suite.title)
  const spec = normalizeSpecPath(file)
  const titleBase = title.split('/').pop()
  const specBase = spec.split('/').pop()
  return title === spec || titleBase === specBase
}

function collectSuites(suites, inheritedFile, suiteTitles, describeTitles, out) {
  if (!Array.isArray(suites)) {
    return
  }

  for (const suite of suites) {
    if (!suite || typeof suite !== 'object') {
      continue
    }

    const file = suite.file || inheritedFile
    const fileSuite = isFileSuite(suite, file)
    const nextSuiteTitles = suite.title ? [...suiteTitles, suite.title] : suiteTitles
    const nextDescribeTitles =
      suite.title && !fileSuite ? [...describeTitles, suite.title] : describeTitles

    if (Array.isArray(suite.specs)) {
      for (const spec of suite.specs) {
        if (!spec || typeof spec !== 'object') {
          continue
        }

        const specFile = spec.file || file
        const title = spec.title || ''
        const fullTitle = [...nextSuiteTitles, title].filter(Boolean).join(' › ')
        const describeFullTitle = [...nextDescribeTitles, title].filter(Boolean).join(' › ')
        const tests = Array.isArray(spec.tests) && spec.tests.length > 0 ? spec.tests : [{}]

        for (const test of tests) {
          out.push({
            spec: specFile || '<unknown spec>',
            title,
            fullTitle: fullTitle || title,
            describeFullTitle: describeFullTitle || title,
            status: test.status || 'unknown',
            results: Array.isArray(test.results) ? test.results : [],
          })
        }
      }
    }

    collectSuites(suite.suites, file, nextSuiteTitles, nextDescribeTitles, out)
  }
}

export function collectReportTests(report) {
  const tests = []
  collectSuites(report?.suites, undefined, [], [], tests)
  return tests
}
