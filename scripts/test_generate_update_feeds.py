#!/usr/bin/env python3
"""Unit tests for scripts/generate-update-feeds.py."""

from __future__ import annotations

import base64
import importlib.util
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
import xml.etree.ElementTree as ET

SCRIPT_PATH = pathlib.Path(__file__).resolve().parent / "generate-update-feeds.py"
SPEC = importlib.util.spec_from_file_location("generate_update_feeds", SCRIPT_PATH)
assert SPEC and SPEC.loader
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


def derive_ed25519_public_key_b64(seed: bytes) -> str:
    openssl_bin = MOD.find_ed25519_openssl()
    if openssl_bin is None and sys.platform == "darwin":
        swift_src = """
import CryptoKit
import Foundation
let stdinData = FileHandle.standardInput.readDataToEndOfFile()
let seedStr = String(data: stdinData, encoding: .utf8)!.trimmingCharacters(in: .whitespacesAndNewlines)
let seed = Data(base64Encoded: seedStr)!
let key = try Curve25519.Signing.PrivateKey(rawRepresentation: seed)
print(key.publicKey.rawRepresentation.base64EncodedString())
"""
        res = subprocess.run(
            ["swift", "-e", swift_src],
            input=base64.b64encode(seed).decode("ascii") + "\n",
            capture_output=True,
            text=True,
            check=True,
        )
        return res.stdout.strip()
    assert openssl_bin is not None
    with tempfile.TemporaryDirectory() as td:
        p = pathlib.Path(td)
        priv = p / "priv.der"
        pub = p / "pub.der"
        priv.write_bytes(MOD.ED25519_PKCS8_PREFIX + seed)
        subprocess.run(
            [openssl_bin, "pkey", "-in", str(priv), "-inform", "DER", "-pubout", "-outform", "DER", "-out", str(pub)],
            check=True,
            capture_output=True,
        )
        raw_pub = pub.read_bytes()[-32:]
        return base64.b64encode(raw_pub).decode("ascii")


