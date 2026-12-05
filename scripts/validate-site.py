#!/usr/bin/env python3
"""Validate static site integrity for quarrycsv.com before CI pass or deploy."""

from __future__ import annotations

import json
import pathlib
import re
import sys
import xml.etree.ElementTree as ET


def main() -> int:
    repo_root = pathlib.Path(__file__).resolve().parent.parent
    site = repo_root / "site"

    required = [
        "index.html",
        "macos/index.html",
        "omarchy/index.html",
        "404.html",
        "styles.css",
        "site.js",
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
    local_ref_re = re.compile(r'(?:src|href)="(/[^"#?]*)"')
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

    print(f"Static site validation passed (release tag: {next(iter(seen_versions))}).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
