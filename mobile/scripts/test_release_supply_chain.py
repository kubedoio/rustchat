#!/usr/bin/env python3
"""Stdlib unittest coverage for release_supply_chain.py."""
from __future__ import annotations

import contextlib
import hashlib
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release_supply_chain as rsc  # noqa: E402

REPO_ROOT = Path(__file__).resolve().parents[2]
SHA_A = "a" * 40


def run_cli(argv: list[str]) -> tuple[int, str, str]:
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = rsc.main(argv)
    return code, out.getvalue(), err.getvalue()


class SbomTests(unittest.TestCase):
    def test_skip_cargo_maven_and_artifact_deterministic(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            deps = root / "maven.txt"
            deps.write_text(
                "\nproject :app\n"
                "org.jetbrains.kotlin:kotlin-stdlib:2.0.0\n"
                "com.squareup.okhttp3:okhttp:5.4.0\n"
                "org.jetbrains.kotlin:kotlin-stdlib:2.0.0\n"
                "net.java.dev.jna:jna:5.19.1@aar\n"
                '{"type":"library","name":"custom","bom-ref":"custom@1","version":"1"}\n',
                encoding="utf-8",
            )
            binary = root / "lite.apk"
            binary.write_bytes(b"fake apk payload")
            out1, out2 = root / "sbom1.json", root / "sbom2.json"
            args1 = ["sbom", "--skip-cargo", "--maven-deps-file", str(deps), "--artifact", str(binary), "--output", str(out1)]
            args2 = ["sbom", "--artifact", str(binary), "--skip-cargo", "--maven-deps-file", str(deps), "--output", str(out2)]
            self.assertEqual(run_cli(args1)[0], 0)
            self.assertEqual(run_cli(args2)[0], 0)
            self.assertEqual(out1.read_bytes(), out2.read_bytes())

            bom = json.loads(out1.read_text(encoding="utf-8"))
            self.assertEqual(bom["bomFormat"], "CycloneDX")
            self.assertEqual(bom["specVersion"], "1.6")
            self.assertEqual(bom["version"], 1)
            self.assertEqual(bom["metadata"]["component"], {
                "type": "application",
                "bom-ref": "rustchat-lite@0.1.0",
                "name": "rustchat-lite",
                "version": "0.1.0",
            })
            serial = bom["serialNumber"]
            self.assertTrue(serial.startswith("urn:uuid:"))
            self.assertEqual(uuid.UUID(serial.removeprefix("urn:uuid:")).version, 5)

            comps = bom["components"]
            refs = [c["bom-ref"] for c in comps]
            self.assertEqual(refs, sorted(refs))
            maven_refs = [c["purl"] for c in comps if c.get("purl", "").startswith("pkg:maven/")]
            self.assertEqual(len(maven_refs), 3)
            self.assertIn("pkg:maven/com.squareup.okhttp3/okhttp@5.4.0", maven_refs)
            self.assertIn("pkg:maven/net.java.dev.jna/jna@5.19.1", maven_refs)
            self.assertIn("custom@1", refs)
            file_comps = [c for c in comps if c["type"] == "file"]
            self.assertEqual(len(file_comps), 1)
            self.assertEqual(file_comps[0]["hashes"][0]["content"], hashlib.sha256(b"fake apk payload").hexdigest())
            self.assertNotIn("timestamp", bom["metadata"])

    def test_empty_sbom_with_skip_cargo_allowed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "empty.json"
            code, _, err = run_cli(["sbom", "--skip-cargo", "--output", str(out)])
            self.assertEqual(code, 0, err)
            bom = json.loads(out.read_text(encoding="utf-8"))
            self.assertEqual(bom["components"], [])
            self.assertEqual(bom["dependencies"], [])

    def test_invalid_maven_and_missing_file_write_nothing(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bad = root / "bad.txt"
            bad.write_text("group-only\n", encoding="utf-8")
            out = root / "sbom.json"
            code, _, err = run_cli(["sbom", "--skip-cargo", "--maven-deps-file", str(bad), "--output", str(out)])
            self.assertNotEqual(code, 0)
            self.assertIn("invalid Maven coordinate", err)
            self.assertFalse(out.exists())

            out.write_text("sentinel", encoding="utf-8")
            code, _, _ = run_cli(["sbom", "--skip-cargo", "--maven-deps-file", str(root / "missing.txt"), "--output", str(out)])
            self.assertNotEqual(code, 0)
            self.assertEqual(out.read_text(encoding="utf-8"), "sentinel")

    def test_license_names_and_workspace_pruning_with_fake_cargo(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / "repo"
            (repo / "mobile").mkdir(parents=True)
            (repo / "mobile" / "Cargo.toml").write_text('[workspace.package]\nversion = "1.2.3"\n', encoding="utf-8")
            fake_meta = {
                "packages": [
                    {"id": "p-core", "name": "rustchat-lite-core", "version": "1.2.3"},
                    {"id": "p-a", "name": "crate-a", "version": "0.5.0", "license": "MIT OR Apache-2.0"},
                    {"id": "p-b", "name": "crate-b", "version": "1.0.0", "license": "LicenseRef-Custom"},
                ],
                "workspace_members": ["p-core"],
                "resolve": {
                    "nodes": [
                        {"id": "p-core", "dependencies": ["p-a"]},
                        {"id": "p-a", "dependencies": ["p-b", "p-core"]},
                        {"id": "p-b", "dependencies": []},
                    ]
                },
            }
            meta_file = root / "meta.json"
            meta_file.write_text(json.dumps(fake_meta), encoding="utf-8")
            fake_cargo = root / "fake-cargo.py"
            fake_cargo.write_text(f"#!/usr/bin/env python3\nimport pathlib, sys\nsys.stdout.write(pathlib.Path({str(meta_file)!r}).read_text())\n", encoding="utf-8")
            fake_cargo.chmod(0o755)
            out = root / "sbom.json"
            code, _, err = run_cli(["sbom", "--repo-root", str(repo), "--cargo-bin", str(fake_cargo), "--output", str(out)])
            self.assertEqual(code, 0, err)
            bom = json.loads(out.read_text(encoding="utf-8"))
            self.assertEqual(bom["metadata"]["component"]["version"], "1.2.3")
            self.assertEqual([c["name"] for c in bom["components"]], ["crate-a", "crate-b"])
            self.assertEqual(bom["components"][0]["licenses"], [{"license": {"name": "MIT OR Apache-2.0"}}])
            self.assertEqual(bom["components"][1]["licenses"], [{"license": {"name": "LicenseRef-Custom"}}])
            self.assertEqual(bom["dependencies"], [
                {"ref": bom["components"][0]["bom-ref"], "dependsOn": [bom["components"][1]["bom-ref"]]},
                {"ref": bom["components"][1]["bom-ref"], "dependsOn": []},
            ])

    def test_real_cargo_metadata_sbom_graph_and_determinism(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out1, out2 = Path(tmp) / "one.json", Path(tmp) / "two.json"
            code, _, err = run_cli(["sbom", "--output", str(out1)])
            self.assertEqual(code, 0, err)
            code, _, err = run_cli(["sbom", "--output", str(out2)])
            self.assertEqual(code, 0, err)
            self.assertEqual(out1.read_bytes(), out2.read_bytes())
            bom = json.loads(out1.read_text(encoding="utf-8"))
            self.assertGreater(len(bom["components"]), 50)
            refs = {c["bom-ref"] for c in bom["components"]}
            self.assertEqual(len(refs), len(bom["components"]))
            for comp in bom["components"]:
                self.assertEqual(comp["type"], "library")
                self.assertTrue(comp["purl"].startswith("pkg:cargo/"))
                self.assertEqual(comp["bom-ref"], comp["purl"])
                self.assertEqual(comp["purl"], rsc.cargo_purl(comp["name"], comp["version"]))
                for lic in comp.get("licenses", []):
                    self.assertIsInstance(lic["license"]["name"], str)
                    self.assertNotIn("id", lic["license"])
            dep_refs = {d["ref"] for d in bom["dependencies"]}
            self.assertEqual(dep_refs, refs)
            for entry in bom["dependencies"]:
                for dep in entry["dependsOn"]:
                    self.assertIn(dep, refs)
            names = {c["name"] for c in bom["components"]}
            self.assertNotIn("rustchat-lite-core", names)
            self.assertNotIn("rustchat-lite-ffi", names)


class HashesTests(unittest.TestCase):
    def test_sha256sum_format_sorting_and_basenames(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "d1").mkdir()
            (root / "d2").mkdir()
            f1 = root / "d1" / "z.apk"
            f2 = root / "d2" / "a.aab"
            f1.write_bytes(b"z content")
            f2.write_bytes(b"a content")
            out = root / "sha256sums.txt"
            code, _, err = run_cli(["hashes", "--output", str(out), "--artifacts", str(f1), str(f2)])
            self.assertEqual(code, 0, err)
            expected = (
                f"{hashlib.sha256(b'a content').hexdigest()}  a.aab\n"
                f"{hashlib.sha256(b'z content').hexdigest()}  z.apk\n"
            )
            self.assertEqual(out.read_text(encoding="utf-8"), expected)
            check_dir = root / "check"
            check_dir.mkdir()
            (check_dir / "a.aab").write_bytes(b"a content")
            (check_dir / "z.apk").write_bytes(b"z content")
            proc = subprocess.run(["sha256sum", "-c", str(out)], cwd=str(check_dir), capture_output=True, text=True)
            self.assertEqual(proc.returncode, 0, proc.stderr)

    def test_duplicate_basename_and_positional_files(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "x").mkdir()
            (root / "y").mkdir()
            a = root / "x" / "same.apk"
            b = root / "y" / "same.apk"
            a.write_bytes(b"1")
            b.write_bytes(b"2")
            out = root / "sums.txt"
            code, _, _ = run_cli(["hashes", "--output", str(out), str(a), str(b)])
            self.assertNotEqual(code, 0)
            self.assertFalse(out.exists())
            code, _, err = run_cli(["hashes", "--output", str(out)])
            self.assertNotEqual(code, 0)

    def test_key_secret_symlink_refusal_on_hashes_provenance_sign(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for ext in (".p8", ".p12", ".pem", ".key", ".keystore", ".jks", ".PEM"):
                bad = root / f"secret{ext}"
                bad.write_text("not-real-key", encoding="utf-8")
                for argv in (
                    ["hashes", "--output", str(root / "o1"), "--artifacts", str(bad)],
                    ["provenance", "--output", str(root / "o2"), "--artifact", str(bad), "--source-digest", SHA_A],
                    ["sign", "--artifact", str(bad), "--keyless", "--cosign-bin", "nonexistent-cosign-bin"],
                ):
                    code, _, err = run_cli(argv)
                    self.assertNotEqual(code, 0, argv)
                    self.assertNotIn("Traceback", err)
                    self.assertFalse((root / "o1").exists())
                    self.assertFalse((root / "o2").exists())

            secrets_dir = root / "secrets"
            secrets_dir.mkdir()
            in_secrets = secrets_dir / "innocent.apk"
            in_secrets.write_bytes(b"data")
            code, _, _ = run_cli(["hashes", "--output", str(root / "o3"), "--artifacts", str(in_secrets)])
            self.assertNotEqual(code, 0)

            real = root / "real.apk"
            real.write_bytes(b"real apk")
            link = root / "link.apk"
            link.symlink_to(real)
            code, _, err = run_cli(["hashes", "--output", str(root / "o4"), "--artifacts", str(link)])
            self.assertNotEqual(code, 0)
            self.assertIn("symbolic link", err)

            directory = root / "adir"
            directory.mkdir()
            code, _, _ = run_cli(["provenance", "--output", str(root / "o5"), "--artifact", str(directory), "--source-digest", SHA_A])
            self.assertNotEqual(code, 0)


class ProvenanceTests(unittest.TestCase):
    def test_schema_fields_no_env_leak_and_deterministic_bytes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            art = root / "app.apk"
            art.write_bytes(b"release bytes")
            out1, out2 = root / "p1.json", root / "p2.json"
            env_key = "LITE_PUSH_TEST_TOKEN_A"
            old = os.environ.get(env_key)
            os.environ[env_key] = "super-secret-env-value-should-never-appear"
            try:
                base = ["provenance", "--artifact", str(art), "--source-digest", SHA_A.upper(),
                        "--invocation-id", "https://github.com/kubedoio/rustchat/actions/runs/123",
                        "--entry-point", ":app:assembleRelease", "--parameter", "abi=arm64", "--parameter", "channel=stable"]
                code, _, err = run_cli(base + ["--output", str(out1)])
                self.assertEqual(code, 0, err)
                code, _, err = run_cli(base + ["--output", str(out2)])
                self.assertEqual(code, 0, err)
            finally:
                if old is None:
                    os.environ.pop(env_key, None)
                else:
                    os.environ[env_key] = old
            self.assertEqual(out1.read_bytes(), out2.read_bytes())
            raw = out1.read_text(encoding="utf-8")
            self.assertNotIn("super-secret-env-value-should-never-appear", raw)
            doc = json.loads(raw)
            self.assertEqual(doc["_type"], "https://in-toto.io/Statement/v1")
            self.assertEqual(doc["predicateType"], "https://slsa.dev/provenance/v1")
            self.assertEqual(doc["subject"], [{"name": "app.apk", "digest": {"sha256": hashlib.sha256(b"release bytes").hexdigest()}}])
            pred = doc["predicate"]
            ext = pred["buildDefinition"]["externalParameters"]
            self.assertEqual(ext["entryPoint"], ":app:assembleRelease")
            self.assertEqual(ext["abi"], "arm64")
            self.assertEqual(ext["channel"], "stable")
            self.assertNotIn("parameters", ext)
            self.assertEqual(pred["buildDefinition"]["resolvedDependencies"],
                             [{"uri": rsc.DEFAULT_SOURCE_URI, "digest": {"gitCommit": SHA_A}}])
            self.assertEqual(pred["runDetails"]["builder"]["id"], rsc.DEFAULT_BUILDER_ID)
            self.assertEqual(pred["runDetails"]["metadata"], {"invocationId": "https://github.com/kubedoio/rustchat/actions/runs/123"})

    def test_no_implicit_timestamps_and_explicit_timestamps(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            art = root / "app.apk"
            art.write_bytes(b"x")
            out1, out2 = root / "a.json", root / "b.json"
            run_cli(["provenance", "--output", str(out1), "--artifact", str(art), "--source-digest", SHA_A])
            run_cli(["provenance", "--output", str(out2), "--artifact", str(art), "--source-digest", SHA_A])
            self.assertEqual(out1.read_bytes(), out2.read_bytes())
            self.assertNotIn("metadata", json.loads(out1.read_text())["predicate"]["runDetails"])

            code, _, err = run_cli(["provenance", "--output", str(out2), "--artifact", str(art), "--source-digest", SHA_A,
                                    "--started-on", "2026-12-31T10:00:00Z", "--finished-on", "2026-12-31T10:05:00+00:00"])
            self.assertEqual(code, 0, err)
            md = json.loads(out2.read_text())["predicate"]["runDetails"]["metadata"]
            self.assertEqual(md["startedOn"], "2026-12-31T10:00:00Z")
            code, _, _ = run_cli(["provenance", "--output", str(out2), "--artifact", str(art), "--source-digest", SHA_A, "--started-on", "yesterday"])
            self.assertNotEqual(code, 0)

    def test_parameter_and_digest_validation(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            art = root / "app.apk"
            art.write_bytes(b"x")
            out = root / "p.json"
            for params in (["badpair"], ["=value"], ["1bad=x"], ["k=1", "k=2"], ["sourceUri=x"]):
                argv = ["provenance", "--output", str(out), "--artifact", str(art), "--source-digest", SHA_A]
                for p in params:
                    argv += ["--parameter", p]
                code, _, _ = run_cli(argv)
                self.assertNotEqual(code, 0, params)
                self.assertFalse(out.exists())
            for digest in ("short", "g" * 40, "a" * 39):
                code, _, _ = run_cli(["provenance", "--output", str(out), "--artifact", str(art), "--source-digest", digest])
                self.assertNotEqual(code, 0)
            code, _, _ = run_cli(["provenance", "--output", str(out), "--artifact", str(art), "--source-digest", SHA_A, "--builder-id", "  "])
            self.assertNotEqual(code, 0)


class SignTests(unittest.TestCase):
    def test_inline_pem_key_refused_immediately(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            artifact = Path(tmp) / "app.apk"
            artifact.write_bytes(b"apk")
            code, _, err = run_cli(["sign", "--artifact", str(artifact), "--key",
                                    "-----BEGIN PRIVATE KEY-----\nMIItest\n-----END PRIVATE KEY-----"])
            self.assertEqual(code, 2)
            self.assertIn("inline PEM", err)
            self.assertNotIn("Traceback", err)

    def test_missing_cosign_exits_2_cleanly(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            artifact = Path(tmp) / "app.apk"
            artifact.write_bytes(b"apk")
            code, _, err = run_cli(["sign", "--artifact", str(artifact), "--keyless",
                                    "--cosign-bin", str(Path(tmp) / "does-not-exist-cosign")])
            self.assertEqual(code, 2)
            self.assertIn("not found", err)
            self.assertNotIn("Traceback", err)

    def test_mock_signer_receives_list_args_and_outputs(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            artifact = root / "app.apk"
            artifact.write_bytes(b"apk")
            key_file = root / "signing.key"
            key_file.write_text("test only key reference", encoding="utf-8")
            sig_out, bundle_out = root / "app.sig", root / "bundle.json"
            record = root / "argv.json"
            script = root / "mock-cosign.py"
            script.write_text(
                "#!/usr/bin/env python3\n"
                "import json, pathlib, sys\n"
                "args = sys.argv[1:]\n"
                f"pathlib.Path({str(record)!r}).write_text(json.dumps(args))\n"
                "for flag in ('--output-signature', '--bundle'):\n"
                "    if flag in args:\n"
                "        pathlib.Path(args[args.index(flag) + 1]).write_text('mocked')\n",
                encoding="utf-8",
            )
            script.chmod(0o755)
            code, _, err = run_cli(["sign", "--artifact", str(artifact), "--key", str(key_file),
                                    "--output-signature", str(sig_out), "--bundle", str(bundle_out),
                                    "--cosign-bin", str(script)])
            self.assertEqual(code, 0, err)
            received = json.loads(record.read_text(encoding="utf-8"))
            self.assertEqual(received[0], "sign-blob")
            self.assertIn("--yes", received)
            self.assertIn("--key", received)
            self.assertIn(str(key_file), received)
            self.assertEqual(received[-1], str(artifact))
            self.assertTrue(sig_out.is_file() and bundle_out.is_file())

            # Keyless mode and KMS reference mode pass without local key files.
            record.unlink()
            code, _, err = run_cli(["sign", "--artifact", str(artifact), "--keyless", "--cosign-bin", str(script)])
            self.assertEqual(code, 0, err)
            code, _, err = run_cli(["sign", "--artifact", str(artifact), "--key", "gcpkms://projects/p/locations/l/keyRings/r/cryptoKeys/k",
                                    "--cosign-bin", str(script)])
            self.assertEqual(code, 0, err)

            # --oci runs `cosign sign` for an OCI reference (not a local file path).
            oci_ref = "ghcr.io/kubedoio/rustchat@sha256:" + "f" * 64
            code, _, err = run_cli(["sign", "--artifact", oci_ref, "--oci", "--keyless", "--cosign-bin", str(script)])
            self.assertEqual(code, 0, err)
            self.assertEqual(json.loads(record.read_text(encoding="utf-8"))[0], "sign")
            self.assertEqual(json.loads(record.read_text(encoding="utf-8"))[-1], oci_ref)

            missing_secret_key = str(root / "confidential-missing-key-location.key")
            code, _, err = run_cli(["sign", "--artifact", str(artifact), "--key", missing_secret_key, "--cosign-bin", str(script)])
            self.assertEqual(code, 2)
            self.assertIn("--key file does not exist", err)
            self.assertNotIn("missing_secret_key", err)
            self.assertNotIn(missing_secret_key, err)
            self.assertNotIn(Path(missing_secret_key).name, err)
            self.assertNotIn(str(root), err)
            code, _, _ = run_cli(["sign", "--artifact", str(artifact), "--cosign-bin", str(script)])
            self.assertEqual(code, 2)

    def test_mock_signer_failure_propagates_without_stderr_leak(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            artifact = root / "app.apk"
            artifact.write_bytes(b"apk")
            script = root / "fail-cosign.py"
            secret_marker = "SensitivePathOrSignedPayloadMarker12345"
            script.write_text(
                f"#!/usr/bin/env python3\nimport sys\nsys.stderr.write('boom {secret_marker}')\nsys.exit(7)\n",
                encoding="utf-8",
            )
            script.chmod(0o755)
            code, _, err = run_cli(["sign", "--artifact", str(artifact), "--keyless", "--cosign-bin", str(script)])
            self.assertEqual(code, 1)
            self.assertIn("cosign failed with exit code 7", err)
            self.assertNotIn(secret_marker, err)
            self.assertNotIn("boom", err)


class HardeningRegressionTests(unittest.TestCase):
    def test_symlinked_parent_into_secrets_dir_and_hardlink_refused(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            real_secrets = root / "real-secrets-target"
            real_secrets.mkdir()
            # Create directory named "secrets" and ".secrets" to test exact dir names.
            sec = root / "secrets"
            sec.mkdir()
            secret_key_named_apk = sec / "payload.apk"
            secret_key_named_apk.write_bytes(b"secret key bytes")
            decoy_dir = root / ".secrets"
            decoy_dir.mkdir()
            hidden_file = decoy_dir / "hidden.apk"
            hidden_file.write_bytes(b"hidden")

            # Symlinked parent dir (not itself named secrets) resolves into secrets/ dir.
            parent_link = root / "linked-parent"
            parent_link.symlink_to(sec, target_is_directory=True)
            via_parent = parent_link / "payload.apk"
            self.assertFalse(via_parent.is_symlink())

            # Hardlink to a file inside secrets/ with link count > 1.
            hardlink_apk = root / "hardlink.apk"
            os.link(secret_key_named_apk, hardlink_apk)

            out = root / "out.json"
            for bad_input in (str(via_parent), str(hidden_file), str(hardlink_apk)):
                code, _, err = run_cli(["hashes", "--output", str(out), "--artifacts", bad_input])
                self.assertNotEqual(code, 0, bad_input)
                self.assertFalse(out.exists(), bad_input)
                self.assertNotIn("Traceback", err)

            # Artifact symlinked via hardlink to a .key file under innocent .apk name.
            real_key = root / "actual-key.key"
            real_key.write_bytes(b"key material")
            os.link(real_key, root / "innocent.apk")
            code, _, _ = run_cli(["hashes", "--output", str(out), "--artifacts", str(root / "innocent.apk")])
            self.assertNotEqual(code, 0)
            self.assertFalse(out.exists())
            self.assertTrue(real_secrets.is_dir())

    def test_output_paths_inside_secrets_or_with_key_suffix_refused(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sec = root / "secrets"
            sec.mkdir()
            artifact = root / "app.apk"
            artifact.write_bytes(b"apk")
            for out in (sec / "sums.txt", root / "sneaky.pem", root / "sneaky.key"):
                code, _, err = run_cli(["hashes", "--output", str(out), "--artifacts", str(artifact)])
                self.assertNotEqual(code, 0, str(out))
                self.assertFalse(out.exists())
                self.assertNotIn("Traceback", err)
            for argv in (
                ["sbom", "--skip-cargo", "--output", str(sec / "sbom.json")],
                ["provenance", "--output", str(root / "prov.key"), "--artifact", str(artifact), "--source-digest", "a" * 40],
            ):
                code, _, _ = run_cli(argv)
                self.assertNotEqual(code, 0)
            # Symlinked parent directory pointing to secrets/ must also be refused.
            link_parent = root / "out-parent-link"
            link_parent.symlink_to(sec, target_is_directory=True)
            sneaky_out = link_parent / "nested.json"
            code, _, _ = run_cli(["sbom", "--skip-cargo", "--output", str(sneaky_out)])
            self.assertNotEqual(code, 0)
            self.assertFalse((sec / "nested.json").exists())

    def test_hashes_filename_injection_refused_and_existing_output_untouched(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out = root / "sha256sums.txt"
            out.write_text("PRE-EXISTING OUTPUT\n", encoding="utf-8")
            for name in ("evil\ninjected  hash.apk", "carriage\rreturn.apk", "back\\slash.apk", "bell\x07.apk", "del\x7f.apk"):
                bad = root / name
                bad.write_bytes(b"data")
                code, _, err = run_cli(["hashes", "--output", str(out), "--artifacts", str(bad)])
                self.assertNotEqual(code, 0, repr(name))
                self.assertNotIn("Traceback", err)
                self.assertEqual(out.read_text(encoding="utf-8"), "PRE-EXISTING OUTPUT\n")

    def test_maven_json_type_and_field_validation(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            deps = root / "deps.txt"
            out = root / "sbom.json"
            bad_lines = [
                '{"type":"widget","name":"x","bom-ref":"b1"}',
                '{"type":123,"name":"x","bom-ref":"b2"}',
                '{"type":null,"name":"x","bom-ref":"b3"}',
                '{"type":"library","name":"x\\u0000y","bom-ref":"b4"}',
                '{"type":"library","name":"x","group":42,"version":"1"}',
                '{"type":"library","name":"x","version":"1\\n"}',
                '{"type":"library","name":"x","purl":7}',
            ]
            for line in bad_lines:
                deps.write_text(line + "\n", encoding="utf-8")
                code, _, err = run_cli(["sbom", "--skip-cargo", "--maven-deps-file", str(deps), "--output", str(out)])
                self.assertNotEqual(code, 0, line)
                self.assertNotIn("Traceback", err)
                self.assertFalse(out.exists())

            good_lines = [
                '{"type":"application","name":"app1","bom-ref":"app1@1"}',
                '{"type":"framework","name":"fw1","bom-ref":"fw1@1"}',
                '{"name":"defaultlib","group":"org.example","version":"2"}',
            ]
            deps.write_text("\n".join(good_lines) + "\n", encoding="utf-8")
            code, _, err = run_cli(["sbom", "--skip-cargo", "--maven-deps-file", str(deps), "--output", str(out)])
            self.assertEqual(code, 0, err)
            bom = json.loads(out.read_text(encoding="utf-8"))
            types = {c["bom-ref"]: c["type"] for c in bom["components"]}
            self.assertEqual(types["app1@1"], "application")
            self.assertEqual(types["fw1@1"], "framework")
            self.assertEqual(types["pkg:maven/org.example/defaultlib@2"], "library")

    def test_workflow_signing_job_isolation_and_release_gates(self) -> None:
        import re as _re
        text = (REPO_ROOT / ".github/workflows/mobile-release.yml").read_text(encoding="utf-8")
        lines = text.splitlines()
        jobs_idx = next(i for i, line in enumerate(lines) if line == "jobs:")

        self.assertIn("permissions:\n  contents: read", text[:text.index("jobs:")])
        self.assertNotIn("artifact-metadata: write", text)
        self.assertNotIn("$GITHUB_ENV", text)
        self.assertIn("  pull_request:\n", text[:text.index("jobs:")])
        self.assertIn('      - "lite-v*"', text[:text.index("jobs:")])

        job_starts = [
            i for i, line in enumerate(lines)
            if i > jobs_idx and _re.fullmatch(r"  [a-z][a-z0-9-]*:", line)
        ]
        blocks: dict[str, str] = {}
        for pos, idx in enumerate(job_starts):
            stop = job_starts[pos + 1] if pos + 1 < len(job_starts) else len(lines)
            name = lines[idx].strip().rstrip(":")
            blocks[name] = "\n".join(lines[idx:stop])
        self.assertEqual(
            set(blocks),
            {"prepare", "android-build", "android-sign", "ios-archive", "ios-sign", "ios-attest"},
        )

        for name in ("prepare", "android-build", "ios-archive"):
            block = blocks[name]
            self.assertNotIn("environment:", block, name)
            self.assertNotIn("secrets.", block, name)
            self.assertNotIn("ANDROID_KEYSTORE", block, name)
            self.assertNotIn("id-token: write", block, name)
            self.assertNotIn("attestations: write", block, name)
            self.assertNotIn("\n    if:", block, name)

        gate = (
            "if: ${{ github.event_name == 'workflow_dispatch' && inputs.sign == true && "
            "github.ref_type == 'tag' && startsWith(github.ref, 'refs/tags/lite-v') }}"
        )
        for name in ("android-sign", "ios-sign", "ios-attest"):
            block = blocks[name]
            self.assertIn(gate, block, name)
            self.assertIn("needs: [prepare,", block, name)

        # Secrets appear only inside the two signing jobs.
        for name in ("prepare", "android-build", "ios-archive", "ios-attest"):
            self.assertNotIn("secrets.", blocks[name], name)

        sign_block = blocks["android-sign"]
        self.assertIn("environment: mobile-release-signing", sign_block)
        self.assertIn("id-token: write", sign_block)
        self.assertIn("attestations: write", sign_block)
        self.assertIn('    needs: [prepare, android-build]', sign_block)
        self.assertNotIn("gradle ", sign_block, "no build tool may run with Android signing secrets")

        self.assertEqual(
            sign_block.count("ANDROID_KEYSTORE_PASSWORD: ${{ secrets.ANDROID_KEYSTORE_PASSWORD }}"), 1
        )
        for secret_key in (
            "ANDROID_KEYSTORE_BASE64",
            "ANDROID_KEYSTORE_PASSWORD",
            "ANDROID_KEY_ALIAS",
            "ANDROID_KEY_PASSWORD",
        ):
            self.assertEqual(text.count(f"${{{{ secrets.{secret_key} }}}}"), 1, secret_key)
        self.assertIn('apksigner" sign', sign_block)
        self.assertIn('apksigner" verify --print-certs', sign_block)
        self.assertIn("jarsigner -verify \"$AAB\"", sign_block)
        self.assertIn("Signer #1 certificate SHA-256 digest", sign_block)
        self.assertIn("keytool -printcert -jarfile \"$AAB\"", sign_block)
        self.assertIn("Signer certificate digest does not match release keystore", sign_block)
        self.assertNotIn("eval ", text)

        self.assertIn('rm -f "$RUNNER_TEMP/release-key.keystore"', sign_block)
        cleanup_pos = sign_block.index('rm -f "$RUNNER_TEMP/release-key.keystore"')
        self.assertIn("if: always()", sign_block[max(0, cleanup_pos - 300):cleanup_pos])

        ios_sign = blocks["ios-sign"]
        self.assertIn("environment: mobile-release-signing", ios_sign)
        self.assertNotIn("id-token: write", ios_sign)
        self.assertNotIn("attestations: write", ios_sign)
        for secret_key in (
            "IOS_ASC_KEY_ID",
            "IOS_ASC_ISSUER_ID",
            "IOS_ASC_KEY_P8_BASE64",
            "IOS_DIST_CERT_P12_BASE64",
            "IOS_DIST_CERT_PASSWORD",
        ):
            self.assertEqual(text.count(f"${{{{ secrets.{secret_key} }}}}"), 1, secret_key)
            self.assertIn(f"secrets.{secret_key}", ios_sign)
        for check in (
            "security create-keychain",
            "security delete-keychain",
            "security default-keychain -s",
            "-authenticationKeyPath",
            "aps-environment",
            "Authority=Apple Distribution",
            "codesign --verify --deep --strict",
            "PrivacyInfo.xcprivacy",
        ):
            self.assertIn(check, ios_sign)
        ios_cleanup = ios_sign.index("security delete-keychain")
        self.assertIn("if: always()", ios_sign[max(0, ios_cleanup - 600):ios_cleanup])

        ios_attest = blocks["ios-attest"]
        self.assertNotIn("environment:", ios_attest)
        self.assertIn("id-token: write", ios_attest)
        self.assertIn("attestations: write", ios_attest)
        self.assertIn("release_supply_chain.py sbom", ios_attest)
        self.assertIn("release_supply_chain.py provenance", ios_attest)
        self.assertIn("release_supply_chain.py sign", ios_attest)
        self.assertIn("cosign verify-blob", ios_attest)

        self.assertIn("liteSbomMavenDeps", blocks["android-build"])
        self.assertIn("staging/lite-maven-deps.txt", blocks["android-build"])
        self.assertIn("staging/fcm-build-config.json", blocks["android-build"])
        self.assertIn("handoff/fcm-build-config.json", blocks["android-sign"])
        ab = blocks["android-build"]
        clean_idx = ab.index("gradle --no-daemon :app:clean\n")
        regen_idx = ab.index("generate-bindings.sh", clean_idx)
        rebuild_idx = ab.index("gradle --no-daemon :app:assembleRelease", regen_idx)
        self.assertLess(clean_idx, regen_idx)
        self.assertLess(regen_idx, rebuild_idx)
        self.assertIn("--maven-deps-file handoff/lite-maven-deps.txt", blocks["android-sign"])
        self.assertNotIn("liteSbomMavenDeps", blocks["android-sign"])
        for name in ("android-sign", "ios-attest"):
            block = blocks[name]
            self.assertEqual(block.count("release_supply_chain.py sbom"), 1)
            self.assertIn("--version \"$VERSION_NAME\"", block)
            self.assertIn("cosign verify-blob", block)
            self.assertIn("--certificate-oidc-issuer \"https://token.actions.githubusercontent.com\"", block)
            self.assertIn("subject-checksums: dist/sha256sums.txt", block)

        for match in _re.finditer(r"uses:\s*\S+@([0-9a-f]+)", text):
            self.assertEqual(len(match.group(1)), 40)
        self.assertNotIn("|| true", text)

        all_lines = text.splitlines()
        idx = 0
        checked_runs = 0
        while idx < len(all_lines):
            line = all_lines[idx]
            stripped = line.strip()
            indent = len(line) - len(line.lstrip())
            if stripped == "run: |":
                idx += 1
                body_lines = []
                while idx < len(all_lines) and (all_lines[idx].startswith(" " * (indent + 2)) or all_lines[idx] == ""):
                    body_lines.append(all_lines[idx][indent + 2:])
                    idx += 1
                script = _re.sub(r"\$\{\{.*?\}\}", "placeholder", "\n".join(body_lines))
            elif stripped.startswith("run: ") and len(stripped) > 5:
                idx += 1
                script = _re.sub(r"\$\{\{.*?\}\}", "placeholder", stripped[5:])
            else:
                idx += 1
                continue
            proc = subprocess.run(["bash", "-n"], input=script, text=True, capture_output=True)
            self.assertEqual(proc.returncode, 0, f"{proc.stderr}\n{script}")
            self.assertNotIn("eval ", script)
            checked_runs += 1
        self.assertGreater(checked_runs, 15)

    def test_plists_privacy_manifest_and_xcode_version_wiring(self) -> None:
        import plistlib

        info = plistlib.loads((REPO_ROOT / "mobile/ios/Info.plist").read_bytes())
        self.assertEqual(info["CFBundleShortVersionString"], "$(MARKETING_VERSION)")
        self.assertEqual(info["CFBundleVersion"], "$(CURRENT_PROJECT_VERSION)")
        self.assertIs(info["ITSAppUsesNonExemptEncryption"], False)
        self.assertNotIn("UIBackgroundModes", info)

        privacy = plistlib.loads((REPO_ROOT / "mobile/ios/PrivacyInfo.xcprivacy").read_bytes())
        self.assertIs(privacy["NSPrivacyTracking"], False)
        self.assertEqual(privacy["NSPrivacyCollectedDataTypes"], [])
        categories = {
            entry["NSPrivacyAccessedAPIType"]: entry["NSPrivacyAccessedAPITypeReasons"]
            for entry in privacy["NSPrivacyAccessedAPITypes"]
        }
        self.assertEqual(categories["NSPrivacyAccessedAPICategoryUserDefaults"], ["CA92.1"])
        self.assertEqual(categories["NSPrivacyAccessedAPICategorySystemBootTime"], ["35F9.1"])

        export_opts = plistlib.loads((REPO_ROOT / "mobile/ios/ExportOptions.plist").read_bytes())
        self.assertEqual(export_opts["method"], "app-store-connect")
        self.assertEqual(export_opts["destination"], "export")
        self.assertEqual(export_opts["signingStyle"], "automatic")
        self.assertIs(export_opts["manageAppVersionAndBuildNumber"], False)

        pbxproj = (REPO_ROOT / "mobile/ios/RustChatLite.xcodeproj/project.pbxproj").read_text(encoding="utf-8")
        self.assertIn("PrivacyInfo.xcprivacy in Resources", pbxproj)
        self.assertIn("path = PrivacyInfo.xcprivacy;", pbxproj)
        self.assertIn("MARKETING_VERSION = 0.1.0;", pbxproj)
        self.assertIn("CURRENT_PROJECT_VERSION = 1;", pbxproj)

        gradle = (REPO_ROOT / "mobile/android/app/build.gradle.kts").read_text(encoding="utf-8")
        self.assertIn('buildStringProp("LITE_VERSION_CODE", "1").toInt()', gradle)
        self.assertIn('buildStringProp("LITE_VERSION_NAME", "0.1.0")', gradle)
        self.assertIn("Incomplete release signing env", gradle)
        self.assertIn('taskGraph.whenReady', gradle)

    def test_sbom_version_override_and_invalid_version_preserves_output(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "sbom.json"
            code, _, err = run_cli([
                "sbom", "--skip-cargo", "--version", "1.2.3", "--output", str(out),
            ])
            self.assertEqual(code, 0, err)
            bom = json.loads(out.read_text(encoding="utf-8"))
            self.assertEqual(bom["metadata"]["component"]["version"], "1.2.3")
            self.assertEqual(bom["metadata"]["component"]["bom-ref"], "rustchat-lite@1.2.3")

            before = out.read_bytes()
            code, _, err = run_cli([
                "sbom", "--skip-cargo", "--version", "bad version!\n", "--output", str(out),
            ])
            self.assertEqual(code, 1)
            self.assertIn("invalid SBOM version", err)
            self.assertEqual(out.read_bytes(), before)


class GradleInitScriptTests(unittest.TestCase):
    @unittest.skipUnless(
        os.environ.get("LITE_RUN_GRADLE_SBOM_TEST") == "1",
        "set LITE_RUN_GRADLE_SBOM_TEST=1 to run the real offline Gradle init script test",
    )
    def test_gradle_init_script_produces_maven_list_and_sbom(self) -> None:
        gradle = os.environ.get("GRADLE_BIN", "/opt/android-tools/gradle-9.6.0/bin/gradle")
        with tempfile.TemporaryDirectory() as tmp:
            deps_file = Path(tmp) / "maven-deps.txt"
            sbom_file = Path(tmp) / "sbom.json"
            cmd = [
                gradle, "-I", str(REPO_ROOT / "mobile/scripts/sbom-maven.init.gradle"),
                ":app:liteSbomMavenDeps", f"-PliteSbomOutput={deps_file}", "--offline",
                "--max-workers=1", "-Dorg.gradle.jvmargs=-Xmx1g",
            ]
            env = dict(os.environ)
            env.setdefault("JAVA_HOME", "/opt/android-tools/jdk-21")
            env.setdefault("ANDROID_HOME", "/opt/android-sdk")
            proc = subprocess.run(cmd, cwd=str(REPO_ROOT / "mobile/android"), env=env, capture_output=True, text=True, timeout=240)
            self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout[-1000:])
            lines = [line.strip() for line in deps_file.read_text(encoding="utf-8").splitlines() if line.strip()]
            self.assertGreater(len(lines), 10)
            self.assertEqual(lines, sorted(set(lines)))
            code, _, err = run_cli(["sbom", "--skip-cargo", "--maven-deps-file", str(deps_file), "--output", str(sbom_file)])
            self.assertEqual(code, 0, err)
            bom = json.loads(sbom_file.read_text(encoding="utf-8"))
            maven_comps = [c for c in bom["components"] if c.get("purl", "").startswith("pkg:maven/")]
            self.assertEqual(len(maven_comps), len(lines))
            for comp in maven_comps:
                self.assertTrue(comp["bom-ref"].startswith("pkg:maven/"))
                self.assertIn("group", comp)


if __name__ == "__main__":
    unittest.main()
