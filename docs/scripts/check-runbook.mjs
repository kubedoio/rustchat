#!/usr/bin/env node
// Executable-docs checker: validates the operations runbook and admin docs
// against the deployment inputs that actually ship in this repository.
//
// Dependency-free by design, like the other docs/scripts/*.mjs checkers. The
// Compose files are read with a small indentation-aware parser (service names,
// `image:`, `ports:`, `build:`, `environment:`); there is no YAML library.
//
// Checks:
//   1. service-names    Every Compose service named in the runbook (topology
//                       table and `docker compose ... <service>` arguments)
//                       exists in docker-compose.prod.yml or docker-compose.yml,
//                       and every prod service is listed in the topology table.
//   2. image-names      The published image names documented in the runbook are
//                       exactly ghcr.io/kubedoio/rustchat-{backend,frontend,
//                       push-proxy}, matching the Compose image expressions.
//   3. image-version    Every RUSTCHAT_VERSION default (Compose expressions and
//                       runbook snippets) equals the repository VERSION file.
//   4. published-ports  Host ports documented as published are actually
//                       published by docker-compose.prod.yml (`8080`, `8443`),
//                       and 3000/9000/5432/6379 are never presented as host
//                       endpoints without explicit internal/container context.
//   5. required-env     Every ${VAR:?} in docker-compose.prod.yml is set by the
//                       runbook's first-time `.env` recipe.
//   6. env-example      Every RUSTCHAT_* variable that recipe sets exists in
//                       .env.example (commented template entries count).
//   7. env-forwarded    Every variable documented in .env.example is forwarded
//                       by docker-compose.prod.yml (its environment list is an
//                       allowlist, so an unforwarded setting is silently
//                       ignored instead of reaching the backend).
//   8. prod-build       No command targeting docker-compose.prod.yml passes
//                       --build (the file has no build sections).
//   9. stale-ids        Retired production identifiers are gone: the
//                       `rustchat_backend` upstream, `systemctl restart
//                       rustchat`, `ws_handler` span filters, a Compose
//                       `version: '3'` key, `status=~"5.."` and `path=` metric
//                       label selectors.
//  10. k8s-notice       docs/admin/installation.md still states that Kubernetes
//                       is unsupported and no Helm chart is shipped.
//  11. metrics-auth     Every curl example for the token-gated
//                       /api/v1/health/metrics or /stats endpoint sends
//                       `Authorization: Bearer $RUSTCHAT_METRICS_TOKEN`.
//
// Prose rules scan the production-facing documents (docs/operations/runbook.md,
// docs/deployment.md, docs/quickstart.md, docs/operations/README.md) and every
// docs/admin/**/*.md file. Host-port rules use PORT_DOCS only: the admin
// reverse-proxy guide intentionally documents RustFS being exposed through a
// separate proxy hostname. Image and version expressions are checked in every
// prose document, including the admin guides.
//
// Narrow exceptions live in ALLOWLIST, each naming the rule, file, matched
// text and reason. Applied entries are printed, and entries that no longer
// apply are reported so they can be deleted instead of silently accumulating.
// A stale-ids exception must anchor the complete source line (^...$): the
// allowlist is matched against the evidence line, so an unanchored pattern
// would exempt every other stale identifier appended to that line.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..", "..");

const PROD_COMPOSE = "docker-compose.prod.yml";
const DEV_COMPOSE = "docker-compose.yml";
const ENV_EXAMPLE = ".env.example";
const VERSION_FILE = "VERSION";
const RUNBOOK = "docs/operations/runbook.md";
const INSTALLATION = "docs/admin/installation.md";
const DEPLOYMENT = "docs/deployment.md";
const QUICKSTART = "docs/quickstart.md";
const OPERATIONS_README = "docs/operations/README.md";
const ADMIN_DIR = "docs/admin";

// Documents that describe (or point at) the production host surface. The admin
// guides are deliberately excluded from host-port checks because the
// reverse-proxy guide documents a separate RustFS proxy; they still get the
// image/version/stale-id checks through docFiles.
const PORT_DOCS = [RUNBOOK, DEPLOYMENT, QUICKSTART, OPERATIONS_README];

const CANONICAL_IMAGES = [
  "ghcr.io/kubedoio/rustchat-backend",
  "ghcr.io/kubedoio/rustchat-frontend",
  "ghcr.io/kubedoio/rustchat-push-proxy",
];

// Documented, reviewable exceptions. `pattern` is tested against the evidence
// string of the violation (the matched source line, or the variable name for
// the env-example rule). Do not add a broad pattern here: name the exact
// sentence or identifier and explain why it is legitimate.
const ALLOWLIST = [
  {
    rule: "stale-ids",
    file: RUNBOOK,
    // Anchored to the complete line on purpose: the allowlist is evaluated
    // against the evidence line, so a substring pattern would also exempt a
    // second stale identifier appended to the same sentence.
    pattern:
      /^response header\. There is \*\*no `ws_handler` span\*\*; filter on the real span\s*$/,
    reason:
      "The runbook must record that the ws_handler span was removed; this negative sentence is the only permitted mention.",
  },
];

function allowlistEntry(rule, file, evidence) {
  return ALLOWLIST.find(
    (entry) =>
      entry.rule === rule && entry.file === file && entry.pattern.test(evidence),
  );
}

const appliedAllowlist = new Set();

