#!/usr/bin/env node
// Mutation tests for docs/scripts/check-runbook.mjs (E5-T7b).
//
// Every case copies the real deployment inputs and documentation into a fresh
// temporary directory, applies one regression, and executes the checker against
// that copy. This proves the checker fails on the regression itself instead of
// asserting on its source text. The clean case proves the same inputs pass.
//
// The temporary copy keeps the repository layout the checker expects:
//   docker-compose.prod.yml, docker-compose.yml, .env.example, VERSION,
//   docs/operations/runbook.md, docs/operations/README.md, docs/deployment.md,
//   docs/quickstart.md, docs/admin/**, docs/scripts/check-runbook.mjs

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..", "..");
// Fixtures must follow the real release version, otherwise every version bump
// turns these mutation cases into "fixture text not found" harness errors.
const currentVersion = fs
  .readFileSync(path.join(repoRoot, "VERSION"), "utf8")
  .trim();
const driftVersion = "9.9.9";
const canonicalImage = "${RUSTCHAT_IMAGE_PREFIX:-ghcr.io/kubedoio/rustchat}";
const versionDefault = "${RUSTCHAT_VERSION:-" + currentVersion + "}";
const checkerRel = "docs/scripts/check-runbook.mjs";
const runbookRel = "docs/operations/runbook.md";
const operationsReadmeRel = "docs/operations/README.md";
const deploymentRel = "docs/deployment.md";
const quickstartRel = "docs/quickstart.md";
const reverseProxyRel = "docs/admin/reverse-proxy.md";
const installationRel = "docs/admin/installation.md";

const COPIED_INPUTS = [
  "docker-compose.prod.yml",
  "docker-compose.yml",
  ".env.example",
  "VERSION",
  runbookRel,
  operationsReadmeRel,
  deploymentRel,
  quickstartRel,
  "docs/admin",
  checkerRel,
];

function stageRepository() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "rustchat-runbook-check-"));
  for (const rel of COPIED_INPUTS) {
    const source = path.join(repoRoot, rel);
    const destination = path.join(root, rel);
    fs.mkdirSync(path.dirname(destination), { recursive: true });
    fs.cpSync(source, destination, { recursive: true });
  }
  return root;
}

function edit(root, rel, mutate) {
  const file = path.join(root, rel);
  const before = fs.readFileSync(file, "utf8");
  const after = mutate(before);
  if (after === before) {
    throw new Error(`mutation did not change ${rel}`);
  }
  fs.writeFileSync(file, after);
}

function replaceOnce(text, from, to) {
  if (!text.includes(from)) {
    throw new Error(`fixture text not found: ${JSON.stringify(from)}`);
  }
  return text.replace(from, to);
}

function append(root, rel, snippet) {
  fs.appendFileSync(path.join(root, rel), `\n${snippet}\n`);
}

const PUSH_PROXY_ROW =
  "| `push-proxy` | none | Optional, profile `push`; `http://push-proxy:3000` on the Compose network |";

