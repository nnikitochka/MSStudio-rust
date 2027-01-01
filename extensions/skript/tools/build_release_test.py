#!/usr/bin/env python3
"""Регрессии независимой поставки; применяются только временные тестовые ключи."""

import importlib.util
import json
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
import zipfile


SCRIPT = Path(__file__).resolve().parents[1] / "build-release.py"
SPEC = importlib.util.spec_from_file_location("build_release", SCRIPT)
RELEASE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = RELEASE
SPEC.loader.exec_module(RELEASE)


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.catalogs = self.root / "catalogs"
        self.catalogs.mkdir()
        self.notice_dir = self.catalogs / "notices"
        self.notice_dir.mkdir()
        self.data = b'{"source":"synthetic-only"}'
        self.reference = "https://example.invalid/synthetic-source"
        self.entry = {
            "name": "Synthetic",
            "version": "1.2.3",
            "file": "Synthetic@1.2.3.json",
            "sha256": RELEASE.digest(self.data),
            "reference": self.reference,
        }
        (self.catalogs / self.entry["file"]).write_bytes(self.data)
        (self.notice_dir / "Synthetic@1.2.3.txt").write_text(f"Тестовый источник: {self.reference}", encoding="utf-8")
        self.manifest = self.catalogs / "manifest.json"
        self.manifest.write_bytes(RELEASE.canonical_json([self.entry]))
        self.coverage = self.catalogs / "coverage.json"
        self.coverage.write_bytes(RELEASE.canonical_json({"ready": [self.entry]}))

    def payload(self, name="staging"):
        staging = self.root / name
        staging.mkdir()
        return staging, RELEASE.Payload(staging / "payload")

    def signer(self):
        openssl = shutil.which("openssl")
        if openssl is None:
            self.skipTest("нет локальной утилиты OpenSSL")
        key = self.root / "fixture.pem"
        subprocess.run([openssl, "genpkey", "-algorithm", "ED25519", "-out", str(key)], check=True)
        key.chmod(0o600)
        der = subprocess.check_output([openssl, "pkey", "-in", str(key), "-pubout", "-outform", "DER"])
        key_id = RELEASE.digest(der[len(RELEASE.ED25519_SPKI_PREFIX):])
        return RELEASE.ReleaseSigner(key, Path(openssl), key_id)

    def test_index_dialect_requires_exact_static_release(self):
        source = {"name":"Skript", "version":"2.8.3", "tag":"fixture", "license":"CC0", "line_dialect":"legacy_hash"}
        data = {"schema":"msstudio.skript.catalog.v1", "source":source}
        def lookup(version):
            return RELEASE.release_line_dialect(RELEASE.canonical_json(data), version)
        self.assertEqual(lookup("2.8.3"), "legacy_hash")
        self.assertIsNone(lookup("2.8.4"))
        source["revision_only"] = True
        self.assertIsNone(lookup("2.8.3"))

    def test_signed_deterministic_archive_and_separate_version(self):
        signer = self.signer()
        program = "msstudio-language-skript"
        target = {"os": "linux", "arch": "x86_64"}
        hashes = []
        for suffix, version in [("a", "1.0.0"), ("b", "1.0.0"), ("update", "1.0.1")]:
            staging, payload = self.payload(suffix)
            snapshot = RELEASE.read_catalogs(self.manifest, payload)
            self.assertEqual(snapshot.read_bytes(), self.manifest.read_bytes())
            payload.add(program, b"synthetic executable bytes; not a program")
            output = self.root / f"{suffix}.msse"
            RELEASE.write_package(output, payload, version, target, program, signer, staging)
            hashes.append(RELEASE.sha256(output))
            with zipfile.ZipFile(output) as package:
                manifest = package.read("provider.json")
                signature = package.read("provider.sig")
                self.assertEqual(len(signature), 64)
                parsed = json.loads(manifest)
                self.assertEqual(parsed["schema"], 1)
                self.assertEqual(parsed["version"], version)
                self.assertEqual(parsed["publisher_key_id"], signer.key_id)
                self.assertEqual(parsed["descriptor"]["sha256"], RELEASE.digest(package.read(program)))
                for record in parsed["files"]:
                    body = package.read(record["path"])
                    self.assertEqual(record["sha256"], RELEASE.digest(body))
                    self.assertEqual(record["size"], len(body))
                self.assertTrue(package.getinfo(program).external_attr >> 16 & stat.S_IXUSR)
                self.assertEqual(package.read("skript-catalogs/notices/Synthetic@1.2.3.txt"), (self.notice_dir / "Synthetic@1.2.3.txt").read_bytes())
                signer.verify(manifest, signature, staging)
            with self.assertRaises(FileExistsError):
                RELEASE.write_package(output, payload, version, target, program, signer, staging)
        self.assertEqual(hashes[0], hashes[1])
        self.assertNotEqual(hashes[0], hashes[2])

    def test_wrong_public_identity_rejected_before_signing(self):
        signer = self.signer()
        with self.assertRaises(ValueError):
            RELEASE.ReleaseSigner(signer.key, Path(signer.openssl), "0" * 64)

    def test_missing_notice_and_mismatched_coverage_rejected(self):
        _, payload = self.payload()
        self.coverage.write_bytes(b'{"ready":[]}')
        with self.assertRaises(ValueError):
            RELEASE.read_catalogs(self.manifest, payload)
        self.coverage.write_bytes(RELEASE.canonical_json({"ready": [self.entry]}))
        (self.notice_dir / "Synthetic@1.2.3.txt").unlink()
        _, payload = self.payload("missing")
        with self.assertRaises(FileNotFoundError):
            RELEASE.read_catalogs(self.manifest, payload)

    def test_mismatched_catalog_hash_and_duplicate_identity_rejected(self):
        _, payload = self.payload()
        (self.catalogs / self.entry["file"]).write_bytes(b"not the pinned catalog")
        with self.assertRaises(ValueError):
            RELEASE.read_catalogs(self.manifest, payload)
        (self.catalogs / self.entry["file"]).write_bytes(self.data)
        self.manifest.write_bytes(RELEASE.canonical_json([self.entry, self.entry]))
        _, payload = self.payload("duplicate")
        with self.assertRaises(ValueError):
            RELEASE.read_catalogs(self.manifest, payload)

    def test_no_traversal_case_collision_or_duplicate_json_field(self):
        _, payload = self.payload()
        for path in ("../escape", "/absolute", "a//b", "a\\b", "provider.json", "dir/.", "dir/end."):
            with self.assertRaises(ValueError, msg=path):
                payload.add(path, b"fixture")
        payload.add("dir/Foo@1.0.json", b"fixture")
        with self.assertRaises(ValueError):
            payload.add("dir/foo@1.0.json", b"fixture")
        with self.assertRaises(ValueError):
            RELEASE.strict_json(b'{"name":"one","name":"two"}')

    def test_manifest_digest_semver_and_no_native_sidecars(self):
        _, payload = self.payload()
        with self.assertRaises(ValueError):
            RELEASE.read_catalogs(self.manifest, payload, "0" * 64)
        RELEASE.read_catalogs(self.manifest, payload, RELEASE.sha256(self.manifest))
        self.assertTrue(RELEASE.valid_semver("1.0.0-rc.2+local.001"))
        for version in ("1.0.0-02", "1.0.0-rc..2", "1.0.0+build.", "01.0.0"):
            self.assertFalse(RELEASE.valid_semver(version))
        program = "msstudio-language-skript"
        payload.add(program, b"synthetic")
        payload.add("native-sidecar.so", b"synthetic")
        with self.assertRaises(ValueError):
            RELEASE.release_descriptor("1.0.0", {"os": "linux", "arch": "x86_64"}, program, payload, "0" * 64)

    def test_source_links_rejected(self):
        path = self.catalogs / self.entry["file"]
        original = self.root / "synthetic.bin"
        original.write_bytes(self.data)
        path.unlink()
        try:
            path.symlink_to(original)
        except (OSError, NotImplementedError):
            self.skipTest("символьные ссылки недоступны")
        _, payload = self.payload()
        with self.assertRaises(ValueError):
            RELEASE.read_catalogs(self.manifest, payload)


if __name__ == "__main__":
    unittest.main()
