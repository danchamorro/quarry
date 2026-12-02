#!/usr/bin/env python3
"""Generate and Ed25519-sign Quarry's static update feeds (`appcast.xml`, `latest.json`,
and `latest.json.sig`) for https://updates.quarrycsv.com/.

Zero third-party Python dependencies: signs via Sparkle's `sign_update` (when supplied)
or standard `openssl pkeyutl -sign -rawin` using the same raw 32-byte Ed25519 seed
exported by Sparkle's `generate_keys -x`.
"""

from __future__ import annotations

import argparse
import base64
import datetime as dt
import email.utils
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from xml.sax.saxutils import escape

SPARKLE_NS = "http://www.andymatuschak.org/xml-namespaces/sparkle"
ALLOWED_URL_PREFIXES = (
    "https://github.com/danchamorro/quarry/releases/",
    "https://github.com/danchamorro/quarry/releases",
    "https://quarrycsv.com/",
    "https://updates.quarrycsv.com/",
)
# RFC 8410 PKCS#8 Ed25519 PrivateKeyInfo prefix (16 bytes) + 32-byte raw seed.
ED25519_PKCS8_PREFIX = bytes.fromhex("302e020100300506032b657004220420")
# RFC 8410 SubjectPublicKeyInfo prefix (12 bytes) + 32-byte raw public key.
ED25519_SPKI_PREFIX = bytes.fromhex("302a300506032b6570032100")

TAG_RE = re.compile(r"^v([0-9]+\.[0-9]+\.[0-9]+)(?:-([0-9A-Za-z.-]+))?$")


def validate_url(url: str, *, allow_loopback_http: bool = False) -> str:
    if not url or any(ord(c) <= 0x20 or ord(c) == 0x7F for c in url):
        raise ValueError(f"invalid URL: {url!r}")
    if any(url.startswith(p) for p in ALLOWED_URL_PREFIXES):
        return url
    if allow_loopback_http and (
        url.startswith("http://127.0.0.1:")
        or url.startswith("http://localhost:")
        or url.startswith("http://[::1]:")
    ):
        return url
    raise ValueError(f"URL is not in Quarry's allowed host prefixes: {url!r}")


def parse_tag(tag: str) -> tuple[str, bool]:
    m = TAG_RE.match(tag.strip())
    if not m:
        raise ValueError(f"invalid release tag: {tag!r}")
    version = tag.strip()[1:]
    is_prerelease = m.group(2) is not None
    return version, is_prerelease


def load_private_seed_b64(key_file: str | None, key_env: str | None) -> bytes | None:
    raw = None
    if key_file:
        raw = pathlib.Path(key_file).read_text(encoding="utf-8").strip()
    elif key_env and os.environ.get(key_env):
        raw = os.environ[key_env].strip()
    if not raw:
        return None
    seed = base64.b64decode(raw, validate=True)
    if len(seed) != 32:
        raise ValueError(f"expected 32-byte base64 Ed25519 seed, got {len(seed)} bytes")
    return seed


def find_ed25519_openssl() -> str | None:
    candidates = [
        shutil.which("openssl"),
        "/opt/homebrew/opt/openssl@3/bin/openssl",
        "/usr/local/opt/openssl@3/bin/openssl",
    ]
    for cand in candidates:
        if not cand or not os.path.isfile(cand):
            continue
        res = subprocess.run([cand, "version"], capture_output=True, text=True, check=False)
        if res.returncode == 0 and "OpenSSL" in res.stdout:
            return cand
    return None


def sign_bytes_with_cryptokit(data: bytes, seed: bytes) -> str:
    swift_src = """
import CryptoKit
import Foundation
let seed = Data(base64Encoded: CommandLine.arguments[1])!
let msg = try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[2]))
let key = try Curve25519.Signing.PrivateKey(rawRepresentation: seed)
let sig = try key.signature(for: msg)
print(sig.base64EncodedString())
"""
    with tempfile.TemporaryDirectory(prefix="quarry-ed25519-swift-") as tmp:
        msg_path = pathlib.Path(tmp) / "msg.bin"
        msg_path.write_bytes(data)
        res = subprocess.run(
            ["swift", "-e", swift_src, base64.b64encode(seed).decode("ascii"), str(msg_path)],
            capture_output=True,
            text=True,
            check=False,
        )
        if res.returncode != 0:
            raise RuntimeError(f"swift CryptoKit Ed25519 sign failed: {res.stderr.strip()}")
        sig = res.stdout.strip()
        if len(base64.b64decode(sig, validate=True)) != 64:
            raise RuntimeError(f"unexpected CryptoKit signature: {sig!r}")
        return sig