const cases = [
  {
    name: "clean inputs pass",
    expected: 0,
    mutate: () => {},
  },
  {
    name: "unknown service in the topology table fails service-names",
    expected: 1,
    match: /Compose service "worker"/,
    mutate: (root) =>
      edit(root, runbookRel, (text) =>
        replaceOnce(
          text,
          PUSH_PROXY_ROW,
          `${PUSH_PROXY_ROW}\n| \`worker\` | none | Not a Compose service |`,
        ),
      ),
  },
  {
    name: "unknown service in a compose command fails service-names",
    expected: 1,
    match: /Compose service "worker"/,
    mutate: (root) =>
      edit(root, runbookRel, (text) =>
        replaceOnce(
          text,
          "docker compose -f docker-compose.prod.yml restart backend frontend",
          "docker compose -f docker-compose.prod.yml restart backend worker",
        ),
      ),
  },
  {
    name: "wrong documented image name fails image-names",
    expected: 1,
    match: /documented image "ghcr\.io\/kubedoio\/rustchat-api"/,
    mutate: (root) =>
      edit(root, runbookRel, (text) =>
        replaceOnce(text, "}-backend|frontend|push-proxy:", "}-api|frontend|push-proxy:"),
      ),
  },
  {
    name: "VERSION drift fails image-version",
    expected: 1,
    match: /does not match VERSION/,
    mutate: (root) => fs.writeFileSync(path.join(root, "VERSION"), "0.5.9\n"),
  },
  {
    name: "runbook version default drift fails image-version",
    expected: 1,
    match: /RUSTCHAT_VERSION default "9\.9\.9"/,
    mutate: (root) =>
      edit(root, runbookRel, (text) =>
        replaceOnce(text, versionDefault, "${RUSTCHAT_VERSION:-" + driftVersion + "}"),
      ),
  },
  {
    name: "missing required variable in the .env recipe fails required-env",
    expected: 1,
    match: /required variable "RUSTCHAT_JWT_AUDIENCE"/,
    mutate: (root) =>
      edit(root, runbookRel, (text) =>
        replaceOnce(text, "RUSTCHAT_JWT_AUDIENCE=rustchat-users\n", ""),
      ),
  },
  {
    name: "recipe variable absent from .env.example fails env-example",
    expected: 1,
    match: /RUSTCHAT_NOT_A_REAL_SETTING/,
    mutate: (root) =>
      edit(root, runbookRel, (text) =>
        replaceOnce(
          text,
          `RUSTCHAT_VERSION=${currentVersion}\nEOF`,
          `RUSTCHAT_VERSION=${currentVersion}\nRUSTCHAT_NOT_A_REAL_SETTING=x\nEOF`,
        ),
      ),
  },
  {
    name: "documented variable absent from the prod Compose file fails env-forwarded",
    expected: 1,
    match: /RUSTCHAT_NOT_FORWARDED.*silently ignored/,
    mutate: (root) => append(root, ".env.example", "RUSTCHAT_NOT_FORWARDED=true"),
  },
  {
    name: "--build on the prod Compose file fails prod-build",
    expected: 1,
    match: /remove --build/,
    mutate: (root) =>
      append(root, runbookRel, "docker compose -f docker-compose.prod.yml up -d --build"),
  },
  {
    name: "--build on the dev Compose file is allowed",
    expected: 0,
    mutate: (root) =>
      append(root, runbookRel, "docker compose -f docker-compose.yml up -d --build"),
  },
  {
    name: "build section in the prod Compose file fails prod-build",
    expected: 1,
    match: /defines a build section/,
    mutate: (root) =>
      edit(root, "docker-compose.prod.yml", (text) =>
        replaceOnce(
          text,
          "  backend:\n    image: " + canonicalImage + "-backend:" + versionDefault,
          "  backend:\n    image: " + canonicalImage + "-backend:" + versionDefault + "\n    build: .",
        ),
      ),
  },
  {
    name: "--build on the prod Compose file in an admin doc fails prod-build",
    expected: 1,
    match: /remove --build/,
    mutate: (root) =>
      append(
        root,
        installationRel,
        "docker compose -f docker-compose.prod.yml up -d --build",
      ),
  },
  {
    name: "compose no longer publishing 8443 fails published-ports",
    expected: 1,
    match: /does not publish it/,
    mutate: (root) =>
      edit(root, "docker-compose.prod.yml", (text) =>
        replaceOnce(
          replaceOnce(text, '"8443:8443/tcp"', '"9443:9443/tcp"'),
          '"8443:8443/udp"',
          '"9443:9443/udp"',
        ),
      ),
  },
  {
    name: "localhost:3000 without internal context fails published-ports",
    expected: 1,
    match: /presents a non-published container port/,
    mutate: (root) =>
      edit(root, runbookRel, (text) =>
        replaceOnce(
          text,
          "curl -fsS http://localhost:8080/api/v1/health/live",
          "curl -fsS http://localhost:3000/api/v1/health/live",
        ),
      ),
  },
  {
    name: "3000:3000 in the topology table fails published-ports",
    expected: 1,
    match: /does not publish it|non-published container port/,
    mutate: (root) =>
      edit(root, runbookRel, (text) =>
        replaceOnce(
          text,
          "| `frontend` | `8080:8080` |",
          "| `frontend` | `3000:3000` |",
        ),
      ),
  },
  {
    name: "retired rustchat_backend upstream fails stale-ids",
    expected: 1,
    match: /rustchat_backend/,
    mutate: (root) =>
      append(
        root,
        runbookRel,
        "```nginx\nupstream rustchat_backend {\n  server 127.0.0.1:3000;\n}\n```",
      ),
  },
  {
    name: "systemctl restart rustchat fails stale-ids",
    expected: 1,
    match: /stale systemd command/,
    mutate: (root) => append(root, runbookRel, "systemctl restart rustchat"),
  },
  {
    name: "ws_handler span filter fails stale-ids",
    expected: 1,
    match: /stale ws_handler span filter/,
    mutate: (root) =>
      append(root, runbookRel, "| jq 'select(.span.ws_handler)'"),
  },
  {
    name: "Compose version key in the reverse-proxy example fails stale-ids",
    expected: 1,
    match: /obsolete Compose version key/,
    mutate: (root) =>
      edit(root, reverseProxyRel, (text) =>
        replaceOnce(text, "services:\n  traefik:", "version: '3.8'\nservices:\n  traefik:"),
      ),
  },
  {
    name: "status=~\"5..\" selector fails stale-ids",
    expected: 1,
    match: /stale status=~/,
    mutate: (root) =>
      append(
        root,
        runbookRel,
        'sum(rate(rustchat_http_requests_total{status=~"5.."}[5m]))',
      ),
  },
  {
    name: "path= metric label selector fails stale-ids",
    expected: 1,
    match: /stale path= metric label selector/,
    mutate: (root) =>
      append(
        root,
        runbookRel,
        'sum(rate(rustchat_http_requests_total{path="/api/v1/x"}[5m]))',
      ),
  },
  {
    name: "removed Kubernetes-unsupported notice fails k8s-notice",
    expected: 1,
    match: /no Helm chart or Kubernetes/,
    mutate: (root) =>
      edit(root, installationRel, (text) =>
        replaceOnce(
          text,
          "no Helm chart or Kubernetes\nmanifests are published here.",
          "Kubernetes manifests are published here.",
        ),
      ),
  },
  {
    name: "missing deployment input fails with an explicit message",
    expected: 1,
    match: /required input is missing: VERSION/,
    mutate: (root) => fs.rmSync(path.join(root, "VERSION")),
  },
  {
    name: "appending systemctl restart rustchat to the allowlisted ws_handler line fails stale-ids",
    expected: 1,
    match: /stale systemd command/,
    mutate: (root) =>
      edit(root, runbookRel, (text) =>
        replaceOnce(
          text,
          "response header. There is **no `ws_handler` span**; filter on the real span",
          "response header. There is **no `ws_handler` span**; filter on the real span systemctl restart rustchat",
        ),
      ),
  },
  {
    name: "appending rustchat_backend to the allowlisted ws_handler line fails stale-ids",
    expected: 1,
    match: /rustchat_backend/,
    mutate: (root) =>
      edit(root, runbookRel, (text) =>
        replaceOnce(
          text,
          "response header. There is **no `ws_handler` span**; filter on the real span",
          "response header. There is **no `ws_handler` span**; filter on the real span rustchat_backend",
        ),
      ),
  },
  {
    name: "localhost:3000 production probe in deployment.md fails published-ports",
    expected: 1,
    match: /presents a non-published container port/,
    mutate: (root) =>
      append(
        root,
        deploymentRel,
        "curl -fsS http://localhost:3000/api/v1/health/live",
      ),
  },
  {
    name: "rustchat_backend upstream in deployment.md fails stale-ids",
    expected: 1,
    match: /rustchat_backend/,
    mutate: (root) =>
      append(
        root,
        deploymentRel,
        "```nginx\nupstream rustchat_backend {\n  server 127.0.0.1:8081;\n}\n```",
      ),
  },
  {
    name: "localhost:3000 production probe in operations/README.md fails published-ports",
    expected: 1,
    match: /presents a non-published container port/,
    mutate: (root) =>
      append(
        root,
        operationsReadmeRel,
        "curl -fsS http://localhost:3000/api/v1/health/live",
      ),
  },
  {
    name: "rustchat_backend upstream in operations/README.md fails stale-ids",
    expected: 1,
    match: /rustchat_backend/,
    mutate: (root) =>
      append(
        root,
        operationsReadmeRel,
        "```nginx\nupstream rustchat_backend {\n  server 127.0.0.1:8081;\n}\n```",
      ),
  },
  {
    name: "build : . with a space before the colon in prod Compose fails prod-build",
    expected: 1,
    match: /defines a build section/,
    mutate: (root) =>
      edit(root, "docker-compose.prod.yml", (text) =>
        replaceOnce(
          text,
          "  backend:\n    image: " + canonicalImage + "-backend:" + versionDefault,
          "  backend:\n    image: " + canonicalImage + "-backend:" + versionDefault + "\n    build : .",
        ),
      ),
  },
  {
    name: "long-syntax ports mapping in prod Compose is understood",
    expected: 0,
    mutate: (root) =>
      edit(root, "docker-compose.prod.yml", (text) =>
        replaceOnce(
          text,
          '    ports:\n      - "8080:8080"',
          "    ports:\n      - target: 8080\n        published: 8080\n        protocol: tcp",
        ),
      ),
  },
  {
    name: "unsupported long-syntax ports key fails closed with a clear message",
    expected: 1,
    match: /unsupported ports key "banana"/,
    mutate: (root) =>
      edit(root, "docker-compose.prod.yml", (text) =>
        replaceOnce(
          text,
          '    ports:\n      - "8080:8080"',
          "    ports:\n      - target: 8080\n        banana: 8080",
        ),
      ),
  },
  {
    name: "metrics curl example without the Bearer header fails metrics-auth",
    expected: 1,
    match: /metrics-auth/,
    mutate: (root) =>
      edit(root, runbookRel, (text) =>
        replaceOnce(
          text,
          '-H "Authorization: Bearer $RUSTCHAT_METRICS_TOKEN" ',
          "",
        ),
      ),
  },
  {
    name: "removing a prod service row fails service-names",
    expected: 1,
    match: /service "rustfs" from docker-compose.prod.yml is missing/,
    mutate: (root) =>
      edit(root, runbookRel, (text) =>
        replaceOnce(
          text,
          "| `rustfs` | none | `http://rustfs:9000` on the Compose network |\n",
          "",
        ),
      ),
  },
  {
    name: "removing the Kubernetes not-officially-supported notice fails k8s-notice",
    expected: 1,
    match: /not officially supported/,
    mutate: (root) =>
      edit(root, installationRel, (text) =>
        replaceOnce(
          text,
          "- **Kubernetes:** Not officially supported.",
          "- **Kubernetes:** Supported.",
        ),
      ),
  },
  {
    name: "non-canonical image in prod Compose fails image-names",
    expected: 1,
    match: /not a documented published image/,
    mutate: (root) =>
      edit(root, "docker-compose.prod.yml", (text) =>
        replaceOnce(
          text,
          "-backend:" + versionDefault,
          "-api:" + versionDefault,
        ),
      ),
  },
  {
    name: "localhost:9000 host endpoint fails published-ports",
    expected: 1,
    match: /presents a non-published container port/,
    mutate: (root) => append(root, runbookRel, "curl http://localhost:9000/health"),
  },
  {
    name: "localhost:5432 host endpoint fails published-ports",
    expected: 1,
    match: /presents a non-published container port/,
    mutate: (root) =>
      append(
        root,
        runbookRel,
        'psql "postgres://user:password@localhost:5432/rustchat"',
      ),
  },
  {
    name: "localhost:6379 host endpoint fails published-ports",
    expected: 1,
    match: /presents a non-published container port/,
    mutate: (root) =>
      append(root, runbookRel, "redis-cli -u redis://localhost:6379/0"),
  },
  {
    name: "admin reverse-proxy version default drift fails image-version",
    expected: 1,
    match: /RUSTCHAT_VERSION default "9\.9\.9"/,
    mutate: (root) =>
      edit(root, reverseProxyRel, (text) =>
        replaceOnce(text, versionDefault, "${RUSTCHAT_VERSION:-" + driftVersion + "}"),
      ),
  },
  {
    name: "non-canonical image in the admin reverse-proxy example fails image-names",
    expected: 1,
    match: /does not match the Compose image expression/,
    mutate: (root) =>
      edit(root, reverseProxyRel, (text) =>
        replaceOnce(text, "rustchat}-frontend:", "rustchat}-api:"),
      ),
  },
  {
    name: "deployment.md version default drift fails image-version",
    expected: 1,
    match: /RUSTCHAT_VERSION default "0\.4\.0"/,
    mutate: (root) =>
      edit(root, deploymentRel, (text) =>
        replaceOnce(
          text,
          "${RUSTCHAT_VERSION:-<VERSION>}",
          "${RUSTCHAT_VERSION:-0.4.0}",
        ),
      ),
  },
  {
    name: "--build on the prod Compose file in deployment.md fails prod-build",
    expected: 1,
    match: /remove --build/,
    mutate: (root) =>
      append(
        root,
        deploymentRel,
        "docker compose -f docker-compose.prod.yml up -d --build",
      ),
  },
  {
    name: "--build on the prod Compose file in operations/README.md fails prod-build",
    expected: 1,
    match: /remove --build/,
    mutate: (root) =>
      append(
        root,
        operationsReadmeRel,
        "docker compose -f docker-compose.prod.yml up -d --build",
      ),
  },
  {
    name: "--build on the prod Compose file in quickstart.md fails prod-build",
    expected: 1,
    match: /remove --build/,
    mutate: (root) =>
      append(
        root,
        quickstartRel,
        "docker compose -f docker-compose.prod.yml up -d --build",
      ),
  },
];

