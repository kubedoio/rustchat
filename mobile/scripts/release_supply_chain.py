#!/usr/bin/env python3
"""Release SBOM (CycloneDX 1.6), SHA-256 checksums, SLSA v1 provenance, and cosign wrapper.

Stdlib only. Outputs are deterministic: components, subjects, and keys are sorted and
timestamps/UUIDs come only from input content (no wall clock or random serialNumber).
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import tomllib
import urllib.parse
import uuid
from pathlib import Path

REPO_ROOT_DEFAULT = Path(__file__).resolve().parents[2]
BUILD_TYPE = "https://rustchat.kubedo.io/buildTypes/mobile-release/v1"
DEFAULT_BUILDER_ID = "https://github.com/kubedoio/rustchat/.github/workflows/mobile-ci.yml"
DEFAULT_SOURCE_URI = "https://github.com/kubedoio/rustchat"
IN_TOTO_STATEMENT_V1 = "https://in-toto.io/Statement/v1"
SLSA_PROVENANCE_V1 = "https://slsa.dev/provenance/v1"
FORBIDDEN_SUFFIXES = {".p8", ".p12", ".pem", ".key", ".keystore", ".jks"}
FORBIDDEN_DIR_NAMES = {"secrets", ".secrets"}
ALLOWED_COMPONENT_TYPES = {"library", "application", "framework"}
GIT_SHA_RE = re.compile(r"^[0-9a-fA-F]{40}$")
PARAM_KEY_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_.-]*$")
RFC3339_RE = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})$")


class SupplyChainError(Exception):
    def __init__(self, message: str, exit_code: int = 1):
        super().__init__(message)
        self.exit_code = exit_code


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while True:
            chunk = handle.read(1024 * 1024)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def has_control_chars(text: str) -> bool:
    return any(ord(ch) < 32 or ord(ch) == 127 for ch in text)


def check_safe_basename(name: str) -> None:
    if not name or name in (".", "..") or "\\" in name or has_control_chars(name):
        raise SupplyChainError("refusing unsafe artifact basename (control characters or path separators)")


def _parts_or_suffix_forbidden(parts: tuple[str, ...], suffix: str) -> bool:
    return suffix.lower() in FORBIDDEN_SUFFIXES or any(
        part.lower() in FORBIDDEN_DIR_NAMES for part in parts
    )


def check_artifact_path(raw_path: str | os.PathLike[str]) -> Path:
    path = Path(raw_path)
    if _parts_or_suffix_forbidden(path.parts, path.suffix):
        raise SupplyChainError("refusing key/secret file extension or secrets directory in artifact path")
    if path.is_symlink():
        raise SupplyChainError("refusing symbolic link artifact")
    try:
        resolved = path.resolve(strict=True)
    except (OSError, RuntimeError) as exc:
        raise SupplyChainError("artifact is not an existing regular file") from exc
    if _parts_or_suffix_forbidden(resolved.parts, resolved.suffix):
        raise SupplyChainError("refusing artifact resolving to a key/secret path or secrets directory")
    st = resolved.stat()
    if st.st_nlink > 1:
        raise SupplyChainError("refusing hardlinked artifact (link count > 1)")
    if not resolved.is_file():
        raise SupplyChainError("artifact is not an existing regular file")
    return resolved


def check_output_path(raw_path: str | os.PathLike[str]) -> Path:
    path = Path(raw_path)
    if not path.name or _parts_or_suffix_forbidden(path.parts, path.suffix):
        raise SupplyChainError("refusing --output path with key/secret suffix or inside a secrets directory")
    if path.is_symlink():
        raise SupplyChainError("refusing symbolic link --output path")
    try:
        parent = path.parent.resolve()
    except (OSError, RuntimeError) as exc:
        raise SupplyChainError("cannot resolve --output parent directory") from exc
    resolved = parent / path.name
    if _parts_or_suffix_forbidden(resolved.parts, resolved.suffix):
        raise SupplyChainError("refusing --output path resolving inside a secrets directory")
    return resolved


def write_text_atomic(output: Path, content: str) -> None:
    output = check_output_path(output)
    output.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=f".{output.name}.", dir=str(output.parent))
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(content)
        os.replace(tmp_name, output)
    except BaseException:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass
        raise


def workspace_version(repo_root: Path) -> str:
    cargo_toml = repo_root / "mobile" / "Cargo.toml"
    try:
        data = tomllib.loads(cargo_toml.read_text(encoding="utf-8"))
        version = data.get("workspace", {}).get("package", {}).get("version")
        if not version:
            version = data.get("package", {}).get("version")
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise SupplyChainError(f"cannot read workspace version from {cargo_toml}") from exc
    if not version or not isinstance(version, str):
        raise SupplyChainError(f"workspace package version missing in {cargo_toml}")
    return version


def cargo_purl(name: str, version: str) -> str:
    return f"pkg:cargo/{urllib.parse.quote(name, safe='')}@{urllib.parse.quote(version, safe='')}"


def maven_purl(group: str, name: str, version: str) -> str:
    return (
        f"pkg:maven/{urllib.parse.quote(group, safe='')}/"
        f"{urllib.parse.quote(name, safe='')}@{urllib.parse.quote(version, safe='')}"
    )


def parse_maven_line(line: str, source: str) -> tuple[str, dict] | None:
    text = line.strip()
    if not text or text.startswith("project :") or text == "project":
        return None
    if text.startswith("{"):
        try:
            comp = json.loads(text)
        except json.JSONDecodeError as exc:
            raise SupplyChainError(f"invalid component JSON in {source}") from exc
        if not isinstance(comp, dict):
            raise SupplyChainError(f"component JSON must be an object in {source}")
        ctype = comp.get("type", "library")
        if not isinstance(ctype, str) or ctype not in ALLOWED_COMPONENT_TYPES:
            raise SupplyChainError(f"invalid component type in {source} (allowed: library, application, framework)")
        for field in ("bom-ref", "purl", "group", "name", "version"):
            if field in comp and comp[field] is not None:
                value = comp[field]
                if not isinstance(value, str) or has_control_chars(value):
                    raise SupplyChainError(f"invalid or non-string {field} in component JSON in {source}")
        if not isinstance(comp.get("name"), str) or not comp["name"]:
            raise SupplyChainError(f"component JSON needs a non-empty string name in {source}")
        bom_ref = comp.get("bom-ref") or comp.get("purl")
        if not bom_ref and comp.get("group") and comp.get("version"):
            bom_ref = maven_purl(comp["group"], comp["name"], comp["version"])
        if not isinstance(bom_ref, str) or not bom_ref or has_control_chars(bom_ref):
            raise SupplyChainError(f"component JSON needs clean string bom-ref or purl in {source}")
        normalized = dict(comp)
        normalized["type"] = ctype
        normalized["bom-ref"] = bom_ref
        return bom_ref, normalized

    parts = text.split(":")
    if len(parts) != 3 or any(not p or has_control_chars(p) or any(ch.isspace() for ch in p) for p in parts):
        raise SupplyChainError(f"invalid Maven coordinate {text!r} in {source} (expected group:name:version)")
    group, name, version = parts
    version = version.split("@", 1)[0]
    if not version:
        raise SupplyChainError(f"empty Maven version in {source}")
    purl = maven_purl(group, name, version)
    return purl, {
        "type": "library",
        "bom-ref": purl,
        "group": group,
        "name": name,
        "version": version,
        "purl": purl,
    }


def load_maven_components(files: list[str]) -> dict[str, dict]:
    by_ref: dict[str, dict] = {}
    for raw_file in files:
        path = Path(raw_file)
        try:
            lines = path.read_text(encoding="utf-8").splitlines()
        except OSError as exc:
            raise SupplyChainError(f"cannot read Maven deps file {path}") from exc
        for line in lines:
            parsed = parse_maven_line(line, str(path))
            if parsed is None:
                continue
            ref, comp = parsed
            if ref in by_ref and json.dumps(by_ref[ref], sort_keys=True) != json.dumps(comp, sort_keys=True):
                # Deterministic tie-break independent of input file/line order.
                if json.dumps(comp, sort_keys=True) < json.dumps(by_ref[ref], sort_keys=True):
                    by_ref[ref] = comp
            else:
                by_ref[ref] = comp
    return by_ref


def cargo_third_party(repo_root: Path, cargo_bin: str) -> tuple[dict[str, dict], list[dict]]:
    mobile_dir = repo_root / "mobile"
    manifest = mobile_dir / "Cargo.toml"
    cmd = [cargo_bin, "metadata", "--format-version", "1", "--locked", "--manifest-path", str(manifest)]
    try:
        proc = subprocess.run(cmd, cwd=str(mobile_dir), capture_output=True, text=True, timeout=180)
    except FileNotFoundError as exc:
        raise SupplyChainError(f"cargo executable not found: {cargo_bin}") from exc
    except subprocess.TimeoutExpired as exc:
        raise SupplyChainError("cargo metadata timed out") from exc
    if proc.returncode != 0:
        raise SupplyChainError(f"cargo metadata failed with exit {proc.returncode}: {proc.stderr[-400:].strip()}")
    try:
        metadata = json.loads(proc.stdout)
    except json.JSONDecodeError as exc:
        raise SupplyChainError("cargo metadata returned invalid JSON") from exc

    packages = {p["id"]: p for p in metadata.get("packages", [])}
    workspace_ids = set(metadata.get("workspace_members", []))
    if not workspace_ids:
        workspace_ids = {
            p["id"] for p in packages.values()
            if Path(p.get("manifest_path", "")).parent.name in ("core", "ffi")
        }
    nodes = {n["id"]: n.get("dependencies", []) for n in metadata.get("resolve", {}).get("nodes", [])}

    reachable: set[str] = set(workspace_ids)
    queue = list(workspace_ids)
    while queue:
        current = queue.pop()
        for dep_id in nodes.get(current, []):
            if dep_id not in reachable:
                reachable.add(dep_id)
                queue.append(dep_id)

    id_to_bom_ref: dict[str, str] = {}
    components: dict[str, dict] = {}
    for pkg_id in sorted(reachable):
        if pkg_id in workspace_ids or pkg_id not in packages:
            continue
        pkg = packages[pkg_id]
        ref = cargo_purl(pkg["name"], pkg["version"])
        comp = {
            "type": "library",
            "bom-ref": ref,
            "name": pkg["name"],
            "version": pkg["version"],
            "purl": ref,
        }
        if pkg.get("license"):
            comp["licenses"] = [{"license": {"name": str(pkg["license"])}}]
        components[ref] = comp
        id_to_bom_ref[pkg_id] = ref

    dependencies = []
    for pkg_id, ref in sorted(id_to_bom_ref.items(), key=lambda item: item[1]):
        depends_on = sorted({id_to_bom_ref[d] for d in nodes.get(pkg_id, []) if d in id_to_bom_ref})
        dependencies.append({"ref": ref, "dependsOn": depends_on})
    return components, dependencies


SBOM_VERSION_RE = re.compile(r"^[A-Za-z0-9.+-]{1,64}$")


def build_sbom(args: argparse.Namespace) -> dict:
    repo_root = Path(args.repo_root).resolve() if args.repo_root else REPO_ROOT_DEFAULT
    version = getattr(args, "version", None) or workspace_version(repo_root)
    if not SBOM_VERSION_RE.fullmatch(version):
        raise SupplyChainError(f"invalid SBOM version {version!r}")
    meta_component = {
        "type": "application",
        "bom-ref": f"rustchat-lite@{version}",
        "name": "rustchat-lite",
        "version": version,
    }

    components: dict[str, dict] = {}
    dependencies: list[dict] = []
    if not args.skip_cargo:
        components, dependencies = cargo_third_party(repo_root, args.cargo_bin)
    for ref, comp in load_maven_components(args.maven_deps_file).items():
        if ref in components and components[ref] != comp:
            raise SupplyChainError(f"conflicting component definitions for bom-ref {ref}")
        components[ref] = comp

    for raw_artifact in args.artifact:
        artifact = check_artifact_path(raw_artifact)
        check_safe_basename(artifact.name)
        digest = sha256_file(artifact)
        ref = f"{artifact.name}@sha256:{digest}"
        components[ref] = {
            "type": "file",
            "bom-ref": ref,
            "name": artifact.name,
            "hashes": [{"alg": "SHA-256", "content": digest}],
        }

    refs = set(components)
    for entry in dependencies:
        if entry["ref"] not in refs or any(dep not in refs for dep in entry["dependsOn"]):
            raise SupplyChainError("internal dependency graph integrity error")

    bom = {
        "$schema": "http://cyclonedx.org/schema/bom-1.6.schema.json",
        "bomFormat": "CycloneDX",
        "specVersion": "1.6",
        "version": 1,
        "metadata": {"component": meta_component},
        "components": sorted(components.values(), key=lambda c: c["bom-ref"]),
        "dependencies": sorted(dependencies, key=lambda d: d["ref"]),
    }
    canonical = json.dumps(bom, sort_keys=True, separators=(",", ":"), ensure_ascii=True)
    bom["serialNumber"] = f"urn:uuid:{uuid.uuid5(uuid.NAMESPACE_URL, canonical)}"
    return bom


def build_provenance(args: argparse.Namespace) -> dict:
    if not args.builder_id or not args.builder_id.strip():
        raise SupplyChainError("--builder-id must be non-empty")
    if not GIT_SHA_RE.fullmatch(args.source_digest):
        raise SupplyChainError("--source-digest must be a 40-character git commit SHA (hex)")

    parameters: dict[str, str] = {}
    for pair in args.parameter:
        if "=" not in pair:
            raise SupplyChainError(f"--parameter expects key=value, got {pair!r}")
        key, value = pair.split("=", 1)
        if not PARAM_KEY_RE.fullmatch(key):
            raise SupplyChainError(f"invalid --parameter key {key!r}")
        if key in parameters:
            raise SupplyChainError(f"duplicate --parameter key {key!r}")
        parameters[key] = value

    for label, ts in (("--started-on", args.started_on), ("--finished-on", args.finished_on)):
        if ts is not None and not RFC3339_RE.fullmatch(ts):
            raise SupplyChainError(f"{label} must be an RFC3339 timestamp such as 2026-12-31T12:00:00Z")

    paths = [check_artifact_path(p) for p in args.artifact]
    for p in paths:
        check_safe_basename(p.name)
    names = [p.name for p in paths]
    if len(names) != len(set(names)):
        raise SupplyChainError("artifact basenames must be unique for provenance subject")
    subject = [
        {"name": p.name, "digest": {"sha256": sha256_file(p)}}
        for p in sorted(paths, key=lambda item: item.name)
    ]

    external_parameters: dict[str, object] = {
        "sourceUri": args.source_uri,
        "sourceDigest": args.source_digest.lower(),
    }
    for key, value in sorted(parameters.items()):
        if key in external_parameters or key == "entryPoint":
            raise SupplyChainError(f"--parameter key {key!r} collides with a reserved provenance field")
        external_parameters[key] = value
    if args.entry_point is not None:
        external_parameters["entryPoint"] = args.entry_point

    metadata: dict[str, str] = {}
    if args.invocation_id is not None:
        metadata["invocationId"] = args.invocation_id
    if args.started_on is not None:
        metadata["startedOn"] = args.started_on
    if args.finished_on is not None:
        metadata["finishedOn"] = args.finished_on

    run_details: dict[str, object] = {"builder": {"id": args.builder_id}}
    if metadata:
        run_details["metadata"] = metadata

    return {
        "_type": IN_TOTO_STATEMENT_V1,
        "subject": subject,
        "predicateType": SLSA_PROVENANCE_V1,
        "predicate": {
            "buildDefinition": {
                "buildType": BUILD_TYPE,
                "externalParameters": external_parameters,
                "resolvedDependencies": [
                    {"uri": args.source_uri, "digest": {"gitCommit": args.source_digest.lower()}}
                ],
            },
            "runDetails": run_details,
        },
    }


def run_sign(args: argparse.Namespace) -> int:
    if args.oci:
        target = args.artifact
        if not target or any(ch.isspace() for ch in target) or has_control_chars(target) or target.startswith("-----BEGIN"):
            raise SupplyChainError("--oci requires a non-empty OCI reference argument without whitespace", exit_code=2)
    else:
        target = str(check_artifact_path(args.artifact))
    if args.key and args.key.lstrip().startswith("-----BEGIN"):
        raise SupplyChainError("refusing inline PEM/private key material in --key; pass a file path or KMS URI", exit_code=2)
    if not args.keyless and not args.key:
        raise SupplyChainError("provide --key <file-or-kms-uri> or --keyless", exit_code=2)
    if args.key and "://" not in args.key and not Path(args.key).is_file():
        raise SupplyChainError("--key file does not exist", exit_code=2)
    for out_path in (args.output_signature, args.bundle):
        if out_path:
            check_output_path(out_path)

    cmd = [args.cosign_bin, "sign" if args.oci else "sign-blob", "--yes"]
    if args.key:
        cmd += ["--key", args.key]
    if args.output_signature:
        cmd += ["--output-signature", args.output_signature]
    if args.bundle:
        cmd += ["--bundle", args.bundle]
    cmd.append(target)

    try:
        proc = subprocess.run(cmd, shell=False, capture_output=True, text=True, timeout=300)
    except FileNotFoundError as exc:
        raise SupplyChainError("cosign executable not found", exit_code=2) from exc
    except OSError as exc:
        raise SupplyChainError("cannot execute cosign binary", exit_code=2) from exc
    except subprocess.TimeoutExpired as exc:
        raise SupplyChainError("cosign timed out", exit_code=1) from exc

    if proc.returncode != 0:
        raise SupplyChainError(f"cosign failed with exit code {proc.returncode}", exit_code=1)
    for expected in (args.output_signature, args.bundle):
        if expected and not Path(expected).is_file():
            raise SupplyChainError("cosign reported success but did not create an expected output file")
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    sbom = sub.add_parser("sbom", help="Generate deterministic CycloneDX 1.6 SBOM")
    sbom.add_argument("--repo-root", help="Repository root (default: inferred from script path)")
    sbom.add_argument("--output", required=True, help="Output CycloneDX JSON path")
    sbom.add_argument("--version", help="Override SBOM metadata component version (default: mobile/Cargo.toml workspace version)")
    sbom.add_argument("--maven-deps-file", action="append", default=[], help="Maven group:name:version lines file (repeatable)")
    sbom.add_argument("--artifact", action="extend", nargs="+", default=[], help="Release binary file(s) to include with SHA-256")
    sbom.add_argument("--skip-cargo", action="store_true", help="Skip cargo metadata (Maven/artifact-only or empty SBOM)")
    sbom.add_argument("--cargo-bin", default="cargo", help="cargo executable (default: cargo)")

    hashes = sub.add_parser("hashes", help="Write sorted sha256sum-compatible checksum file")
    hashes.add_argument("--output", required=True, help="Output sha256sums.txt path")
    hashes.add_argument("--artifacts", nargs="*", default=[], help="Artifact files")
    hashes.add_argument("files", nargs="*", help="Artifact files (positional alternative)")

    prov = sub.add_parser("provenance", help="Write SLSA Provenance v1 in-toto Statement v1 JSON")
    prov.add_argument("--output", required=True)
    prov.add_argument("--artifact", action="extend", nargs="+", required=True)
    prov.add_argument("--builder-id", default=DEFAULT_BUILDER_ID)
    prov.add_argument("--source-uri", default=DEFAULT_SOURCE_URI)
    prov.add_argument("--source-digest", required=True)
    prov.add_argument("--invocation-id")
    prov.add_argument("--entry-point")
    prov.add_argument("--parameter", action="append", default=[], help="Explicit key=value parameter (repeatable)")
    prov.add_argument("--started-on", help="Explicit RFC3339 timestamp (never defaulted from wall clock)")
    prov.add_argument("--finished-on", help="Explicit RFC3339 timestamp (never defaulted from wall clock)")

    sign = sub.add_parser("sign", help="Invoke cosign sign-blob (default, local files) or cosign sign (--oci)")
    sign.add_argument("--artifact", required=True, help="Local release file (default) or OCI reference with --oci")
    sign.add_argument("--oci", action="store_true", help="Sign an OCI image reference with 'cosign sign' instead of sign-blob")
    sign.add_argument("--key", help="Key file path or KMS/env URI reference (never raw key text)")
    sign.add_argument("--keyless", action="store_true", help="Keyless OIDC signing (omit --key; requires OIDC context)")
    sign.add_argument("--cosign-bin", default="cosign")
    sign.add_argument("--output-signature")
    sign.add_argument("--bundle")
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        if args.command == "sbom":
            bom = build_sbom(args)
            write_text_atomic(Path(args.output), json.dumps(bom, sort_keys=True, indent=2) + "\n")
            print(f"SBOM written: {args.output} ({len(bom['components'])} components)")
            return 0
        if args.command == "hashes":
            raw_files = list(args.artifacts) + list(args.files)
            if not raw_files:
                raise SupplyChainError("hashes requires at least one artifact")
            paths = [check_artifact_path(p) for p in raw_files]
            for p in paths:
                check_safe_basename(p.name)
            names = [p.name for p in paths]
            if len(names) != len(set(names)):
                raise SupplyChainError("duplicate artifact basename(s) in hashes input")
            entries = sorted((p.name, sha256_file(p)) for p in paths)
            content = "".join(f"{digest}  {name}\n" for name, digest in entries)
            write_text_atomic(Path(args.output), content)
            print(f"SHA-256 sums written: {args.output} ({len(entries)} files)")
            return 0
        if args.command == "provenance":
            statement = build_provenance(args)
            write_text_atomic(Path(args.output), json.dumps(statement, sort_keys=True, indent=2) + "\n")
            print(f"SLSA provenance written: {args.output} ({len(statement['subject'])} subjects)")
            return 0
        if args.command == "sign":
            return run_sign(args)
    except SupplyChainError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return exc.exit_code
    except OSError:
        print("error: filesystem operation failed", file=sys.stderr)
        return 1
    parser.error(f"unknown command {args.command}")
    return 2


if __name__ == "__main__":
    sys.exit(main())
