#!/usr/bin/env python3
"""Generate and Ed25519-sign Quarry's static update feeds (`appcast.xml`, `latest.json`,
and `latest.json.sig`) for https://updates.quarrycsv.com/.

Zero third-party Python dependencies: signs via Sparkle's `sign_update` (when supplied),
standard `openssl pkeyutl -sign -rawin`, or macOS `swift` CryptoKit (reading the private
seed from stdin so key material never enters process arguments).
"""

from __future__ import annotations

import argparse
import base64
import datetime as dt
import email.utils
import hashlib
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.parse
import xml.etree.ElementTree as ET
from xml.sax.saxutils import escape

SPARKLE_NS = "http://www.andymatuschak.org/xml-namespaces/sparkle"
SPARKLE_SIG_MARKER = "<!-- sparkle-signatures:\n"
SPARKLE_SIGN_WARNING = (
    "<!-- sparkle-sign-warning:\n"
    "IMPORTANT: This file was signed by Sparkle. Any modifications to this file requires "
    "re-signing this file with generate_appcast or sign_update! The signed signature will "
    "be embedded at the end of this file.\n"
    "-->\n"
)

# RFC 8410 PKCS#8 Ed25519 PrivateKeyInfo prefix (16 bytes) + 32-byte raw seed.
ED25519_PKCS8_PREFIX = bytes.fromhex("302e020100300506032b657004220420")
# RFC 8410 SubjectPublicKeyInfo prefix (12 bytes) + 32-byte raw public key.
ED25519_SPKI_PREFIX = bytes.fromhex("302a300506032b6570032100")

SEMVER_NUM_RE = r"(?:0|[1-9][0-9]*)"
SEMVER_PRE_ID_RE = r"(?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*)"
TAG_RE = re.compile(
    rf"^v({SEMVER_NUM_RE}\.{SEMVER_NUM_RE}\.{SEMVER_NUM_RE})(?:-({SEMVER_PRE_ID_RE}(?:\.{SEMVER_PRE_ID_RE})*))?$"
)
ALLOWED_ASSET_KEYS = {
    "macos_arm64_zip",
    "macos_arm64_dmg",
    "linux_x86_64_deb",
    "linux_arm64_deb",
    "linux_x86_64_tar",
    "linux_arm64_tar",
}
LINUX_DIGEST_REQUIRED_KEYS = (
    "linux_x86_64_deb",
    "linux_arm64_deb",
    "linux_x86_64_tar",
    "linux_arm64_tar",
)
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")


def validate_sha256(digest: str, *, label: str = "sha256") -> str:
    if not isinstance(digest, str) or not SHA256_RE.match(digest):
        raise ValueError(f"invalid lowercase 64-hex SHA-256 digest for {label}: {digest!r}")
    return digest


def load_sha256sums_files(paths: list[str]) -> dict[str, str]:
    """Parses standard `sha256sum` / `shasum -a 256` files mapping basename -> lowercase hex digest."""
    by_name: dict[str, str] = {}
    for p in paths:
        for raw_line in pathlib.Path(p).read_text(encoding="utf-8").splitlines():
            line = raw_line.strip()
            if not line:
                continue
            parts = line.split(None, 1)
            if len(parts) != 2:
                raise ValueError(f"malformed SHA256SUMS line in {p}: {raw_line!r}")
            digest = validate_sha256(parts[0].lower(), label=f"{p}:{parts[1]}")
            filename = parts[1].lstrip("*").strip()
            basename = pathlib.PurePosixPath(filename).name
            if basename in by_name and by_name[basename] != digest:
                raise ValueError(f"conflicting SHA-256 digests for {basename} in {p}")
            by_name[basename] = digest
    return by_name


def _path_has_traversal(path: str) -> bool:
    if "\\" in path:
        return True
    lower = path.lower()
    if "%2e" in lower or "%2f" in lower or "%5c" in lower:
        return True
    for seg in path.split("/"):
        if seg in (".", ".."):
            return True
    return False