function fail(problems, { rule, file, line, evidence, match, message }) {
  // `match` is the rule-specific value used for allowlist evaluation; `evidence`
  // stays the full line (or identifier) shown to the reader. Rules that do not
  // pass `match` fall back to the evidence text.
  const entry = allowlistEntry(rule, file, match ?? evidence ?? "");
  if (entry) {
    appliedAllowlist.add(entry);
    return;
  }
  const location = line ? `${file}:${line}` : file;
  const detail = evidence && evidence.trim() ? `\n      ${evidence.trim()}` : "";
  problems.push(`${location}: ${message}${detail}`);
}

function read(relPath) {
  const absPath = path.resolve(repoRoot, relPath);
  if (!fs.existsSync(absPath)) {
    throw new Error(`required input is missing: ${relPath}`);
  }
  return fs.readFileSync(absPath, "utf8");
}

function unquote(value) {
  const trimmed = value.trim();
  if (
    trimmed.length >= 2 &&
    (trimmed.startsWith('"') || trimmed.startsWith("'")) &&
    trimmed.endsWith(trimmed[0])
  ) {
    return trimmed.slice(1, -1);
  }
  return trimmed;
}

function stripComposeComment(line) {
  // A '#' begins a comment at the start of the line or after whitespace. The
  // deployment Compose files do not embed '#' inside quoted values.
  const match = /(^|\s)#/.exec(line);
  return match ? line.slice(0, match.index) : line;
}

// --- Compose parsing -------------------------------------------------------

const COMPOSE_KEY_RE = /^([A-Za-z0-9_.-]+)\s*:\s*(.*)$/;

// Service-level keys this checker understands. An unknown key is a hard error:
// silently skipping it is how `build : .` (space before the colon) used to slip
// through. Add new keys here when a Compose file legitimately starts using
// them; the failure is intentionally loud so the parser is updated with the
// file instead of drifting.
const SUPPORTED_SERVICE_KEYS = new Set([
  "image",
  "build",
  "container_name",
  "restart",
  "environment",
  "ports",
  "depends_on",
  "healthcheck",
  "deploy",
  "profiles",
  "volumes",
  "command",
  "entrypoint",
  "networks",
  "labels",
  "user",
  "working_dir",
  "hostname",
  "expose",
  "dns",
  "extra_hosts",
  "security_opt",
  "sysctls",
  "cap_add",
  "cap_drop",
  "logging",
  "tmpfs",
  "ulimits",
  "stdin_open",
  "tty",
  "stop_grace_period",
  "stop_signal",
  "mem_limit",
  "cpus",
  "cpu_shares",
  "shm_size",
  "init",
  "ipc",
  "pid",
  "platform",
  "read_only",
  "privileged",
  "devices",
  "group_add",
  "links",
  "external_links",
  "network_mode",
  "env_file",
  "secrets",
  "configs",
  "isolation",
  "cgroup_parent",
  "runtime",
  "gpus",
  "pull_policy",
]);

const SUPPORTED_LONG_PORT_KEYS = new Set([
  "target",
  "published",
  "protocol",
  "mode",
  "host_ip",
  "name",
  "app_protocol",
]);

class ComposeParseError extends Error {
  constructor(file, line, message) {
    super(`${file}:${line}: ${message}`);
    this.name = "ComposeParseError";
    this.file = file;
    this.line = line;
  }
}

function assignLongPortKey(pending, key, value, file, line) {
  if (!SUPPORTED_LONG_PORT_KEYS.has(key)) {
    throw new ComposeParseError(
      file,
      line,
      `unsupported ports key "${key}" in a long-syntax mapping`,
    );
  }
  const raw = unquote(value);
  if (key === "target" || key === "published") {
    if (!/^\d+$/.test(raw)) {
      throw new ComposeParseError(
        file,
        line,
        `unsupported ${key} value "${raw}" in a long-syntax ports mapping`,
      );
    }
    pending[key] = Number(raw);
    return;
  }
  if (key === "protocol" && !/^(tcp|udp)$/.test(raw)) {
    throw new ComposeParseError(
      file,
      line,
      `unsupported protocol "${raw}" in a long-syntax ports mapping`,
    );
  }
  pending[key] = raw;
}

