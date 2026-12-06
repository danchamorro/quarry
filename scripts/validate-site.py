#!/usr/bin/env python3
"""Validate static site integrity for quarrycsv.com before CI pass or deploy."""

from __future__ import annotations

import json
import os
import pathlib
import re
import stat
import sys
import xml.etree.ElementTree as ET


def reject_symlinks_and_escapes(site: pathlib.Path) -> str | None:
    if site.is_symlink() or not site.is_dir():
        return f"site root must be a regular directory (not a symlink): {site}"

    site_real = site.resolve(strict=True)
    for root, dirs, files in os.walk(site, followlinks=False):
        root_path = pathlib.Path(root)
        if root_path.is_symlink():
            return f"symlink directory rejected: {root_path}"
        if not root_path.resolve(strict=True).is_relative_to(site_real):
            return f"directory escapes site root: {root_path}"

        for name in dirs:
            if name.startswith("."):
                return f"hidden directory rejected inside site/: {(root_path / name).relative_to(site)}"
            entry = root_path / name
            st = os.lstat(entry)
            if stat.S_ISLNK(st.st_mode):
                return f"symlink directory rejected: {entry.relative_to(site)}"
            if not stat.S_ISDIR(st.st_mode):
                return f"non-directory entry rejected: {entry.relative_to(site)}"
            if not entry.resolve(strict=True).is_relative_to(site_real):
                return f"directory escapes site root: {entry.relative_to(site)}"

        for name in files:
            if name.startswith("."):
                return f"hidden file rejected inside site/: {(root_path / name).relative_to(site)}"
            entry = root_path / name
            st = os.lstat(entry)
            if stat.S_ISLNK(st.st_mode):
                return f"symlink file rejected: {entry.relative_to(site)}"
            if not stat.S_ISREG(st.st_mode):
                return f"non-regular file rejected: {entry.relative_to(site)}"
            if not entry.resolve(strict=True).is_relative_to(site_real):
                return f"file escapes site root: {entry.relative_to(site)}"

    return None