def validate_url(url: str, *, allow_loopback_http: bool = False) -> str:
    if not url or len(url) > 512 or any(ord(c) <= 0x20 or ord(c) == 0x7F for c in url):
        raise ValueError(f"invalid URL: {url!r}")
    parsed = urllib.parse.urlsplit(url)
    if parsed.username is not None or parsed.password is not None:
        raise ValueError(f"URL must not contain userinfo: {url!r}")
    if parsed.query or parsed.fragment or "?" in url or "#" in url:
        raise ValueError(f"URL must not contain query parameters or fragments: {url!r}")
    if _path_has_traversal(parsed.path):
        raise ValueError(f"URL path contains forbidden traversal segments: {url!r}")

    host = (parsed.hostname or "").lower()
    if parsed.scheme == "https":
        if parsed.port is not None:
            raise ValueError(f"HTTPS release URL must not specify an explicit port: {url!r}")
        if host == "github.com":
            if parsed.path == "/danchamorro/quarry/releases" or parsed.path.startswith(
                "/danchamorro/quarry/releases/"
            ):
                return url
            raise ValueError(f"GitHub URL is outside Quarry's releases path: {url!r}")
        if host in ("quarrycsv.com", "updates.quarrycsv.com"):
            if parsed.path == "" or parsed.path.startswith("/"):
                return url
        raise ValueError(f"URL host is not in Quarry's allowed host list: {url!r}")

    if allow_loopback_http and parsed.scheme == "http":
        if host in ("127.0.0.1", "localhost", "::1") and parsed.port is not None:
            return url

    raise ValueError(f"URL is not allowed: {url!r}")


def parse_tag(tag: str) -> tuple[str, bool]:
    if not isinstance(tag, str) or tag != tag.strip():
        raise ValueError(f"invalid release tag: {tag!r}")
    m = TAG_RE.match(tag)
    if not m:
        raise ValueError(f"invalid release tag: {tag!r}")
    version = tag[1:]
    is_prerelease = m.group(2) is not None
    return version, is_prerelease


def compare_semver(a: str, b: str) -> int:
    """Compares two canonical SemVer 2.0.0 version strings (without leading 'v')."""
    ma = TAG_RE.match(f"v{a}")
    mb = TAG_RE.match(f"v{b}")
    if not ma or not mb:
        raise ValueError(f"cannot compare invalid SemVer strings: {a!r}, {b!r}")
    core_a = tuple(int(p) for p in ma.group(1).split("."))
    core_b = tuple(int(p) for p in mb.group(1).split("."))
    if core_a != core_b:
        return -1 if core_a < core_b else 1
    pre_a, pre_b = ma.group(2), mb.group(2)
    if pre_a is None and pre_b is None:
        return 0
    if pre_a is None:
        return 1  # stable > prerelease
    if pre_b is None:
        return -1
    parts_a = pre_a.split(".")
    parts_b = pre_b.split(".")
    for pa, pb in zip(parts_a, parts_b):
        na = pa.isdigit()
        nb = pb.isdigit()
        if na and nb:
            ia, ib = int(pa), int(pb)
            if ia != ib:
                return -1 if ia < ib else 1
        elif na != nb:
            return -1 if na else 1  # numeric < non-numeric
        elif pa != pb:
            return -1 if pa < pb else 1
    if len(parts_a) != len(parts_b):
        return -1 if len(parts_a) < len(parts_b) else 1
    return 0


def validate_release_freshness(
    channel_key: str,
    cand_version: str,
    cand_build: int,
    existing_version: str,
    existing_build: int,
) -> None:
    """Ensures a same-channel publication never regresses SemVer or stalls/regresses Sparkle build."""
    cmp_v = compare_semver(cand_version, existing_version)
    if cmp_v < 0:
        raise ValueError(
            f"refusing regressive {channel_key} publication: candidate v{cand_version} "
            f"(build {cand_build}) is older than existing v{existing_version} (build {existing_build})"
        )
    if cmp_v > 0 and cand_build <= existing_build:
        raise ValueError(
            f"refusing {channel_key} publication: newer version v{cand_version} "
            f"(build {cand_build}) must advance Sparkle build above existing build {existing_build}"
        )
    if cmp_v == 0 and cand_build < existing_build:
        raise ValueError(
            f"refusing regressive {channel_key} build: v{cand_version} build {cand_build} "
            f"is lower than existing build {existing_build}"
        )