function parseCompose(text, file = "compose") {
  const services = new Map();
  let section = null;
  let current = null;
  let listKey = null;
  let pendingPort = null;

  const finalizePort = () => {
    if (!pendingPort) {
      return;
    }
    const { target, published, protocol, line } = pendingPort;
    if (target == null) {
      throw new ComposeParseError(
        file,
        line,
        "long-syntax ports mapping is missing target",
      );
    }
    if (published == null) {
      // Container-only port; no host endpoint is published.
      current.ports.push(`${target}`);
    } else {
      const suffix = protocol ? `/${protocol}` : "";
      current.ports.push(`${published}:${target}${suffix}`);
    }
    pendingPort = null;
  };

  text.split(/\r?\n/).forEach((rawLine, index) => {
    const lineNumber = index + 1;
    const line = stripComposeComment(rawLine);
    if (!line.trim()) {
      return;
    }
    const indent = line.length - line.trimStart().length;
    const trimmed = line.trim();

    if (indent === 0) {
      finalizePort();
      const match = COMPOSE_KEY_RE.exec(trimmed);
      if (!match) {
        throw new ComposeParseError(
          file,
          lineNumber,
          `unrecognized top-level line: ${trimmed}`,
        );
      }
      section = match[1];
      current = null;
      listKey = null;
      return;
    }

    if (section !== "services") {
      return;
    }

    if (indent === 2) {
      finalizePort();
      const match = COMPOSE_KEY_RE.exec(trimmed);
      if (!match) {
        throw new ComposeParseError(
          file,
          lineNumber,
          `unrecognized service entry: ${trimmed}`,
        );
      }
      current = {
        name: match[1],
        image: null,
        build: false,
        ports: [],
        environment: [],
      };
      services.set(match[1], current);
      listKey = null;
      return;
    }

    if (!current) {
      throw new ComposeParseError(
        file,
        lineNumber,
        "service-level content appeared before any service was declared",
      );
    }

    if (indent === 4) {
      finalizePort();
      const match = COMPOSE_KEY_RE.exec(trimmed);
      if (!match) {
        throw new ComposeParseError(
          file,
          lineNumber,
          `unrecognized service-level key: ${trimmed}`,
        );
      }
      const [, key, value] = match;
      if (!SUPPORTED_SERVICE_KEYS.has(key)) {
        throw new ComposeParseError(
          file,
          lineNumber,
          `unsupported service-level key "${key}" in service "${current.name}"`,
        );
      }
      listKey = null;
      if (key === "image") {
        current.image = unquote(value);
      } else if (key === "build") {
        current.build = true;
      } else if (key === "ports" || key === "environment") {
        listKey = key;
      }
      return;
    }

    // indent >= 6: list items, long-syntax mappings and nested blocks.
    if (listKey === "ports") {
      if (trimmed.startsWith("- ")) {
        finalizePort();
        const item = unquote(trimmed.slice(2));
        const longKey = /^([A-Za-z_]+)\s*:\s*(.*)$/.exec(item);
        if (longKey && SUPPORTED_LONG_PORT_KEYS.has(longKey[1])) {
          pendingPort = { line: lineNumber };
          assignLongPortKey(
            pendingPort,
            longKey[1],
            longKey[2],
            file,
            lineNumber,
          );
        } else {
          current.ports.push(item);
        }
      } else if (pendingPort) {
        const longKey = /^([A-Za-z_]+)\s*:\s*(.*)$/.exec(trimmed);
        if (!longKey) {
          throw new ComposeParseError(
            file,
            lineNumber,
            `unsupported long-syntax ports entry: ${trimmed}`,
          );
        }
        assignLongPortKey(
          pendingPort,
          longKey[1],
          longKey[2],
          file,
          lineNumber,
        );
      } else {
        throw new ComposeParseError(
          file,
          lineNumber,
          `unsupported ports entry: ${trimmed}`,
        );
      }
      return;
    }

    if (listKey === "environment") {
      if (trimmed.startsWith("- ")) {
        current.environment.push(unquote(trimmed.slice(2)));
      } else {
        const match = /^([A-Za-z_][A-Za-z0-9_]*)\s*:\s*(.*)$/.exec(trimmed);
        if (!match) {
          throw new ComposeParseError(
            file,
            lineNumber,
            `unsupported environment entry: ${trimmed}`,
          );
        }
        current.environment.push(`${match[1]}=${unquote(match[2])}`);
      }
    }
    // Other nested blocks (build context, depends_on, healthcheck, deploy,
    // volumes, ...) are intentionally not interpreted, but they are not
    // skipped silently: the service-level key that introduced them was
    // validated above.
  });

  finalizePort();
  return services;
}

function parsePortMapping(entry) {
  // Short syntax only, which is all the deployment files use:
  //   "8080:8080", "8443:8443/tcp", "${RUSTCHAT_BIND_HOST:-127.0.0.1}:3000:3000"
  const match = /^(?:.*:)?(\d+):(\d+)(?:\/(tcp|udp))?$/.exec(entry.trim());
  if (!match) {
    return null;
  }
  return {
    host: Number(match[1]),
    container: Number(match[2]),
    protocol: match[3] || "tcp",
  };
}

// --- Shell command parsing -------------------------------------------------

const SHELL_OPERATORS = new Set(["|", "&", ";", ">", "<"]);

function tokenizeCommand(text) {
  const tokens = [];
  let current = "";
  let quote = null;
  const flush = () => {
    if (current) {
      tokens.push(current);
      current = "";
    }
  };

  for (const char of text) {
    if (quote) {
      if (char === quote) {
        quote = null;
      } else {
        current += char;
      }
      continue;
    }
    if (char === '"' || char === "'") {
      quote = char;
      continue;
    }
    if (/\s/.test(char)) {
      flush();
      continue;
    }
    // A '#' at the start of a token begins a shell comment; stop parsing the
    // rest of the line. A '#' inside a token (e.g. a URL fragment) is kept.
    if (char === "#" && current === "") {
      break;
    }
    if ("|&;<>".includes(char)) {
      flush();
      tokens.push(char);
      continue;
    }
    current += char;
  }
  flush();
  return tokens;
}

function logicalLines(text) {
  const result = [];
  let buffer = "";
  let start = 1;
  const lines = text.split(/\r?\n/);

  lines.forEach((line, index) => {
    if (!buffer) {
      start = index + 1;
    }
    buffer += (buffer ? " " : "") + line.trim();
    if (buffer.endsWith("\\")) {
      buffer = buffer.slice(0, -1).trimEnd();
      return;
    }
    if (buffer) {
      result.push({ text: buffer, line: start });
    }
    buffer = "";
  });

  if (buffer) {
    result.push({ text: buffer, line: start });
  }
  return result;
}

const COMPOSE_GLOBAL_VALUE_OPTIONS = new Set([
  "-f",
  "--file",
  "-p",
  "--project-name",
  "--profile",
  "--env-file",
  "--project-directory",
  "--ansi",
  "--log-level",
  "--parallel",
]);