def main() -> int:
    repo_root = pathlib.Path(__file__).resolve().parent.parent
    site = repo_root / "site"

    symlink_err = reject_symlinks_and_escapes(site)
    if symlink_err:
        print(f"error: {symlink_err}", file=sys.stderr)
        return 1

    required = [
        "index.html",
        "macos/index.html",
        "omarchy/index.html",
        "404.html",
        "styles.css",
        "js/main.js",
        "js/motion.js",
        "js/dioramas.js",
        "js/grid.js",
        "js/query-parser.js",
        "js/race.js",
        "data/shipments.js",
        "media/quarry-showcase-1080p.mp4",
        "media/quarry-showcase-poster.jpg",
        "llms.txt",
        "sitemap.xml",
        "robots.txt",
        "_headers",
        "og-card.png",
        "favicon.ico",
        "favicon-48.png",
        "apple-touch-icon.png",
    ]
    missing = [p for p in required if not (site / p).is_file()]
    if missing:
        print(f"error: missing required site files: {missing}", file=sys.stderr)
        return 1

    # Validate sitemap.xml and expected URLs
    tree = ET.parse(site / "sitemap.xml")
    ns = {"sm": "http://www.sitemaps.org/schemas/sitemap/0.9"}
    locs = {el.text.strip() for el in tree.findall(".//sm:loc", ns) if el.text}
    expected_locs = {
        "https://quarrycsv.com/",
        "https://quarrycsv.com/macos/",
        "https://quarrycsv.com/omarchy/",
    }
    if locs != expected_locs:
        print(f"error: sitemap.xml URLs mismatch: got {sorted(locs)}", file=sys.stderr)
        return 1

    ld_re = re.compile(
        r'<script\s+type="application/ld\+json">(.*?)</script>', re.DOTALL
    )
    inline_script_re = re.compile(
        r'<script(?![^>]*\bsrc=)(?![^>]*\btype="application/ld\+json")[^>]*>', re.IGNORECASE
    )
    inline_style_re = re.compile(r'\sstyle\s*=', re.IGNORECASE)
    local_ref_re = re.compile(r'(?:src|href|poster)="(/[^"#?]*)"')
    srcset_re = re.compile(r'srcset="([^"]+)"')
    tag_ver_re = re.compile(r"v(\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?)")
    seen_versions: set[str] = set()

    def collect_jsonld_versions(obj: object) -> None:
        if isinstance(obj, dict):
            sv = obj.get("softwareVersion")
            if isinstance(sv, str) and sv.strip():
                seen_versions.add(sv.strip().lstrip("v"))
            for val in obj.values():
                collect_jsonld_versions(val)
        elif isinstance(obj, list):
            for item in obj:
                collect_jsonld_versions(item)

    for page in ("index.html", "macos/index.html", "omarchy/index.html", "404.html"):
        html = (site / page).read_text(encoding="utf-8")
        if "window.location.replace" in html:
            print(f"error: unexpected JS redirect in site/{page}", file=sys.stderr)
            return 1
        if inline_script_re.search(html):
            print(f"error: inline <script> violates strict CSP in site/{page}", file=sys.stderr)
            return 1
        if inline_style_re.search(html):
            print(f"error: inline style attribute violates strict CSP in site/{page}", file=sys.stderr)
            return 1

        if page != "404.html":
            blocks = ld_re.findall(html)
            if not blocks:
                print(f"error: missing JSON-LD in site/{page}", file=sys.stderr)
                return 1
            for block in blocks:
                collect_jsonld_versions(json.loads(block))
            seen_versions.update(tag_ver_re.findall(html))

        for rel in local_ref_re.findall(html):
            target = site / (rel.lstrip("/") + ("index.html" if rel.endswith("/") else ""))
            if not target.exists():
                print(
                    f"error: broken local reference in site/{page}: {rel}",
                    file=sys.stderr,
                )
                return 1

        for srcset in srcset_re.findall(html):
            for entry in srcset.split(","):
                url = entry.strip().split()[0]
                if url.startswith("/"):
                    target = site / url.lstrip("/")
                    if not target.exists():
                        print(
                            f"error: broken srcset asset in site/{page}: {url}",
                            file=sys.stderr,
                        )
                        return 1

    llms_text = (site / "llms.txt").read_text(encoding="utf-8")
    seen_versions.update(tag_ver_re.findall(llms_text))
    if len(seen_versions) != 1:
        print(
            f"error: inconsistent or missing release tags across site/: {sorted(seen_versions)}",
            file=sys.stderr,
        )
        return 1

    robots_text = (site / "robots.txt").read_text(encoding="utf-8")
    if "Sitemap: https://quarrycsv.com/sitemap.xml" not in robots_text:
        print("error: site/robots.txt missing Sitemap directive", file=sys.stderr)
        return 1

    # Ensure JS modules do not inject literal inline style attributes (blocked by strict style-src 'self' CSP)
    js_inline_style_re = re.compile(r'<[^>]+\sstyle\s*=\s*["\']', re.IGNORECASE)
    for js_file in sorted((site / "js").glob("*.js")):
        js_text = js_file.read_text(encoding="utf-8")
        if js_inline_style_re.search(js_text):
            print(
                f"error: generated inline style attribute in {js_file.relative_to(repo_root)} violates strict CSP",
                file=sys.stderr,
            )
            return 1

    # Validate contextual benchmark claims against source docs and rendered site pages/scripts
    claims_path = repo_root / "scripts" / "site-claims.json"
    if not claims_path.is_file():
        print("error: missing scripts/site-claims.json", file=sys.stderr)
        return 1
    claims = json.loads(claims_path.read_text(encoding="utf-8"))
    for key, entry in claims.get("benchmarks", {}).items():
        src_rel = entry["source"].split("#")[0]
        src_file = repo_root / src_rel
        if not src_file.is_file():
            print(f"error: claim [{key}] references missing source doc {src_rel}", file=sys.stderr)
            return 1
        source_needle = str(entry.get("sourcePattern", entry["value"]))
        if source_needle not in src_file.read_text(encoding="utf-8"):
            print(
                f"error: claim [{key}] source pattern {source_needle!r} not found in {src_rel}",
                file=sys.stderr,
            )
            return 1
        for check in entry.get("contextChecks", []):
            target_file = repo_root / check["file"]
            if not target_file.is_file():
                print(
                    f"error: claim [{key}] check target missing: {check['file']}",
                    file=sys.stderr,
                )
                return 1
            if check["pattern"] not in target_file.read_text(encoding="utf-8"):
                print(
                    f"error: claim [{key}] pattern {check['pattern']!r} missing in {check['file']}",
                    file=sys.stderr,
                )
                return 1

    print(
        f"Static site validation passed (release tag: {next(iter(seen_versions))}, "
        f"{len(claims.get('benchmarks', {}))} verified claims)."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