class GenerateUpdateFeedsTest(unittest.TestCase):
    def test_generates_and_verifies_signed_appcast_and_preserves_stable_channel(self) -> None:
        seed = bytes(range(1, 33))
        pub_b64 = derive_ed25519_public_key_b64(seed)

        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            key_file = root / "ed.key"
            key_file.write_text(base64.b64encode(seed).decode("ascii") + "\n", encoding="utf-8")
            zip_v1 = root / "Quarry-v1.0.0-macos-arm64.zip"
            zip_v1.write_bytes(b"PK\x03\x04stable-release-payload")
            zip_beta = root / "Quarry-v1.1.0-beta.1-macos-arm64.zip"
            zip_beta.write_bytes(b"PK\x03\x04beta-release-payload")
            out1 = root / "feeds-stable"
            out2 = root / "feeds-both"

            sums_v1 = root / "SHA256SUMS-linux-x86_64.txt"
            sums_v1.write_text(
                f"{'a' * 64}  Quarry-v1.0.0-linux-x86_64.deb\n", encoding="utf-8"
            )

            # 1) Initial bootstrap publication of stable v1.0.0.
            rc = MOD.main(
                [
                    "--tag",
                    "v1.0.0",
                    "--build",
                    "600",
                    "--published-at",
                    "2026-12-01T12:00:00Z",
                    "--summary",
                    "Initial stable v1.0.0 release.",
                    "--release-notes-url",
                    "https://github.com/danchamorro/quarry/releases/tag/v1.0.0",
                    "--macos-zip-url",
                    "https://github.com/danchamorro/quarry/releases/download/v1.0.0/Quarry-v1.0.0-macos-arm64.zip",
                    "--macos-zip-file",
                    str(zip_v1),
                    "--linux-x86-64-deb-url",
                    "https://github.com/danchamorro/quarry/releases/download/v1.0.0/Quarry-v1.0.0-linux-x86_64.deb",
                    "--sha256sums-file",
                    str(sums_v1),
                    "--allow-empty-existing",
                    "--ed-key-file",
                    str(key_file),
                    "--verify-public-key",
                    pub_b64,
                    "--out-dir",
                    str(out1),
                ]
            )
            self.assertEqual(rc, 0)
            m1 = json.loads((out1 / "latest.json").read_text(encoding="utf-8"))
            self.assertEqual(m1["stable"]["asset_sha256"]["linux_x86_64_deb"], "a" * 64)

            # Verify signed appcast.xml with Ed25519 and confirm embedded CDATA notes (no unsigned releaseNotesLink).
            signed_xml_1 = (out1 / "appcast.xml").read_bytes()
            MOD.verify_signed_appcast_bytes(signed_xml_1, pub_b64)
            self.assertNotIn(b"sparkle:releaseNotesLink", signed_xml_1)
            self.assertIn(b"sparkle:fullReleaseNotesLink", signed_xml_1)
            self.assertIn(b"<!-- sparkle-signatures:", signed_xml_1)

            # Tampering with appcast.xml must fail signature verification.
            with self.assertRaises(RuntimeError):
                MOD.verify_signed_appcast_bytes(
                    signed_xml_1.replace(b"Initial stable", b"Tampered title"), pub_b64
                )

            # 2) Subsequent publication of beta v1.1.0-beta.1 must preserve authenticated stable item in BOTH latest.json and appcast.xml!
            rc2 = MOD.main(
                [
                    "--tag",
                    "v1.1.0-beta.1",
                    "--build",
                    "610",
                    "--published-at",
                    "2026-12-02T12:00:00Z",
                    "--summary",
                    "First v1.1 beta.",
                    "--release-notes-url",
                    "https://github.com/danchamorro/quarry/releases/tag/v1.1.0-beta.1",
                    "--macos-zip-url",
                    "https://github.com/danchamorro/quarry/releases/download/v1.1.0-beta.1/Quarry-v1.1.0-beta.1-macos-arm64.zip",
                    "--macos-zip-file",
                    str(zip_beta),
                    "--existing-manifest",
                    str(out1 / "latest.json"),
                    "--existing-manifest-sig",
                    str(out1 / "latest.json.sig"),
                    "--existing-appcast",
                    str(out1 / "appcast.xml"),
                    "--ed-key-file",
                    str(key_file),
                    "--verify-public-key",
                    pub_b64,
                    "--out-dir",
                    str(out2),
                ]
            )
            self.assertEqual(rc2, 0)

            manifest = json.loads((out2 / "latest.json").read_text(encoding="utf-8"))
            self.assertEqual(manifest["stable"]["tag"], "v1.0.0")
            self.assertEqual(manifest["beta"]["tag"], "v1.1.0-beta.1")

            root_xml = MOD.verify_signed_appcast_bytes((out2 / "appcast.xml").read_bytes(), pub_b64)
            ns = {"sparkle": MOD.SPARKLE_NS}
            items = root_xml.findall("channel/item")
            self.assertEqual(len(items), 2)
            # Item 0: stable (no sparkle:channel tag), visible to stable-only Macs!
            self.assertEqual(items[0].findtext("sparkle:shortVersionString", namespaces=ns), "1.0.0")
            self.assertIsNone(items[0].find("sparkle:channel", namespaces=ns))
            # Item 1: beta
            self.assertEqual(items[1].findtext("sparkle:shortVersionString", namespaces=ns), "1.1.0-beta.1")
            self.assertEqual(items[1].findtext("sparkle:channel", namespaces=ns), "beta")

    def test_rejects_tampered_or_unsigned_existing_manifest(self) -> None:
        seed = bytes(range(10, 42))
        pub_b64 = derive_ed25519_public_key_b64(seed)
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            key_file = root / "ed.key"
            key_file.write_text(base64.b64encode(seed).decode("ascii") + "\n", encoding="utf-8")
            zip_file = root / "fake.zip"
            zip_file.write_bytes(b"PK\x03\x04payload")
            out1 = root / "out1"
            MOD.main(
                [
                    "--tag",
                    "v1.0.0",
                    "--build",
                    "600",
                    "--summary",
                    "Stable",
                    "--release-notes-url",
                    "https://github.com/danchamorro/quarry/releases/tag/v1.0.0",
                    "--macos-zip-url",
                    "https://github.com/danchamorro/quarry/releases/download/v1.0.0/Quarry-v1.0.0-macos-arm64.zip",
                    "--macos-zip-file",
                    str(zip_file),
                    "--allow-empty-existing",
                    "--ed-key-file",
                    str(key_file),
                    "--verify-public-key",
                    pub_b64,
                    "--out-dir",
                    str(out1),
                ]
            )
            # Tamper with existing latest.json without updating latest.json.sig.
            tampered = (out1 / "latest.json").read_text(encoding="utf-8").replace("Stable", "Evil")
            (out1 / "latest.json").write_text(tampered, encoding="utf-8")
            with self.assertRaises(RuntimeError):
                MOD.main(
                    [
                        "--tag",
                        "v1.0.1",
                        "--build",
                        "601",
                        "--summary",
                        "Patch",
                        "--release-notes-url",
                        "https://github.com/danchamorro/quarry/releases/tag/v1.0.1",
                        "--macos-zip-url",
                        "https://github.com/danchamorro/quarry/releases/download/v1.0.1/Quarry-v1.0.1-macos-arm64.zip",
                        "--macos-zip-file",
                        str(zip_file),
                        "--existing-manifest",
                        str(out1 / "latest.json"),
                        "--existing-manifest-sig",
                        str(out1 / "latest.json.sig"),
                        "--existing-appcast",
                        str(out1 / "appcast.xml"),
                        "--ed-key-file",
                        str(key_file),
                        "--verify-public-key",
                        pub_b64,
                        "--out-dir",
                        str(root / "out2"),
                    ]
                )

    def test_rejects_partial_existing_inputs_mismatched_feeds_and_regressive_republish(self) -> None:
        seed = bytes(range(30, 62))
        pub_b64 = derive_ed25519_public_key_b64(seed)
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            key_file = root / "ed.key"
            key_file.write_text(base64.b64encode(seed).decode("ascii") + "\n", encoding="utf-8")
            zip_file = root / "fake.zip"
            zip_file.write_bytes(b"PK\x03\x04payload")
            out_v110 = root / "out-110"
            out_v101 = root / "out-101"

            # Publish stable v1.1.0 (build 700)
            MOD.main(
                [
                    "--tag",
                    "v1.1.0",
                    "--build",
                    "700",
                    "--summary",
                    "Stable 1.1.0",
                    "--release-notes-url",
                    "https://github.com/danchamorro/quarry/releases/tag/v1.1.0",
                    "--macos-zip-url",
                    "https://github.com/danchamorro/quarry/releases/download/v1.1.0/Quarry-v1.1.0-macos-arm64.zip",
                    "--macos-zip-file",
                    str(zip_file),
                    "--allow-empty-existing",
                    "--ed-key-file",
                    str(key_file),
                    "--verify-public-key",
                    pub_b64,
                    "--out-dir",
                    str(out_v110),
                ]
            )
            # Also publish an independent signed v1.0.1 (build 650) for mismatch test
            MOD.main(
                [
                    "--tag",
                    "v1.0.1",
                    "--build",
                    "650",
                    "--summary",
                    "Stable 1.0.1",
                    "--release-notes-url",
                    "https://github.com/danchamorro/quarry/releases/tag/v1.0.1",
                    "--macos-zip-url",
                    "https://github.com/danchamorro/quarry/releases/download/v1.0.1/Quarry-v1.0.1-macos-arm64.zip",
                    "--macos-zip-file",
                    str(zip_file),
                    "--allow-empty-existing",
                    "--ed-key-file",
                    str(key_file),
                    "--verify-public-key",
                    pub_b64,
                    "--out-dir",
                    str(out_v101),
                ]
            )

            # 1) Omitting --existing-appcast when passing --existing-manifest must fail.
            with self.assertRaises(ValueError):
                MOD.main(
                    [
                        "--tag",
                        "v1.2.0-beta.1",
                        "--build",
                        "710",
                        "--summary",
                        "Beta",
                        "--release-notes-url",
                        "https://github.com/danchamorro/quarry/releases/tag/v1.2.0-beta.1",
                        "--macos-zip-url",
                        "https://github.com/danchamorro/quarry/releases/download/v1.2.0-beta.1/Quarry-v1.2.0-beta.1-macos-arm64.zip",
                        "--macos-zip-file",
                        str(zip_file),
                        "--existing-manifest",
                        str(out_v110 / "latest.json"),
                        "--existing-manifest-sig",
                        str(out_v110 / "latest.json.sig"),
                        "--ed-key-file",
                        str(key_file),
                        "--verify-public-key",
                        pub_b64,
                        "--out-dir",
                        str(root / "bad-partial"),
                    ]
                )

            # 2) Mixed authenticated manifest (1.1.0) + appcast (1.0.1) must fail consistency check.
            with self.assertRaises(ValueError):
                MOD.main(
                    [
                        "--tag",
                        "v1.2.0-beta.1",
                        "--build",
                        "710",
                        "--summary",
                        "Beta",
                        "--release-notes-url",
                        "https://github.com/danchamorro/quarry/releases/tag/v1.2.0-beta.1",
                        "--macos-zip-url",
                        "https://github.com/danchamorro/quarry/releases/download/v1.2.0-beta.1/Quarry-v1.2.0-beta.1-macos-arm64.zip",
                        "--macos-zip-file",
                        str(zip_file),
                        "--existing-manifest",
                        str(out_v110 / "latest.json"),
                        "--existing-manifest-sig",
                        str(out_v110 / "latest.json.sig"),
                        "--existing-appcast",
                        str(out_v101 / "appcast.xml"),
                        "--ed-key-file",
                        str(key_file),
                        "--verify-public-key",
                        pub_b64,
                        "--out-dir",
                        str(root / "bad-mismatch"),
                    ]
                )

            # 3) Republishing older stable v1.0.1 over existing v1.1.0 must be rejected.
            with self.assertRaises(ValueError):
                MOD.main(
                    [
                        "--tag",
                        "v1.0.1",
                        "--build",
                        "650",
                        "--summary",
                        "Older stable rerun",
                        "--release-notes-url",
                        "https://github.com/danchamorro/quarry/releases/tag/v1.0.1",
                        "--macos-zip-url",
                        "https://github.com/danchamorro/quarry/releases/download/v1.0.1/Quarry-v1.0.1-macos-arm64.zip",
                        "--macos-zip-file",
                        str(zip_file),
                        "--existing-manifest",
                        str(out_v110 / "latest.json"),
                        "--existing-manifest-sig",
                        str(out_v110 / "latest.json.sig"),
                        "--existing-appcast",
                        str(out_v110 / "appcast.xml"),
                        "--ed-key-file",
                        str(key_file),
                        "--verify-public-key",
                        pub_b64,
                        "--out-dir",
                        str(root / "bad-regressive"),
                    ]
                )

            # 4) Newer version v1.2.0 that does NOT advance build (> 700) must be rejected.
            with self.assertRaises(ValueError):
                MOD.main(
                    [
                        "--tag",
                        "v1.2.0",
                        "--build",
                        "700",
                        "--summary",
                        "Stalled build",
                        "--release-notes-url",
                        "https://github.com/danchamorro/quarry/releases/tag/v1.2.0",
                        "--macos-zip-url",
                        "https://github.com/danchamorro/quarry/releases/download/v1.2.0/Quarry-v1.2.0-macos-arm64.zip",
                        "--macos-zip-file",
                        str(zip_file),
                        "--existing-manifest",
                        str(out_v110 / "latest.json"),
                        "--existing-manifest-sig",
                        str(out_v110 / "latest.json.sig"),
                        "--existing-appcast",
                        str(out_v110 / "appcast.xml"),
                        "--ed-key-file",
                        str(key_file),
                        "--verify-public-key",
                        pub_b64,
                        "--out-dir",
                        str(root / "bad-stalled-build"),
                    ]
                )

            # 5) Negative explicit ZIP length, oversized summary (>1024), and missing Linux SHA-256 must fail.
            dummy_sig = base64.b64encode(b"\x22" * 64).decode("ascii")
            with self.assertRaises(ValueError):
                MOD.main(
                    [
                        "--tag",
                        "v1.2.0",
                        "--build",
                        "701",
                        "--summary",
                        "Negative length",
                        "--release-notes-url",
                        "https://github.com/danchamorro/quarry/releases/tag/v1.2.0",
                        "--macos-zip-url",
                        "https://github.com/danchamorro/quarry/releases/download/v1.2.0/Quarry-v1.2.0-macos-arm64.zip",
                        "--macos-zip-length",
                        "-1",
                        "--macos-zip-signature",
                        dummy_sig,
                        "--allow-empty-existing",
                        "--ed-key-file",
                        str(key_file),
                        "--out-dir",
                        str(root / "bad-neg-len"),
                    ]
                )
            with self.assertRaises(ValueError):
                MOD.main(
                    [
                        "--tag",
                        "v1.2.0",
                        "--build",
                        "701",
                        "--summary",
                        "x" * 1025,
                        "--release-notes-url",
                        "https://github.com/danchamorro/quarry/releases/tag/v1.2.0",
                        "--macos-zip-url",
                        "https://github.com/danchamorro/quarry/releases/download/v1.2.0/Quarry-v1.2.0-macos-arm64.zip",
                        "--macos-zip-file",
                        str(zip_file),
                        "--allow-empty-existing",
                        "--ed-key-file",
                        str(key_file),
                        "--out-dir",
                        str(root / "bad-summary"),
                    ]
                )
            with self.assertRaises(ValueError):
                MOD.main(
                    [
                        "--tag",
                        "v1.2.0",
                        "--build",
                        "701",
                        "--summary",
                        "Missing Linux SHA-256",
                        "--release-notes-url",
                        "https://github.com/danchamorro/quarry/releases/tag/v1.2.0",
                        "--macos-zip-url",
                        "https://github.com/danchamorro/quarry/releases/download/v1.2.0/Quarry-v1.2.0-macos-arm64.zip",
                        "--macos-zip-file",
                        str(zip_file),
                        "--linux-x86-64-deb-url",
                        "https://github.com/danchamorro/quarry/releases/download/v1.2.0/Quarry-v1.2.0-linux-x86_64.deb",
                        "--allow-empty-existing",
                        "--ed-key-file",
                        str(key_file),
                        "--out-dir",
                        str(root / "bad-missing-sha"),
                    ]
                )

            # 6) Exact retry of v1.1.0 (build 700) is allowed.
            rc = MOD.main(
                [
                    "--tag",
                    "v1.1.0",
                    "--build",
                    "700",
                    "--summary",
                    "Stable 1.1.0 retry",
                    "--release-notes-url",
                    "https://github.com/danchamorro/quarry/releases/tag/v1.1.0",
                    "--macos-zip-url",
                    "https://github.com/danchamorro/quarry/releases/download/v1.1.0/Quarry-v1.1.0-macos-arm64.zip",
                    "--macos-zip-file",
                    str(zip_file),
                    "--existing-manifest",
                    str(out_v110 / "latest.json"),
                    "--existing-manifest-sig",
                    str(out_v110 / "latest.json.sig"),
                    "--existing-appcast",
                    str(out_v110 / "appcast.xml"),
                    "--ed-key-file",
                    str(key_file),
                    "--verify-public-key",
                    pub_b64,
                    "--out-dir",
                    str(root / "ok-retry"),
                ]
            )
            self.assertEqual(rc, 0)

    def test_cryptokit_fallback_never_passes_seed_in_argv(self) -> None:
        seed = bytes(range(20, 52))
        seed_b64 = base64.b64encode(seed).decode("ascii")
        fake_sig = base64.b64encode(b"\x11" * 64).decode("ascii")
        captured: dict[str, object] = {}

        def fake_run(cmd, **kwargs):
            captured["cmd"] = list(cmd)
            captured["input"] = kwargs.get("input")
            return subprocess.CompletedProcess(cmd, 0, stdout=fake_sig + "\n", stderr="")

        with mock.patch.object(MOD.subprocess, "run", side_effect=fake_run):
            sig = MOD.sign_bytes_with_cryptokit(b"hello world", seed)
        self.assertEqual(sig, fake_sig)
        for arg in captured["cmd"]:
            self.assertNotIn(seed_b64, arg)
        self.assertEqual(captured["input"], seed_b64 + "\n")

    def test_url_and_tag_validation_blocks_traversal_and_queries(self) -> None:
        self.assertEqual(
            MOD.validate_url("https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.8"),
            "https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.8",
        )
        self.assertEqual(
            MOD.validate_url("https://updates.quarrycsv.com/latest.json"),
            "https://updates.quarrycsv.com/latest.json",
        )
        for bad in (
            "https://evil.example/Quarry.zip",
            "http://updates.quarrycsv.com/appcast.xml",
            "https://github.com/danchamorro/quarry/releases-evil/foo",
            "https://github.com/danchamorro/quarry/releases/../../other/repo",
            "https://github.com/danchamorro/quarry/releases/tag/v1.0.0?tracking=1",
            "https://github.com/danchamorro/quarry/releases/tag/v1.0.0#frag",
            "https://user@updates.quarrycsv.com/latest.json",
            "https://updates.quarrycsv.com:8443/latest.json",
            "https://github.com/danchamorro/quarry/releases/%2e%2e/other",
        ):
            with self.assertRaises(ValueError, msg=f"should reject {bad}"):
                MOD.validate_url(bad)

        self.assertEqual(MOD.parse_tag("v0.2.0-beta.9"), ("0.2.0-beta.9", True))
        self.assertEqual(MOD.parse_tag("v1.0.0"), ("1.0.0", False))
        for bad_tag in ("v1.0.0+evil;rm", "v01.0.0", "v1.0.0-01", "1.0.0", "v1.0.0 "):
            with self.assertRaises(ValueError, msg=f"should reject {bad_tag}"):
                MOD.parse_tag(bad_tag)


if __name__ == "__main__":
    unittest.main()