const SERVICE_VERBS = new Set([
  "exec",
  "logs",
  "up",
  "stop",
  "restart",
  "start",
  "kill",
  "rm",
  "run",
  "port",
]);

// Options that consume the following token as a value. Every other `-`/`--`
// token is treated as a boolean flag. If a new value-taking option appears in
// the runbook and is missing here, its value is misread as a service name,
// which fails closed (the checker reports it) rather than silently passing.
const VERB_VALUE_OPTIONS = {
  exec: new Set([
    "-e",
    "--env",
    "-u",
    "--user",
    "-w",
    "--workdir",
    "--index",
    "--detach-keys",
  ]),
  logs: new Set(["--tail", "-n", "--since", "--until"]),
  up: new Set(["--scale", "--timeout", "-t"]),
  stop: new Set(["-t", "--timeout"]),
  restart: new Set(["-t", "--timeout"]),
  start: new Set(),
  kill: new Set(["-s", "--signal"]),
  rm: new Set(),
  run: new Set([
    "-e",
    "--env",
    "-u",
    "--user",
    "-w",
    "--workdir",
    "--name",
    "--entrypoint",
  ]),
  port: new Set(),
};

function collectComposeServiceRefs(commandLine) {
  const tokens = tokenizeCommand(commandLine);
  const composeIndex = tokens.findIndex(
    (token, index) => token === "compose" && tokens[index - 1] === "docker",
  );
  if (composeIndex === -1) {
    return [];
  }

  let index = composeIndex + 1;
  while (index < tokens.length) {
    const token = tokens[index];
    if (SHELL_OPERATORS.has(token)) {
      return [];
    }
    if (token.startsWith("-")) {
      if (
        COMPOSE_GLOBAL_VALUE_OPTIONS.has(token) &&
        !token.includes("=") &&
        index + 1 < tokens.length
      ) {
        index += 2;
      } else {
        index += 1;
      }
      continue;
    }
    break;
  }

  const verb = tokens[index];
  index += 1;
  if (!verb || !SERVICE_VERBS.has(verb)) {
    return [];
  }

  const valueOptions = VERB_VALUE_OPTIONS[verb] ?? new Set();
  const services = [];

  while (index < tokens.length) {
    const token = tokens[index];
    if (SHELL_OPERATORS.has(token)) {
      break;
    }
    if (token.startsWith("-")) {
      index += valueOptions.has(token) ? 2 : 1;
      continue;
    }
    services.push(token);
    index += 1;
    if (verb === "exec" || verb === "run" || verb === "port") {
      break;
    }
  }

  return services;
}

// --- Runbook extraction ----------------------------------------------------

function topologyRows(runbookLines) {
  const rows = [];
  let inTopology = false;
  for (let index = 0; index < runbookLines.length; index += 1) {
    const line = runbookLines[index];
    if (/^###\s+The shipped Compose topology/.test(line)) {
      inTopology = true;
      continue;
    }
    if (inTopology && /^###\s/.test(line)) {
      inTopology = false;
    }
    if (!inTopology) {
      continue;
    }
    const match = /^\|\s*`([a-z][a-z0-9-]*)`\s*\|\s*([^|]+)\|/.exec(line);
    if (match) {
      rows.push({
        service: match[1],
        published: match[2].trim(),
        line: index + 1,
        text: line,
      });
    }
  }
  return rows;
}

function extractEnvRecipe(text) {
  const lines = text.split(/\r?\n/);
  const start = lines.findIndex((line) =>
    /cat\s*>\s*\.env\s*<<\s*'?EOF'?/.test(line),
  );
  if (start === -1) {
    return { found: false, vars: new Set(), line: null };
  }

  const vars = new Set();
  let closed = false;
  for (let index = start + 1; index < lines.length; index += 1) {
    if (/^\s*EOF\s*$/.test(lines[index])) {
      closed = true;
      break;
    }
    const match = /^([A-Z][A-Z0-9_]*)=/.exec(lines[index]);
    if (match) {
      vars.add(match[1]);
    }
  }

  return { found: closed, vars, line: start + 1 };
}

function documentedImageNames(text) {
  // Both documented spellings expand to the same names:
  //   ${RUSTCHAT_IMAGE_PREFIX:-ghcr.io/kubedoio/rustchat}-backend|frontend|...
  //   ghcr.io/kubedoio/rustchat-{backend,frontend,push-proxy}
  const normalized = text.replaceAll(
    "${RUSTCHAT_IMAGE_PREFIX:-ghcr.io/kubedoio/rustchat}",
    "ghcr.io/kubedoio/rustchat",
  );
  const refs = [];
  const pattern =
    /ghcr\.io\/kubedoio\/rustchat-(\{[^}]+\}|[a-z][a-z0-9-]*(?:\|[a-z][a-z0-9-]*)*)/g;
  let match;
  while ((match = pattern.exec(normalized)) !== null) {
    const raw = match[1];
    const names = raw.startsWith("{")
      ? raw.slice(1, -1).split(",")
      : raw.split("|");
    for (const name of names) {
      refs.push({
        name: `ghcr.io/kubedoio/rustchat-${name.trim()}`,
        line: normalized.slice(0, match.index).split("\n").length,
      });
    }
  }
  return refs;
}

function lineNumberAt(text, index) {
  return text.slice(0, index).split("\n").length;
}

// --- Checks ----------------------------------------------------------------