def verify_existing_channel_consistency(
    channel_name: str,
    manifest_entry: dict | None,
    appcast_item: dict | None,
) -> None:
    if manifest_entry is None and appcast_item is None:
        return
    if manifest_entry is None or appcast_item is None:
        raise ValueError(
            f"existing latest.json and appcast.xml disagree on presence of {channel_name!r} channel"
        )
    if manifest_entry["version"] != appcast_item["version"]:
        raise ValueError(
            f"existing latest.json ({manifest_entry['version']!r}) and appcast.xml "
            f"({appcast_item['version']!r}) disagree on {channel_name!r} version"
        )
    if manifest_entry["build"] != appcast_item["build"]:
        raise ValueError(
            f"existing latest.json (build {manifest_entry['build']}) and appcast.xml "
            f"(build {appcast_item['build']}) disagree on {channel_name!r} build"
        )
    manifest_zip = manifest_entry.get("assets", {}).get("macos_arm64_zip")
    if manifest_zip and manifest_zip != appcast_item["enclosure_url"]:
        raise ValueError(
            f"existing latest.json ({manifest_zip!r}) and appcast.xml "
            f"({appcast_item['enclosure_url']!r}) disagree on {channel_name!r} macOS ZIP URL"
        )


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
    """Signs raw bytes with macOS CryptoKit Ed25519, passing the private seed via stdin only."""
    swift_src = """
import CryptoKit
import Foundation
let stdinData = FileHandle.standardInput.readDataToEndOfFile()
guard let seedStr = String(data: stdinData, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines),
      let seed = Data(base64Encoded: seedStr) else {
    fputs("invalid Ed25519 seed on stdin\\n", stderr)
    exit(2)
}
let msg = try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1]))
let key = try Curve25519.Signing.PrivateKey(rawRepresentation: seed)
let sig = try key.signature(for: msg)
print(sig.base64EncodedString())
"""
    with tempfile.TemporaryDirectory(prefix="quarry-ed25519-swift-") as tmp:
        msg_path = pathlib.Path(tmp) / "msg.bin"
        msg_path.write_bytes(data)
        res = subprocess.run(
            ["swift", "-e", swift_src, str(msg_path)],
            input=base64.b64encode(seed).decode("ascii") + "\n",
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


def validate_manifest_channel_entry(
    entry: object,
    *,
    expected_prerelease: bool,
    allow_loopback_http: bool,
) -> dict:
    if not isinstance(entry, dict):
        raise ValueError("manifest channel entry must be an object")
    tag = entry.get("tag")
    version_field = entry.get("version")
    version, is_prerelease = parse_tag(tag)
    if version_field != version:
        raise ValueError(f"manifest channel version {version_field!r} does not match tag {tag!r}")
    if is_prerelease != expected_prerelease:
        raise ValueError(f"manifest channel tag {tag!r} has wrong prerelease classification")
    build = entry.get("build")
    if not isinstance(build, int) or isinstance(build, bool) or build <= 0:
        raise ValueError(f"manifest channel build must be positive int, got {build!r}")
    published_at = entry.get("published_at")
    if not isinstance(published_at, str) or not published_at.strip():
        raise ValueError("manifest channel published_at is required")
    format_rfc2822(published_at)
    notes_url = validate_url(
        str(entry.get("release_notes_url", "")), allow_loopback_http=allow_loopback_http
    )
    summary = entry.get("summary", "")
    if not isinstance(summary, str) or len(summary) > 1024:
        raise ValueError("manifest channel summary is invalid")
    raw_assets = entry.get("assets")
    if not isinstance(raw_assets, dict):
        raise ValueError("manifest channel assets must be an object")
    validated_assets: dict[str, str] = {}
    for k, v in raw_assets.items():
        if k not in ALLOWED_ASSET_KEYS:
            raise ValueError(f"unexpected asset key in manifest: {k!r}")
        if not isinstance(v, str):
            raise ValueError(f"asset URL for {k!r} must be a string")
        validated_assets[k] = validate_url(v, allow_loopback_http=allow_loopback_http)
    raw_digests = entry.get("asset_sha256")
    validated_digests: dict[str, str] = {}
    if raw_digests is not None:
        if not isinstance(raw_digests, dict):
            raise ValueError("manifest channel asset_sha256 must be an object")
        for k, v in raw_digests.items():
            if k not in ALLOWED_ASSET_KEYS:
                raise ValueError(f"unexpected asset_sha256 key in manifest: {k!r}")
            validated_digests[k] = validate_sha256(str(v), label=k)
    for req_key in LINUX_DIGEST_REQUIRED_KEYS:
        if req_key in validated_assets and req_key not in validated_digests:
            raise ValueError(f"missing SHA-256 digest in asset_sha256 for {req_key!r}")
    out = {
        "version": version,
        "tag": tag,
        "build": build,
        "published_at": published_at.strip(),
        "release_notes_url": notes_url,
        "summary": summary.strip(),
        "assets": validated_assets,
    }
    if validated_digests:
        out["asset_sha256"] = validated_digests
    return out


def load_verified_existing_manifest(
    manifest_path: pathlib.Path,
    sig_path: pathlib.Path,
    pub_b64: str,
    *,
    allow_loopback_http: bool,
) -> tuple[dict | None, dict | None]:
    manifest_bytes = manifest_path.read_bytes()
    sig_b64 = sig_path.read_text(encoding="utf-8").strip()
    verify_bytes_with_openssl(manifest_bytes, sig_b64, pub_b64)
    prev = json.loads(manifest_bytes.decode("utf-8"))
    if not isinstance(prev, dict) or prev.get("schema_version") != 1:
        raise ValueError("existing manifest must be a schema_version=1 JSON object")
    stable = prev.get("stable")
    beta = prev.get("beta")
    validated_stable = (
        validate_manifest_channel_entry(
            stable, expected_prerelease=False, allow_loopback_http=allow_loopback_http
        )
        if stable is not None
        else None
    )
    validated_beta = (
        validate_manifest_channel_entry(
            beta, expected_prerelease=True, allow_loopback_http=allow_loopback_http
        )
        if beta is not None
        else None
    )
    return validated_stable, validated_beta


def sign_appcast_xml(
    unsigned_xml: str,
    *,
    seed: bytes | None,
    sign_update_bin: str | None,
    account: str | None,
) -> str:
    """Signs `unsigned_xml` using Sparkle 2.10+'s embedded `<!-- sparkle-signatures: ... -->` format."""
    body_bytes = unsigned_xml.encode("utf-8")
    sig_b64 = sign_payload(
        body_bytes,
        seed=seed,
        sign_update_bin=sign_update_bin,
        account=account,
    )
    return (
        f"{unsigned_xml}"
        f"{SPARKLE_SIG_MARKER}"
        f"edSignature: {sig_b64}\n"
        f"length: {len(body_bytes)}\n"
        "-->\n"
    )


def verify_signed_appcast_bytes(raw_bytes: bytes, pub_b64: str) -> ET.Element:
    """Verifies Sparkle 2.10+'s embedded appcast Ed25519 signature before parsing XML."""
    marker = SPARKLE_SIG_MARKER.encode("utf-8")
    idx = raw_bytes.rfind(marker)
    if idx < 0:
        raise RuntimeError("appcast.xml is missing Sparkle embedded signature block")
    signed_prefix = raw_bytes[:idx]
    trailer = raw_bytes[idx + len(marker) :].decode("utf-8")
    end_idx = trailer.find("-->")
    if end_idx < 0:
        raise RuntimeError("appcast.xml signature comment is unterminated")
    fields: dict[str, str] = {}
    for line in trailer[:end_idx].splitlines():
        line = line.strip()
        if not line or ":" not in line:
            continue
        k, v = line.split(":", 1)
        fields[k.strip()] = v.strip()
    sig_b64 = fields.get("edSignature")
    length_str = fields.get("length")
    if not sig_b64 or not length_str:
        raise RuntimeError("appcast.xml signature block is missing edSignature or length")
    expected_len = int(length_str)
    if expected_len != len(signed_prefix):
        raise RuntimeError(
            f"appcast.xml signed byte length mismatch: expected {expected_len}, got {len(signed_prefix)}"
        )
    verify_bytes_with_openssl(signed_prefix, sig_b64, pub_b64)
    return ET.fromstring(raw_bytes.decode("utf-8"))


def load_verified_existing_appcast_items(
    appcast_path: pathlib.Path,
    pub_b64: str,
    *,
    allow_loopback_http: bool,
) -> dict[str, dict]:
    """Loads and validates authenticated per-channel items ('stable' / 'beta') from an existing signed appcast."""
    root = verify_signed_appcast_bytes(appcast_path.read_bytes(), pub_b64)
    channel_el = root.find("channel")
    if channel_el is None:
        raise ValueError("existing appcast.xml is missing <channel>")
    ns = {"sparkle": SPARKLE_NS}
    by_channel: dict[str, dict] = {}
    for item_el in channel_el.findall("item"):
        title = (item_el.findtext("title") or "").strip()
        pub_date = (item_el.findtext("pubDate") or "").strip()
        build_text = (item_el.findtext("sparkle:version", namespaces=ns) or "").strip()
        short_ver = (item_el.findtext("sparkle:shortVersionString", namespaces=ns) or "").strip()
        ch_text = (item_el.findtext("sparkle:channel", namespaces=ns) or "").strip()
        min_macos = (
            item_el.findtext("sparkle:minimumSystemVersion", namespaces=ns) or "11.0"
        ).strip()
        full_notes = (
            item_el.findtext("sparkle:fullReleaseNotesLink", namespaces=ns) or ""
        ).strip()
        desc = (item_el.findtext("description") or "").strip()
        enclosure = item_el.find("enclosure")
        if enclosure is None:
            raise ValueError("existing appcast item is missing <enclosure>")
        enclosure_url = validate_url(
            enclosure.attrib.get("url", ""), allow_loopback_http=allow_loopback_http
        )
        enclosure_length = int(enclosure.attrib.get("length", "0"))
        ed_sig = enclosure.attrib.get(f"{{{SPARKLE_NS}}}edSignature", "").strip()
        if enclosure_length <= 0 or len(base64.b64decode(ed_sig, validate=True)) != 64:
            raise ValueError("existing appcast item has invalid enclosure length or edSignature")
        if full_notes:
            validate_url(full_notes, allow_loopback_http=allow_loopback_http)
        build = int(build_text)
        if build <= 0:
            raise ValueError(f"existing appcast item has invalid build: {build_text!r}")
        _, is_pre = parse_tag(f"v{short_ver}")
        key = "beta" if ch_text == "beta" else "stable"
        if (key == "beta") != is_pre:
            raise ValueError(f"existing appcast item {short_ver!r} does not match channel {key!r}")
        if key not in by_channel:
            by_channel[key] = {
                "title": title or f"Quarry {short_ver}",
                "version": short_ver,
                "build": build,
                "channel": "beta" if key == "beta" else None,
                "pub_date": pub_date,
                "min_macos": min_macos,
                "release_notes_url": full_notes,
                "summary": desc,
                "summary_is_html": desc.startswith("<"),
                "enclosure_url": enclosure_url,
                "enclosure_length": enclosure_length,
                "ed_signature": ed_sig,
            }
    return by_channel


def render_embedded_release_notes_html(version: str, summary: str, release_notes_url: str) -> str:
    safe_ver = escape(version)
    safe_summary = escape(summary.strip()) if summary.strip() else f"Quarry v{safe_ver} is available."
    safe_url = escape(release_notes_url)
    html = (
        f"<h3>Quarry v{safe_ver}</h3>"
        f"<p>{safe_summary}</p>"
        f'<p>Full release notes: <a href="{safe_url}">{safe_url}</a></p>'
    )
    return html.replace("]]>", "]]]]><![CDATA[>")


def build_appcast_xml(items: list[dict], *, feed_title: str = "Quarry Updates") -> str:
    lines = [
        '<?xml version="1.0" encoding="utf-8"?>',
        SPARKLE_SIGN_WARNING.rstrip("\n"),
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
                f"      <sparkle:fullReleaseNotesLink>{escape(item['release_notes_url'])}</sparkle:fullReleaseNotesLink>"
            )
        if item.get("summary_is_html") and item.get("summary"):
            safe_cdata = item["summary"].replace("]]>", "]]]]><![CDATA[>")
            lines.append(f"      <description><![CDATA[{safe_cdata}]]></description>")
        else:
            embedded_html = render_embedded_release_notes_html(
                item["version"],
                item.get("summary", ""),
                item.get("release_notes_url", "https://github.com/danchamorro/quarry/releases"),
            )
            lines.append(f"      <description><![CDATA[{embedded_html}]]></description>")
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
        "  <li><a href=\"/appcast.xml\">appcast.xml</a> (signed macOS Sparkle 2 feed)</li>\n"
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
    parser.add_argument("--macos-zip-sha256", default="")
    parser.add_argument("--macos-dmg-sha256", default="")
    parser.add_argument("--linux-x86-64-deb-sha256", default="")
    parser.add_argument("--linux-arm64-deb-sha256", default="")
    parser.add_argument("--linux-x86-64-tar-sha256", default="")
    parser.add_argument("--linux-arm64-tar-sha256", default="")
    parser.add_argument(
        "--sha256sums-file",
        action="append",
        default=[],
        help="SHA256SUMS-*.txt file(s) used to bind asset SHA-256 digests into latest.json",
    )
    parser.add_argument("--min-macos", default="11.0")
    parser.add_argument(
        "--existing-manifest",
        help="Previously published latest.json to preserve the other channel (requires --existing-manifest-sig and --verify-public-key)",
    )
    parser.add_argument(
        "--existing-manifest-sig",
        help="Detached Ed25519 signature (latest.json.sig) authenticating --existing-manifest",
    )
    parser.add_argument(
        "--existing-appcast",
        help="Previously published signed appcast.xml to preserve the other macOS channel (requires --verify-public-key)",
    )
    parser.add_argument(
        "--allow-empty-existing",
        action="store_true",
        help="Explicitly allow initial bootstrap publication with no previous feed",
    )
    parser.add_argument("--ed-key-file", help="Path to 32-byte base64 Ed25519 private seed file")
    parser.add_argument(
        "--ed-key-env",
        default="QUARRY_UPDATE_SIGNING_KEY_B64",
        help="Env var holding 32-byte base64 Ed25519 private seed",
    )
    parser.add_argument("--sign-update", help="Path to Sparkle sign_update binary")
    parser.add_argument("--account", default="quarry-updates", help="Keychain account for sign_update")
    parser.add_argument("--verify-public-key", help="Base64 32-byte Ed25519 public key to verify inputs and outputs")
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

    sums_by_name = load_sha256sums_files(args.sha256sums_file) if args.sha256sums_file else {}
    asset_sha256: dict[str, str] = {}
    for key, explicit_sha in (
        ("macos_arm64_zip", args.macos_zip_sha256),
        ("macos_arm64_dmg", args.macos_dmg_sha256),
        ("linux_x86_64_deb", args.linux_x86_64_deb_sha256),
        ("linux_arm64_deb", args.linux_arm64_deb_sha256),
        ("linux_x86_64_tar", args.linux_x86_64_tar_sha256),
        ("linux_arm64_tar", args.linux_arm64_tar_sha256),
    ):
        if explicit_sha:
            asset_sha256[key] = validate_sha256(explicit_sha.strip().lower(), label=key)
        elif key in assets:
            url_basename = pathlib.PurePosixPath(urllib.parse.urlsplit(assets[key]).path).name
            if url_basename in sums_by_name:
                asset_sha256[key] = sums_by_name[url_basename]

    if args.macos_zip_file:
        zip_path = pathlib.Path(args.macos_zip_file)
        zip_bytes = zip_path.read_bytes()
        zip_length = len(zip_bytes)
        computed_zip_sha = hashlib.sha256(zip_bytes).hexdigest()
        if "macos_arm64_zip" in asset_sha256 and asset_sha256["macos_arm64_zip"] != computed_zip_sha:
            raise ValueError("provided macOS ZIP SHA-256 does not match --macos-zip-file")
        asset_sha256["macos_arm64_zip"] = computed_zip_sha
        zip_sig = sign_payload(
            zip_bytes,
            seed=seed,
            sign_update_bin=sign_update_bin,
            account=args.account,
        )
        if args.verify_public_key:
            verify_bytes_with_openssl(zip_bytes, zip_sig, args.verify_public_key)
    else:
        if args.macos_zip_length is None or args.macos_zip_length <= 0 or not args.macos_zip_signature:
            raise ValueError(
                "Pass --macos-zip-file OR both positive --macos-zip-length and --macos-zip-signature."
            )
        zip_length = args.macos_zip_length
        zip_sig = args.macos_zip_signature.strip()
        if len(base64.b64decode(zip_sig, validate=True)) != 64:
            raise ValueError("--macos-zip-signature must be a valid 64-byte base64 Ed25519 signature")

    existing_stable = None
    existing_beta = None
    existing_appcast_by_channel: dict[str, dict] = {}

    existing_flags = [
        bool(args.existing_manifest),
        bool(args.existing_manifest_sig),
        bool(args.existing_appcast),
    ]
    if any(existing_flags):
        if args.allow_empty_existing:
            raise ValueError(
                "--allow-empty-existing cannot be combined with --existing-manifest/--existing-manifest-sig/--existing-appcast"
            )
        if not all(existing_flags):
            raise ValueError(
                "Non-bootstrap publication requires all three of --existing-manifest, "
                "--existing-manifest-sig, and --existing-appcast together."
            )
        if not args.verify_public_key:
            raise ValueError("Existing feed verification requires --verify-public-key")
        existing_stable, existing_beta = load_verified_existing_manifest(
            pathlib.Path(args.existing_manifest),
            pathlib.Path(args.existing_manifest_sig),
            args.verify_public_key,
            allow_loopback_http=args.allow_loopback_http,
        )
        existing_appcast_by_channel = load_verified_existing_appcast_items(
            pathlib.Path(args.existing_appcast),
            args.verify_public_key,
            allow_loopback_http=args.allow_loopback_http,
        )
        verify_existing_channel_consistency(
            "stable", existing_stable, existing_appcast_by_channel.get("stable")
        )
        verify_existing_channel_consistency(
            "beta", existing_beta, existing_appcast_by_channel.get("beta")
        )
    elif not args.allow_empty_existing:
        raise ValueError(
            "Pass --existing-manifest, --existing-manifest-sig, and --existing-appcast "
            "(or --allow-empty-existing for initial bootstrap)."
        )

    channel_key = "beta" if is_prerelease else "stable"
    existing_same_channel = existing_beta if is_prerelease else existing_stable
    if existing_same_channel is not None:
        validate_release_freshness(
            channel_key,
            version,
            args.build,
            existing_same_channel["version"],
            existing_same_channel["build"],
        )

    raw_entry = {
        "version": version,
        "tag": args.tag,
        "build": args.build,
        "published_at": args.published_at,
        "release_notes_url": args.release_notes_url,
        "summary": args.summary.strip(),
        "assets": assets,
        "asset_sha256": asset_sha256,
    }
    entry = validate_manifest_channel_entry(
        raw_entry,
        expected_prerelease=is_prerelease,
        allow_loopback_http=args.allow_loopback_http,
    )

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

    current_appcast_item = {
        "title": f"Quarry {version}",
        "version": version,
        "build": args.build,
        "channel": "beta" if is_prerelease else None,
        "pub_date": format_rfc2822(args.published_at),
        "min_macos": args.min_macos,
        "release_notes_url": args.release_notes_url,
        "summary": args.summary.strip(),
        "summary_is_html": False,
        "enclosure_url": args.macos_zip_url,
        "enclosure_length": zip_length,
        "ed_signature": zip_sig,
    }
    appcast_by_channel = dict(existing_appcast_by_channel)
    appcast_by_channel["beta" if is_prerelease else "stable"] = current_appcast_item

    # Stable item first when present, then beta item — preserves both channels cleanly.
    appcast_items: list[dict] = []
    if "stable" in appcast_by_channel:
        appcast_items.append(appcast_by_channel["stable"])
    if "beta" in appcast_by_channel:
        appcast_items.append(appcast_by_channel["beta"])

    unsigned_appcast_xml = build_appcast_xml(appcast_items)
    signed_appcast_xml = sign_appcast_xml(
        unsigned_appcast_xml,
        seed=seed,
        sign_update_bin=sign_update_bin,
        account=args.account,
    )
    if args.verify_public_key:
        verify_signed_appcast_bytes(signed_appcast_xml.encode("utf-8"), args.verify_public_key)

    out_dir = pathlib.Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "latest.json").write_bytes(manifest_bytes)
    (out_dir / "latest.json.sig").write_text(manifest_sig + "\n", encoding="utf-8")
    (out_dir / "appcast.xml").write_text(signed_appcast_xml, encoding="utf-8")
    write_static_site_helpers(out_dir)

    print(f"Generated signed update feeds in {out_dir}:")
    print(
        f"  appcast.xml     (tag={args.tag}, build={args.build}, "
        f"channels={','.join(appcast_by_channel.keys())}, signed=True)"
    )
    print(f"  latest.json     ({len(manifest_bytes)} bytes)")
    print(f"  latest.json.sig (verified={bool(args.verify_public_key)})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
