#!/usr/bin/env python3
"""Unit tests for scripts/generate-update-feeds.py."""

import base64
import importlib.util
import json
import os
import pathlib
import subprocess
import tempfile
import unittest
import xml.etree.ElementTree as ET

SCRIPT_PATH = pathlib.Path(__file__).resolve().parent / "generate-update-feeds.py"
SPEC = importlib.util.spec_from_file_location("generate_update_feeds", SCRIPT_PATH)
MOD = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(MOD)


def derive_ed25519_pub_b64(seed: bytes) -> str:
    openssl_bin = MOD.find_ed25519_openssl()
    if openssl_bin is not None:
        with tempfile.TemporaryDirectory() as tmp:
            priv = pathlib.Path(tmp) / "priv.der"
            priv.write_bytes(MOD.ED25519_PKCS8_PREFIX + seed)
            res = subprocess.run(
                [openssl_bin, "pkey", "-in", str(priv), "-inform", "DER", "-pubout", "-outform", "DER"],
                capture_output=True,
                check=True,
            )
            spki = res.stdout
            assert spki.startswith(MOD.ED25519_SPKI_PREFIX)
            raw_pub = spki[len(MOD.ED25519_SPKI_PREFIX) :]
            assert len(raw_pub) == 32
            return base64.b64encode(raw_pub).decode("ascii")
    swift_src = """
import CryptoKit
import Foundation
let seed = Data(base64Encoded: CommandLine.arguments[1])!
let key = try Curve25519.Signing.PrivateKey(rawRepresentation: seed)
print(key.publicKey.rawRepresentation.base64EncodedString())
"""
    return subprocess.check_output(
        ["swift", "-e", swift_src, base64.b64encode(seed).decode("ascii")],
        text=True,
    ).strip()


class GenerateUpdateFeedsTests(unittest.TestCase):
    def test_generates_and_verifies_appcast_and_signed_manifest(self) -> None:
        seed = os.urandom(32)
        pub_b64 = derive_ed25519_pub_b64(seed)

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = pathlib.Path(tmp)
            key_file = tmp_path / "ed25519.key"
            key_file.write_text(base64.b64encode(seed).decode("ascii") + "\n", encoding="utf-8")
            zip_file = tmp_path / "Quarry-v0.2.0-beta.9-macos-arm64.zip"
            zip_file.write_bytes(b"PK\x03\x04fake-quarry-archive")
            out_dir = tmp_path / "feeds"

            rc = MOD.main(
                [
                    "--tag",
                    "v0.2.0-beta.9",
                    "--build",
                    "525",
                    "--published-at",
                    "2026-12-02T02:00:00Z",
                    "--summary",
                    "Adds opt-in in-app update notifications.",
                    "--release-notes-url",
                    "https://github.com/danchamorro/quarry/releases/tag/v0.2.0-beta.9",
                    "--macos-zip-url",
                    "https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.9/Quarry-v0.2.0-beta.9-macos-arm64.zip",
                    "--macos-zip-file",
                    str(zip_file),
                    "--linux-arm64-deb-url",
                    "https://github.com/danchamorro/quarry/releases/download/v0.2.0-beta.9/Quarry-v0.2.0-beta.9-linux-arm64.deb",
                    "--ed-key-file",
                    str(key_file),
                    "--verify-public-key",
                    pub_b64,
                    "--out-dir",
                    str(out_dir),
                ]
            )
            self.assertEqual(rc, 0)

            manifest_bytes = (out_dir / "latest.json").read_bytes()
            sig_b64 = (out_dir / "latest.json.sig").read_text(encoding="utf-8").strip()
            MOD.verify_bytes_with_openssl(manifest_bytes, sig_b64, pub_b64)

            manifest = json.loads(manifest_bytes.decode("utf-8"))
            self.assertEqual(manifest["schema_version"], 1)
            self.assertIsNone(manifest["stable"])
            self.assertEqual(manifest["beta"]["version"], "0.2.0-beta.9")
            self.assertEqual(manifest["beta"]["build"], 525)

            root = ET.fromstring((out_dir / "appcast.xml").read_text(encoding="utf-8"))
            ns = {"sparkle": MOD.SPARKLE_NS}
            item = root.find("./channel/item")
            self.assertIsNotNone(item)
            self.assertEqual(item.findtext("sparkle:version", namespaces=ns), "525")
            self.assertEqual(
                item.findtext("sparkle:shortVersionString", namespaces=ns), "0.2.0-beta.9"
            )
            self.assertEqual(item.findtext("sparkle:channel", namespaces=ns), "beta")
            enclosure = item.find("enclosure")
            self.assertIsNotNone(enclosure)
            enc_sig = enclosure.attrib[f"{{{MOD.SPARKLE_NS}}}edSignature"]
            MOD.verify_bytes_with_openssl(zip_file.read_bytes(), enc_sig, pub_b64)

    def test_rejects_untrusted_url(self) -> None:
        with self.assertRaises(ValueError):
            MOD.validate_url("https://evil.example.com/quarry.zip")
        self.assertEqual(
            MOD.validate_url("http://127.0.0.1:8080/test.zip", allow_loopback_http=True),
            "http://127.0.0.1:8080/test.zip",
        )


if __name__ == "__main__":
    unittest.main()