function checkServiceNames({ prodServices, devServices, docFiles }, readFile) {
  const problems = [];
  const known = new Set([...prodServices.keys(), ...devServices.keys()]);
  const runbookLines = readFile(RUNBOOK).split(/\r?\n/);
  const referenced = new Map(); // name -> {file, line, text}

  for (const row of topologyRows(runbookLines)) {
    referenced.set(row.service, {
      file: RUNBOOK,
      line: row.line,
      text: row.text,
    });
  }

  for (const relPath of docFiles) {
    for (const { text, line } of logicalLines(readFile(relPath))) {
      if (!text.includes("docker compose")) {
        continue;
      }
      for (const service of collectComposeServiceRefs(text)) {
        if (!referenced.has(service)) {
          referenced.set(service, { file: relPath, line, text });
        }
      }
    }
  }

  for (const [service, where] of referenced) {
    if (!known.has(service)) {
      fail(problems, {
        rule: "service-names",
        file: where.file,
        line: where.line,
        evidence: where.text,
        message: `Compose service "${service}" is not defined in ${PROD_COMPOSE} or ${DEV_COMPOSE}`,
      });
    }
  }

  const documented = new Set(
    topologyRows(runbookLines).map((row) => row.service),
  );
  for (const service of prodServices.keys()) {
    if (!documented.has(service)) {
      fail(problems, {
        rule: "service-names",
        file: RUNBOOK,
        line: null,
        evidence: service,
        message: `service "${service}" from ${PROD_COMPOSE} is missing from the shipped-topology table`,
      });
    }
  }

  return {
    problems,
    detail: `${referenced.size} service references, ${documented.size} topology rows`,
  };
}

function checkImageNames({ docFiles, prodServices }, readFile) {
  const problems = [];
  const composeImages = [];

  for (const service of prodServices.values()) {
    if (!service.image || !service.image.includes("${RUSTCHAT_IMAGE_PREFIX")) {
      continue;
    }
    const match = /^\$\{RUSTCHAT_IMAGE_PREFIX:-([^}]+)\}-([a-z][a-z0-9-]*):/.exec(
      service.image,
    );
    if (!match) {
      fail(problems, {
        rule: "image-names",
        file: PROD_COMPOSE,
        line: null,
        evidence: service.image,
        message: `service "${service.name}" image does not follow the published-image expression`,
      });
      continue;
    }
    composeImages.push(`${match[1]}-${match[2]}`);
  }

  for (const expected of CANONICAL_IMAGES) {
    if (!composeImages.includes(expected)) {
      fail(problems, {
        rule: "image-names",
        file: PROD_COMPOSE,
        line: null,
        evidence: expected,
        message: `${PROD_COMPOSE} does not reference the published image "${expected}"`,
      });
    }
  }
  for (const name of composeImages) {
    if (!CANONICAL_IMAGES.includes(name)) {
      fail(problems, {
        rule: "image-names",
        file: PROD_COMPOSE,
        line: null,
        evidence: name,
        message: `${PROD_COMPOSE} references "${name}", which is not a documented published image`,
      });
    }
  }

  const documented = [];
  for (const relPath of docFiles) {
    for (const ref of documentedImageNames(readFile(relPath))) {
      documented.push({ ...ref, file: relPath });
    }
  }
  const documentedSet = new Set(documented.map((ref) => ref.name));

  for (const expected of CANONICAL_IMAGES) {
    if (!documentedSet.has(expected)) {
      fail(problems, {
        rule: "image-names",
        file: RUNBOOK,
        line: null,
        evidence: expected,
        message: `published image "${expected}" is not documented in any production doc`,
      });
    }
  }
  for (const ref of documented) {
    if (!CANONICAL_IMAGES.includes(ref.name)) {
      fail(problems, {
        rule: "image-names",
        file: ref.file,
        line: ref.line,
        evidence: ref.name,
        message: `documented image "${ref.name}" does not match the Compose image expression`,
      });
    }
  }

  return {
    problems,
    detail: `${composeImages.length} Compose image(s), ${documentedSet.size} documented`,
  };
}

function checkImageVersion({ docFiles, prodServices, version }, readFile) {
  const problems = [];
  const versions = [];

  for (const service of prodServices.values()) {
    if (!service.image || !service.image.includes("${RUSTCHAT_IMAGE_PREFIX")) {
      continue;
    }
    const match = /^\$\{RUSTCHAT_IMAGE_PREFIX:-[^}]+\}-[a-z][a-z0-9-]*:\$\{RUSTCHAT_VERSION:-([^}]+)\}$/.exec(
      service.image,
    );
    if (!match) {
      fail(problems, {
        rule: "image-version",
        file: PROD_COMPOSE,
        line: null,
        evidence: service.image,
        message: `service "${service.name}" does not use the published-image expression with a RUSTCHAT_VERSION default`,
      });
      continue;
    }
    versions.push({
      value: match[1],
      file: PROD_COMPOSE,
      line: null,
      evidence: service.image,
    });
  }

  for (const relPath of docFiles) {
    const text = readFile(relPath);
    for (const match of text.matchAll(/\$\{RUSTCHAT_VERSION:-([^}]+)\}/g)) {
      // `<VERSION>` is the documentation placeholder for the repository
      // VERSION file (deployment.md and the admin installation guide use it);
      // it is equivalent to the current value, not a free pass.
      const value = match[1] === "<VERSION>" ? version : match[1];
      versions.push({
        value,
        file: relPath,
        line: lineNumberAt(text, match.index),
        evidence: match[0],
      });
    }
  }

  for (const entry of versions) {
    if (entry.value !== version) {
      fail(problems, {
        rule: "image-version",
        file: entry.file,
        line: entry.line,
        evidence: entry.evidence,
        message: `RUSTCHAT_VERSION default "${entry.value}" does not match ${VERSION_FILE} ("${version}")`,
      });
    }
  }

  return {
    problems,
    detail: `${versions.length} version default(s), ${VERSION_FILE} ${version}`,
  };
}