function runChecker(root) {
  return spawnSync(process.execPath, [path.join(root, checkerRel)], {
    cwd: root,
    encoding: "utf8",
  });
}

let passed = 0;
let failed = 0;

for (const testCase of cases) {
  let root;
  try {
    root = stageRepository();
    testCase.mutate(root);
    const result = runChecker(root);
    const output = `${result.stdout ?? ""}${result.stderr ?? ""}`;
    const status = result.status ?? -1;

    if (status !== testCase.expected) {
      failed += 1;
      console.error(
        `FAIL: ${testCase.name} (expected exit ${testCase.expected}, got ${status})`,
      );
      console.error(
        output
          .split("\n")
          .slice(0, 30)
          .map((line) => `    ${line}`)
          .join("\n"),
      );
      continue;
    }
    if (testCase.match && !testCase.match.test(output)) {
      failed += 1;
      console.error(
        `FAIL: ${testCase.name} (exit ${status}, but output did not match ${testCase.match})`,
      );
      console.error(
        output
          .split("\n")
          .slice(0, 30)
          .map((line) => `    ${line}`)
          .join("\n"),
      );
      continue;
    }

    passed += 1;
    console.log(`PASS: ${testCase.name}`);
  } catch (error) {
    failed += 1;
    console.error(`FAIL: ${testCase.name} (harness error: ${error.message})`);
  } finally {
    if (root) {
      fs.rmSync(root, { recursive: true, force: true });
    }
  }
}

if (failed > 0) {
  console.error(
    `docs:test-check-runbook FAIL (${passed} passed, ${failed} failed, ${cases.length} cases)`,
  );
  process.exit(1);
}

console.log(
  `docs:test-check-runbook PASS (${passed}/${cases.length} mutation cases)`,
);