def verify_bytes_with_cryptokit(data: bytes, sig_b64: str, pub_b64: str) -> None:
    swift_src = """
import CryptoKit
import Foundation
let pub = Data(base64Encoded: CommandLine.arguments[1])!
let sig = Data(base64Encoded: CommandLine.arguments[2])!
let msg = try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[3]))
let key = try Curve25519.Signing.PublicKey(rawRepresentation: pub)
if !key.isValidSignature(sig, for: msg) { exit(1) }
"""
    with tempfile.TemporaryDirectory(prefix="quarry-ed25519-verify-swift-") as tmp:
        msg_path = pathlib.Path(tmp) / "msg.bin"
        msg_path.write_bytes(data)
        res = subprocess.run(
            ["swift", "-e", swift_src, pub_b64.strip(), sig_b64.strip(), str(msg_path)],
            capture_output=True,
            text=True,
            check=False,
        )
        if res.returncode != 0:
            raise RuntimeError(
                f"CryptoKit Ed25519 signature verification failed: {res.stderr.strip()}"
            )


def sign_bytes_with_openssl(data: bytes, seed: bytes) -> str:
    """Sign raw bytes with standard RFC 8032 Ed25519 via OpenSSL (or macOS CryptoKit fallback)."""
    openssl_bin = find_ed25519_openssl()
    if openssl_bin is None:
        if sys.platform == "darwin" and shutil.which("swift"):
            return sign_bytes_with_cryptokit(data, seed)
        raise RuntimeError("OpenSSL 3 (with Ed25519 support) or macOS swift is required to sign.")
    with tempfile.TemporaryDirectory(prefix="quarry-ed25519-") as tmp:
        tmp_path = pathlib.Path(tmp)
        key_der = tmp_path / "priv.der"
        msg_path = tmp_path / "msg.bin"
        sig_path = tmp_path / "sig.bin"
        key_der.write_bytes(ED25519_PKCS8_PREFIX + seed)
        os.chmod(key_der, 0o600)
        msg_path.write_bytes(data)
        res = subprocess.run(
            [
                openssl_bin,
                "pkeyutl",
                "-sign",
                "-inkey",
                str(key_der),
                "-keyform",
                "DER",
                "-rawin",
                "-in",
                str(msg_path),
                "-out",
                str(sig_path),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if res.returncode != 0:
            raise RuntimeError(f"openssl Ed25519 sign failed: {res.stderr.strip()}")
        sig = sig_path.read_bytes()
        if len(sig) != 64:
            raise RuntimeError(f"expected 64-byte Ed25519 signature, got {len(sig)} bytes")
        return base64.b64encode(sig).decode("ascii")


def verify_bytes_with_openssl(data: bytes, sig_b64: str, pub_b64: str) -> None:
    pub = base64.b64decode(pub_b64.strip(), validate=True)
    sig = base64.b64decode(sig_b64.strip(), validate=True)
    if len(pub) != 32 or len(sig) != 64:
        raise ValueError("invalid Ed25519 public key or signature length")
    openssl_bin = find_ed25519_openssl()
    if openssl_bin is None:
        if sys.platform == "darwin" and shutil.which("swift"):
            verify_bytes_with_cryptokit(data, sig_b64, pub_b64)
            return
        raise RuntimeError("OpenSSL 3 (with Ed25519 support) or macOS swift is required to verify.")
    with tempfile.TemporaryDirectory(prefix="quarry-ed25519-verify-") as tmp:
        tmp_path = pathlib.Path(tmp)
        pub_der = tmp_path / "pub.der"
        msg_path = tmp_path / "msg.bin"
        sig_path = tmp_path / "sig.bin"
        pub_der.write_bytes(ED25519_SPKI_PREFIX + pub)
        msg_path.write_bytes(data)
        sig_path.write_bytes(sig)
        res = subprocess.run(
            [
                openssl_bin,
                "pkeyutl",
                "-verify",
                "-pubin",
                "-inkey",
                str(pub_der),
                "-keyform",
                "DER",
                "-rawin",
                "-in",
                str(msg_path),
                "-sigfile",
                str(sig_path),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if res.returncode != 0:
            raise RuntimeError(
                f"Ed25519 signature verification failed: {res.stderr.strip() or res.stdout.strip()}"
            )


def sign_file_with_sparkle(
    file_path: pathlib.Path,
    sign_update_bin: str,
    *,
    seed: bytes | None,
    account: str | None,
) -> str:
    cmd = [sign_update_bin, "-p"]
    stdin_data = None
    if seed is not None:
        cmd.extend(["--ed-key-file", "-"])
        stdin_data = base64.b64encode(seed).decode("ascii") + "\n"
    elif account:
        cmd.extend(["--account", account])
    cmd.append(str(file_path))
    res = subprocess.run(
        cmd,
        input=stdin_data,
        capture_output=True,
        text=True,
        check=False,
    )
    if res.returncode != 0:
        raise RuntimeError(f"sign_update failed: {res.stderr.strip()}")
    sig = res.stdout.strip()
    if len(base64.b64decode(sig, validate=True)) != 64:
        raise RuntimeError(f"unexpected signature from sign_update: {sig!r}")
    return sig


def sign_payload(
    data: bytes,
    *,
    seed: bytes | None,
    sign_update_bin: str | None,
    account: str | None,
) -> str:
    if seed is not None:
        return sign_bytes_with_openssl(data, seed)
    if sign_update_bin:
        with tempfile.TemporaryDirectory(prefix="quarry-sign-") as tmp:
            p = pathlib.Path(tmp) / "payload.bin"
            p.write_bytes(data)
            return sign_file_with_sparkle(p, sign_update_bin, seed=None, account=account)
    raise RuntimeError(
        "No Ed25519 signing key provided: pass --ed-key-file, set QUARRY_UPDATE_SIGNING_KEY_B64, "
        "or pass --sign-update with Keychain --account."
    )


def format_rfc2822(iso_timestamp: str) -> str:
    cleaned = iso_timestamp.strip()
    if cleaned.endswith("Z"):
        cleaned = cleaned[:-1] + "+00:00"
    parsed = dt.datetime.fromisoformat(cleaned)
    if parsed.tzinfo is None:
        parsed = parsed.replace(tzinfo=dt.timezone.utc)
    return email.utils.format_datetime(parsed.astimezone(dt.timezone.utc))


def build_appcast_xml(items: list[dict], *, feed_title: str = "Quarry Updates") -> str:
    lines = [
        '<?xml version="1.0" encoding="utf-8"?>',
        f'<rss version="2.0" xmlns:sparkle="{SPARKLE_NS}" xmlns:dc="http://purl.org/dc/elements/1.1/">',
        "  <channel>",
        f"    <title>{escape(feed_title)}</title>",
        "    <link>https://quarrycsv.com/</link>",
        "    <description>Official signed Quarry desktop updates.</description>",
        "    <language>en</language>",
    ]
    for item in items:
        lines.append("    <item>")
        lines.append(f"      <title>{escape(item['title'])}</title>")
        lines.append(f"      <pubDate>{escape(item['pub_date'])}</pubDate>")
        lines.append(f"      <sparkle:version>{escape(str(item['build']))}</sparkle:version>")
        lines.append(
            f"      <sparkle:shortVersionString>{escape(item['version'])}</sparkle:shortVersionString>"
        )
        if item.get("channel"):
            lines.append(
                f"      <sparkle:channel>{escape(item['channel'])}</sparkle:channel>"
            )
        lines.append(
            f"      <sparkle:minimumSystemVersion>{escape(item.get('min_macos', '11.0'))}</sparkle:minimumSystemVersion>"
        )
        if item.get("release_notes_url"):
            lines.append(
                f"      <sparkle:releaseNotesLink>{escape(item['release_notes_url'])}</sparkle:releaseNotesLink>"
            )
        if item.get("summary"):
            lines.append(f"      <description>{escape(item['summary'])}</description>")
        lines.append(
            "      <enclosure "
            f'url="{escape(item["enclosure_url"])}" '
            f'length="{int(item["enclosure_length"])}" '
            'type="application/octet-stream" '
            f'sparkle:edSignature="{escape(item["ed_signature"])}" />'
        )
        lines.append("    </item>")
    lines.extend(["  </channel>", "</rss>", ""])
    xml_text = "\n".join(lines)
    # Validate well-formed XML before returning.
    ET.fromstring(xml_text)
    return xml_text


def write_static_site_helpers(out_dir: pathlib.Path) -> None:
    (out_dir / "_headers").write_text(
        "/*\n"
        "  X-Content-Type-Options: nosniff\n"
        "  Referrer-Policy: no-referrer\n"
        "  Content-Security-Policy: default-src 'none'\n"
        "  Cache-Control: public, max-age=300\n",
        encoding="utf-8",
    )
    (out_dir / "index.html").write_text(
        "<!doctype html>\n"
        "<html lang=\"en\">\n"
        "<head><meta charset=\"utf-8\"><title>Quarry Updates</title></head>\n"
        "<body>\n"
        "<h1>Quarry Signed Update Feeds</h1>\n"
        "<p>Static, zero-telemetry update metadata for <a href=\"https://github.com/danchamorro/quarry\">Quarry</a>.</p>\n"
        "<ul>\n"
        "  <li><a href=\"/appcast.xml\">appcast.xml</a> (macOS Sparkle 2)</li>\n"
        "  <li><a href=\"/latest.json\">latest.json</a> (Linux / cross-platform manifest)</li>\n"
        "  <li><a href=\"/latest.json.sig\">latest.json.sig</a> (Ed25519 detached signature)</li>\n"
        "</ul>\n"
        "</body>\n"
        "</html>\n",
        encoding="utf-8",
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Generate and sign Quarry update feeds.")
    parser.add_argument("--tag", required=True, help="Release tag (e.g. v0.2.0-beta.8)")
    parser.add_argument("--build", required=True, type=int, help="Monotonic macOS CFBundleVersion")
    parser.add_argument(
        "--published-at",
        default=dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        help="ISO-8601 UTC publication timestamp",
    )
    parser.add_argument("--summary", required=True, help="Short 1-sentence release summary")
    parser.add_argument("--release-notes-url", required=True, help="HTTPS release notes URL")
    parser.add_argument("--macos-zip-url", required=True, help="macOS Sparkle update archive URL")
    parser.add_argument("--macos-zip-file", help="Local macOS ZIP file to sign & measure")
    parser.add_argument("--macos-zip-length", type=int, help="Explicit byte length if not signing local file")
    parser.add_argument("--macos-zip-signature", help="Explicit base64 EdDSA signature if already signed")
    parser.add_argument("--macos-dmg-url", default="")
    parser.add_argument("--linux-x86-64-deb-url", default="")
    parser.add_argument("--linux-arm64-deb-url", default="")
    parser.add_argument("--linux-x86-64-tar-url", default="")
    parser.add_argument("--linux-arm64-tar-url", default="")
    parser.add_argument("--min-macos", default="11.0")
    parser.add_argument("--existing-manifest", help="Existing latest.json to preserve the other channel")
    parser.add_argument("--ed-key-file", help="Path to 32-byte base64 Ed25519 private seed file")
    parser.add_argument(
        "--ed-key-env",
        default="QUARRY_UPDATE_SIGNING_KEY_B64",
        help="Env var holding 32-byte base64 Ed25519 private seed",
    )
    parser.add_argument("--sign-update", help="Path to Sparkle sign_update binary")
    parser.add_argument("--account", default="quarry-updates", help="Keychain account for sign_update")
    parser.add_argument("--verify-public-key", help="Base64 32-byte Ed25519 public key to verify outputs")
    parser.add_argument("--allow-loopback-http", action="store_true", help="Allow http://127.0.0.1 for local tests")
    parser.add_argument("--out-dir", required=True, help="Output directory for appcast.xml, latest.json, latest.json.sig")
    args = parser.parse_args(argv)

    version, is_prerelease = parse_tag(args.tag)
    if args.build <= 0:
        raise ValueError("--build must be a positive integer")

    validate_url(args.release_notes_url, allow_loopback_http=args.allow_loopback_http)
    validate_url(args.macos_zip_url, allow_loopback_http=args.allow_loopback_http)

    assets: dict[str, str] = {"macos_arm64_zip": args.macos_zip_url}
    for key, val in (
        ("macos_arm64_dmg", args.macos_dmg_url),
        ("linux_x86_64_deb", args.linux_x86_64_deb_url),
        ("linux_arm64_deb", args.linux_arm64_deb_url),
        ("linux_x86_64_tar", args.linux_x86_64_tar_url),
        ("linux_arm64_tar", args.linux_arm64_tar_url),
    ):
        if val:
            validate_url(val, allow_loopback_http=args.allow_loopback_http)
            assets[key] = val

    seed = load_private_seed_b64(args.ed_key_file, args.ed_key_env)
    sign_update_bin = args.sign_update or shutil.which("sign_update")

    if args.macos_zip_file:
        zip_path = pathlib.Path(args.macos_zip_file)
        zip_bytes = zip_path.read_bytes()
        zip_length = len(zip_bytes)
        zip_sig = sign_payload(
            zip_bytes,
            seed=seed,
            sign_update_bin=sign_update_bin,
            account=args.account,
        )
        if args.verify_public_key:
            verify_bytes_with_openssl(zip_bytes, zip_sig, args.verify_public_key)
    else:
        if not args.macos_zip_length or not args.macos_zip_signature:
            raise ValueError(
                "Pass --macos-zip-file OR both --macos-zip-length and --macos-zip-signature."
            )
        zip_length = args.macos_zip_length
        zip_sig = args.macos_zip_signature.strip()

    existing_stable = None
    existing_beta = None
    if args.existing_manifest and pathlib.Path(args.existing_manifest).is_file():
        prev = json.loads(pathlib.Path(args.existing_manifest).read_text(encoding="utf-8"))
        existing_stable = prev.get("stable")
        existing_beta = prev.get("beta")

    entry = {
        "version": version,
        "tag": args.tag,
        "build": args.build,
        "published_at": args.published_at,
        "release_notes_url": args.release_notes_url,
        "summary": args.summary.strip(),
        "assets": assets,
    }

    stable_entry = existing_stable
    beta_entry = existing_beta
    if is_prerelease:
        beta_entry = entry
    else:
        stable_entry = entry

    manifest = {
        "schema_version": 1,
        "generated_at": dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "stable": stable_entry,
        "beta": beta_entry,
    }
    manifest_bytes = (json.dumps(manifest, indent=2, sort_keys=False) + "\n").encode("utf-8")
    manifest_sig = sign_payload(
        manifest_bytes,
        seed=seed,
        sign_update_bin=sign_update_bin,
        account=args.account,
    )
    if args.verify_public_key:
        verify_bytes_with_openssl(manifest_bytes, manifest_sig, args.verify_public_key)

    appcast_items = [
        {
            "title": f"Quarry {version}",
            "version": version,
            "build": args.build,
            "channel": "beta" if is_prerelease else None,
            "pub_date": format_rfc2822(args.published_at),
            "min_macos": args.min_macos,
            "release_notes_url": args.release_notes_url,
            "summary": args.summary.strip(),
            "enclosure_url": args.macos_zip_url,
            "enclosure_length": zip_length,
            "ed_signature": zip_sig,
        }
    ]
    appcast_xml = build_appcast_xml(appcast_items)

    out_dir = pathlib.Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "latest.json").write_bytes(manifest_bytes)
    (out_dir / "latest.json.sig").write_text(manifest_sig + "\n", encoding="utf-8")
    (out_dir / "appcast.xml").write_text(appcast_xml, encoding="utf-8")
    write_static_site_helpers(out_dir)

    print(f"Generated signed update feeds in {out_dir}:")
    print(f"  appcast.xml     (tag={args.tag}, build={args.build}, channel={'beta' if is_prerelease else 'stable'})")
    print(f"  latest.json     ({len(manifest_bytes)} bytes)")
    print(f"  latest.json.sig (verified={bool(args.verify_public_key)})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