const FORBIDDEN_PORTS = [3000, 9000, 5432, 6379];

const ALLOWED_PORT_CONTEXT =
  /\binternal\b|\bcontainer\b|not published|no host port|compose network|loopback|docker-compose\.yml|dev-compose|development (?:compose|stack|file|environment)|for debugging|address already in use|\bexec\b/i;

function portContextAllows(lines, index) {
  if (ALLOWED_PORT_CONTEXT.test(lines[index])) {
    return true;
  }
  // Look at the command/comment lines immediately above the match, stopping at
  // a blank line or a table separator so a stale value in a table row cannot
  // borrow context from a neighbouring row.
  for (let cursor = index - 1; cursor >= 0 && cursor >= index - 4; cursor -= 1) {
    if (!lines[cursor].trim()) {
      break;
    }
    if (ALLOWED_PORT_CONTEXT.test(lines[cursor])) {
      return true;
    }
  }
  return false;
}

function checkPublishedPorts({ portFiles, publishedHostPorts }) {
  const problems = [];
  const runbookLines = read(RUNBOOK).split(/\r?\n/);

  for (const port of [8080, 8443]) {
    if (!publishedHostPorts.has(port)) {
      fail(problems, {
        rule: "published-ports",
        file: PROD_COMPOSE,
        line: null,
        evidence: String(port),
        message: `the runbook documents host port ${port}, but ${PROD_COMPOSE} does not publish it`,
      });
    }
  }

  for (const row of topologyRows(runbookLines)) {
    for (const match of row.published.matchAll(
      /(\d+)\s*:\s*(\d+)(?:\/(tcp|udp))?/g,
    )) {
      const hostPort = Number(match[1]);
      if (!publishedHostPorts.has(hostPort)) {
        fail(problems, {
          rule: "published-ports",
          file: RUNBOOK,
          line: row.line,
          evidence: row.text,
          message: `topology table documents host port ${hostPort} for "${row.service}", but ${PROD_COMPOSE} does not publish it`,
        });
      }
    }
  }

  const runbookText = runbookLines.join("\n");
  if (!/\b8080:8080\b/.test(runbookText)) {
    fail(problems, {
      rule: "published-ports",
      file: RUNBOOK,
      line: null,
      evidence: "8080:8080",
      message: `the runbook does not document the frontend publish "8080:8080"`,
    });
  }
  for (const protocol of ["tcp", "udp"]) {
    if (!new RegExp(`\\b8443/${protocol}\\b`).test(runbookText)) {
      fail(problems, {
        rule: "published-ports",
        file: RUNBOOK,
        line: null,
        evidence: `8443/${protocol}`,
        message: `the runbook does not document the calls publish "8443/${protocol}"`,
      });
    }
  }

  const forbiddenPatterns = FORBIDDEN_PORTS.flatMap((port) => [
    new RegExp(
      `(?:localhost|127\\.0\\.0\\.1|0\\.0\\.0\\.0|\\[::1\\])\\s*:\\s*${port}\\b`,
      "g",
    ),
    new RegExp(`\\b${port}\\s*:\\s*${port}\\b`, "g"),
    new RegExp(`-p\\s+(?:[\\d.]+:)?${port}:`, "g"),
  ]);

  for (const relPath of portFiles) {
    const lines = read(relPath).split(/\r?\n/);
    lines.forEach((line, index) => {
      for (const pattern of forbiddenPatterns) {
        pattern.lastIndex = 0;
        const match = pattern.exec(line);
        if (!match) {
          continue;
        }
        if (portContextAllows(lines, index)) {
          continue;
        }
        fail(problems, {
          rule: "published-ports",
          file: relPath,
          line: index + 1,
          evidence: line,
          message: `"${match[0]}" presents a non-published container port as a host endpoint (allowed only with explicit internal/container context)`,
        });
      }
    });
  }

  return {
    problems,
    detail: `${portFiles.length} documents; ${[...publishedHostPorts].sort((a, b) => a - b).join(", ")} published by ${PROD_COMPOSE}`,
  };
}

function checkRequiredEnv({ prodText, runbookText }) {
  const problems = [];
  const recipe = extractEnvRecipe(runbookText);
  const required = new Set(
    [...prodText.matchAll(/\$\{([A-Z][A-Z0-9_]+):\?/g)].map((match) => match[1]),
  );

  if (!recipe.found) {
    fail(problems, {
      rule: "required-env",
      file: RUNBOOK,
      line: null,
      evidence: "cat > .env << EOF",
      message: "first-time .env recipe block was not found",
    });
    return { problems, detail: "recipe not found" };
  }

  for (const variable of required) {
    if (!recipe.vars.has(variable)) {
      fail(problems, {
        rule: "required-env",
        file: RUNBOOK,
        line: recipe.line,
        evidence: variable,
        message: `required variable "${variable}" from ${PROD_COMPOSE} (\${VAR:?}) is missing from the first-time .env recipe`,
      });
    }
  }

  return {
    problems,
    detail: `${recipe.vars.size} recipe variables, ${required.size} required`,
  };
}

function checkEnvExample({ runbookText, envExample }) {
  const problems = [];
  const recipe = extractEnvRecipe(runbookText);
  if (!recipe.found) {
    return { problems, detail: "recipe not found" };
  }
  const documented = new Set(
    [...envExample.matchAll(/^#?\s*([A-Z][A-Z0-9_]*)=/gm)].map((match) => match[1]),
  );

  for (const variable of recipe.vars) {
    if (variable.startsWith("RUSTCHAT_") && !documented.has(variable)) {
      fail(problems, {
        rule: "env-example",
        file: ENV_EXAMPLE,
        line: recipe.line,
        evidence: variable,
        message: `the runbook .env recipe sets "${variable}", but ${ENV_EXAMPLE} does not document it`,
      });
    }
  }

  return {
    problems,
    detail: `${[...recipe.vars].filter((v) => v.startsWith("RUSTCHAT_")).length} RUSTCHAT_* variables`,
  };
}

function checkEnvForwarding(prodText, envExample) {
  const problems = [];
  const documented = [
    ...new Set(
      [...envExample.matchAll(/^#?\s*([A-Z][A-Z0-9_]*)=/gm)].map(
        (match) => match[1],
      ),
    ),
  ].sort();
  // A variable mentioned only in a YAML comment is not forwarded to a container.
  const composeBody = prodText
    .split(/\r?\n/)
    .filter((line) => !line.trimStart().startsWith("#"))
    .join("\n");

  for (const variable of documented) {
    const forwarded = new RegExp(
      `(^|[^A-Z0-9_])${variable}([^A-Z0-9_]|$)`,
    ).test(composeBody);
    if (forwarded) {
      continue;
    }
    const line =
      envExample
        .split(/\r?\n/)
        .findIndex((text) =>
          new RegExp(`^#?\\s*${variable}=`).test(text),
        ) + 1;
    fail(problems, {
      rule: "env-forwarded",
      file: ENV_EXAMPLE,
      line,
      evidence: variable,
      message: `${variable} is documented here but not forwarded by ${PROD_COMPOSE}; setting it in .env would be silently ignored`,
    });
  }

  return {
    problems,
    detail: `${documented.length} documented variables forwarded`,
  };
}

function checkProdBuild({ docFiles, prodServices }, readFile) {
  const problems = [];
  for (const service of prodServices.values()) {
    if (service.build) {
      fail(problems, {
        rule: "prod-build",
        file: PROD_COMPOSE,
        line: null,
        evidence: service.name,
        message: `service "${service.name}" defines a build section; the production file must run published images`,
      });
    }
  }
  for (const relPath of docFiles) {
    for (const { text, line } of logicalLines(readFile(relPath))) {
      // Require an actual `docker compose` invocation. Prose that mentions
      // `docker-compose.prod.yml` and `--build` in the same sentence ("never
      // pass --build") is not a command and must not fail.
      if (
        !text.includes("docker compose") ||
        !text.includes(PROD_COMPOSE) ||
        !/--build\b/.test(text)
      ) {
        continue;
      }
      fail(problems, {
        rule: "prod-build",
        file: relPath,
        line,
        evidence: text,
        message: `${PROD_COMPOSE} has no build sections; remove --build from this command`,
      });
    }
  }
  return { problems, detail: "no --build for the production Compose file" };
}

const PROTECTED_METRIC_ENDPOINT = /\/api\/v1\/health\/(?:metrics|stats)\b/;
const METRICS_BEARER_HEADER =
  /Authorization:\s*Bearer\s+\$\{?RUSTCHAT_METRICS_TOKEN\}?/;

function checkMetricsAuth({ docFiles }, readFile) {
  const problems = [];
  let examples = 0;
  for (const relPath of docFiles) {
    for (const { text, line } of logicalLines(readFile(relPath))) {
      if (!/\bcurl\b/.test(text) || !PROTECTED_METRIC_ENDPOINT.test(text)) {
        continue;
      }
      examples += 1;
      if (!METRICS_BEARER_HEADER.test(text)) {
        fail(problems, {
          rule: "metrics-auth",
          file: relPath,
          line,
          evidence: text,
          message:
            "curl example for a token-gated metrics/stats endpoint is missing the Authorization: Bearer $RUSTCHAT_METRICS_TOKEN header",
        });
      }
    }
  }
  return { problems, detail: `${examples} token-gated curl example(s)` };
}

const STALE_IDENTIFIERS = [
  {
    pattern: /\brustchat_backend\b/,
    message:
      "retired production upstream \"rustchat_backend\" (the supported upstream is the frontend)",
  },
  {
    pattern: /systemctl\s+restart\s+rustchat\b/,
    message:
      "stale systemd command; no rustchat unit ships (the bare-metal appendix is unsupported)",
  },
  {
    pattern: /\bws_handler\b/,
    message:
      "stale ws_handler span filter; logs carry the http.request span with request_id/matched_path",
  },
  {
    pattern: /^\s*version:\s*['"]?3(?:\.\d+)?['"]?\s*$/,
    message:
      "obsolete Compose version key in a reverse-proxy example; Compose ignores it",
  },
  {
    pattern: /status\s*=~\s*["']5\.\./,
    message:
      "stale status=~\"5..\" selector; the status label is the class (5xx)",
  },
  {
    pattern: /(?<!metrics_)\bpath\s*=/,
    message:
      "stale path= metric label selector; the route label is the matched template",
  },
];

function checkStaleIdentifiers({ docFiles }, readFile) {
  const problems = [];
  for (const relPath of docFiles) {
    const lines = readFile(relPath).split(/\r?\n/);
    lines.forEach((line, index) => {
      for (const rule of STALE_IDENTIFIERS) {
        if (!rule.pattern.test(line)) {
          continue;
        }
        fail(problems, {
          rule: "stale-ids",
          file: relPath,
          line: index + 1,
          evidence: line,
          message: rule.message,
        });
      }
    });
  }
  return { problems, detail: `${docFiles.length} documents` };
}

function checkKubernetesNotice({ installation }) {
  const problems = [];
  const notices = [
    {
      pattern: /Kubernetes[^\n]*not officially supported/i,
      message:
        "docs/admin/installation.md must keep stating that Kubernetes is not officially supported",
    },
    {
      pattern: /no Helm chart or Kubernetes\s+manifests are published here/i,
      message:
        "docs/admin/installation.md must keep stating that no Helm chart or Kubernetes manifests are published",
    },
  ];

  for (const notice of notices) {
    if (!notice.pattern.test(installation)) {
      fail(problems, {
        rule: "k8s-notice",
        file: INSTALLATION,
        line: null,
        evidence: notice.pattern.source,
        message: notice.message,
      });
    }
  }

  return { problems, detail: "Kubernetes-unsupported notice present" };
}

// --- Main ------------------------------------------------------------------

function collectAdminDocs() {
  const root = path.resolve(repoRoot, ADMIN_DIR);
  const files = [];
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const absPath = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(absPath);
      } else if (entry.name.endsWith(".md")) {
        files.push(path.relative(repoRoot, absPath));
      }
    }
  };
  walk(root);
  return files.sort();
}

function main() {
  let prodText;
  let devText;
  let runbookText;
  let envExample;
  let version;
  let installation;

  let prodServices;
  let devServices;
  try {
    prodText = read(PROD_COMPOSE);
    devText = read(DEV_COMPOSE);
    runbookText = read(RUNBOOK);
    envExample = read(ENV_EXAMPLE);
    version = read(VERSION_FILE).trim();
    installation = read(INSTALLATION);
    prodServices = parseCompose(prodText, PROD_COMPOSE);
    devServices = parseCompose(devText, DEV_COMPOSE);
  } catch (error) {
    console.error(`FAIL: ${error.message}`);
    console.error("docs:check-runbook FAIL (missing or unsupported deployment input)");
    process.exit(1);
  }

  const publishedHostPorts = new Set();
  for (const service of prodServices.values()) {
    for (const entry of service.ports) {
      const mapping = parsePortMapping(entry);
      if (mapping) {
        publishedHostPorts.add(mapping.host);
      }
    }
  }

  const docFiles = [...PORT_DOCS, ...collectAdminDocs()];
  const context = {
    prodText,
    runbookText,
    envExample,
    version,
    prodServices,
    devServices,
    publishedHostPorts,
    installation,
    docFiles,
    portFiles: PORT_DOCS,
  };

  const checks = [
    [
      "service-names",
      "Compose service references",
      (ctx) => checkServiceNames(ctx, read),
    ],
    [
      "image-names",
      "published image names",
      (ctx) => checkImageNames(ctx, read),
    ],
    [
      "image-version",
      "RUSTCHAT_VERSION defaults",
      (ctx) => checkImageVersion(ctx, read),
    ],
    [
      "published-ports",
      "published production ports",
      checkPublishedPorts,
    ],
    ["required-env", "first-time .env recipe coverage", checkRequiredEnv],
    ["env-example", ".env.example coverage", checkEnvExample],
    [
      "env-forwarded",
      ".env.example variables forwarded by Compose",
      (ctx) => checkEnvForwarding(ctx.prodText, ctx.envExample),
    ],
    [
      "prod-build",
      "no --build for the prod Compose file",
      (ctx) => checkProdBuild(ctx, read),
    ],
    [
      "stale-ids",
      "stale production identifiers",
      (ctx) => checkStaleIdentifiers(ctx, read),
    ],
    ["k8s-notice", "Kubernetes-unsupported notice", checkKubernetesNotice],
    [
      "metrics-auth",
      "token-gated metrics curl examples",
      (ctx) => checkMetricsAuth(ctx, read),
    ],
  ];

  let failedChecks = 0;
  let problemCount = 0;

  for (const [name, title, run] of checks) {
    const { problems, detail } = run(context);
    if (problems.length === 0) {
      console.log(`PASS: ${name} — ${title}${detail ? ` (${detail})` : ""}`);
      continue;
    }
    failedChecks += 1;
    problemCount += problems.length;
    console.error(`FAIL: ${name} — ${title}`);
    for (const problem of problems) {
      console.error(`  - ${problem}`);
    }
  }

  for (const entry of ALLOWLIST) {
    if (appliedAllowlist.has(entry)) {
      console.log(`NOTE: allowlisted ${entry.rule} in ${entry.file}: ${entry.reason}`);
    } else {
      console.warn(
        `NOTE: allowlist entry for ${entry.rule} in ${entry.file} did not apply; remove it if the underlying issue is fixed.`,
      );
    }
  }

  if (failedChecks > 0) {
    console.error(
      `docs:check-runbook FAIL (${failedChecks} of ${checks.length} checks, ${problemCount} problem(s))`,
    );
    process.exit(1);
  }

  console.log(
    `docs:check-runbook PASS (${checks.length} checks, ${docFiles.length} documents)`,
  );
}

main();
