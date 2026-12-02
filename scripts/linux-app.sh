#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP_NAME="Quarry"
DEB_PACKAGE_NAME="quarry-editor"
ICON_SOURCE="$ROOT/assets/quarry-logo-v3.png"
DESKTOP_SOURCE="$ROOT/packaging/linux/dev.quarry.gpui.desktop"
INSTALL_SCRIPT="$ROOT/packaging/linux/install.sh"
UNINSTALL_SCRIPT="$ROOT/packaging/linux/uninstall.sh"
RUST_LICENSES_DIR="$ROOT/packaging/licenses/rust"
BUILD_TARGET_DIR="$ROOT/target/linux-package-build"

STAGE_DIR=""
cleanup() {
    if [[ -n "$STAGE_DIR" && -d "$STAGE_DIR" ]]; then
        rm -rf "$STAGE_DIR"
    fi
}
trap cleanup EXIT

usage() {
    cat <<'EOF'
Package, install, uninstall, release, and self-test Quarry on Linux (including Omarchy).

Usage:
  ./scripts/linux-app.sh package
  ./scripts/linux-app.sh install [--prefix DIR]
  ./scripts/linux-app.sh uninstall [--prefix DIR]
  ./scripts/linux-app.sh deb [--tag TAG] [--out-dir DIR]
  ./scripts/linux-app.sh release [--tag TAG] [--out-dir DIR]
  ./scripts/linux-app.sh self-test
EOF
}

fail() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

host_target() {
    local machine
    machine="$(uname -m)"
    case "$machine" in
        x86_64|amd64)
            printf 'x86_64-unknown-linux-gnu\n'
            ;;
        aarch64|arm64)
            printf 'aarch64-unknown-linux-gnu\n'
            ;;
        *)
            fail "unsupported Linux architecture: $machine"
            ;;
    esac
}

host_arch_label() {
    local machine
    machine="$(uname -m)"
    case "$machine" in
        x86_64|amd64)
            printf 'x86_64\n'
            ;;
        aarch64|arm64)
            printf 'arm64\n'
            ;;
        *)
            fail "unsupported Linux architecture: $machine"
            ;;
    esac
}

deb_arch_for_label() {
    case "$1" in
        x86_64|amd64)
            printf 'amd64\n'
            ;;
        aarch64|arm64)
            printf 'arm64\n'
            ;;
        *)
            fail "unsupported Debian architecture label: $1"
            ;;
    esac
}

deb_version_from_tag() {
    local version="$1"
    local tag="${2:-}"
    if [[ -z "$tag" ]]; then
        printf '%s-1\n' "$version"
        return 0
    fi
    local stripped="${tag#v}"
    # Debian sorts `~` before the base release (e.g. 0.2.0~beta.8-1 < 0.2.0-1).
    # Appending an explicit `-1` Debian revision keeps any prerelease hyphens
    # inside the upstream version component.
    if [[ "$stripped" == *-* ]]; then
        printf '%s~%s-1\n' "${stripped%%-*}" "${stripped#*-}"
    else
        printf '%s-1\n' "$stripped"
    fi
}

validate_release_tag() {
    local tag="$1"
    local version="$2"
    [[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] \
        || fail "release tag must match vX.Y.Z or vX.Y.Z-prerelease: $tag"
    local tag_base_version="${tag#v}"
    tag_base_version="${tag_base_version%%-*}"
    [[ "$tag_base_version" == "$version" ]] \
        || fail "release tag $tag base version ($tag_base_version) does not match packaged app version ($version)."
}

detect_min_glibc() {
    if [[ -n "${QUARRY_DEB_MIN_GLIBC:-}" ]]; then
        [[ "$QUARRY_DEB_MIN_GLIBC" =~ ^[0-9]+\.[0-9]+(\.[0-9]+)?$ ]] \
            || fail "invalid QUARRY_DEB_MIN_GLIBC value: $QUARRY_DEB_MIN_GLIBC"
        printf '%s\n' "$QUARRY_DEB_MIN_GLIBC"
        return 0
    fi

    [[ $# -ge 1 ]] || fail "detect_min_glibc requires at least one binary path"
    command -v readelf >/dev/null 2>&1 || fail "readelf is required to determine minimum glibc version for .deb packaging"

    local bin out bin_versions all_versions="" max_ver=""
    for bin in "$@"; do
        [[ -f "$bin" ]] || fail "missing binary for glibc inspection: $bin"
        if ! out="$(readelf -V "$bin" 2>&1)"; then
            fail "readelf -V failed for $bin:\n$out"
        fi
        bin_versions="$(printf '%s\n' "$out" | grep -oE 'GLIBC_[0-9]+\.[0-9]+(\.[0-9]+)?' | sed 's/^GLIBC_//' || true)"
        [[ -n "$bin_versions" ]] || fail "could not detect any GLIBC symbol versions in $bin"
        all_versions+="${bin_versions}"$'\n'
    done

    max_ver="$(printf '%s' "$all_versions" | sort -Vu | tail -n 1)"
    [[ -n "$max_ver" ]] || fail "failed to compute maximum required glibc version"
    printf '%s\n' "$max_ver"
}

rust_release_version() {
    local version
    version="$(cd "$ROOT" && "${RUSTC:-rustc}" -vV | awk '/^release: / {print $2; exit}')"
    [[ -n "$version" ]] || fail "could not determine rustc release version"
    printf '%s\n' "$version"
}

app_version() {
    local pkgid version
    pkgid="$(cd "$ROOT" && cargo pkgid --offline -p quarry-gpui --manifest-path "$ROOT/Cargo.toml")"
    version="${pkgid##*[@#]}"
    [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "unexpected quarry-gpui version: $version"
    printf '%s\n' "$version"
}

source_status() {
    if [[ -n "$(git -C "$ROOT" status --porcelain --untracked-files=normal)" ]]; then
        printf 'dirty\n'
    else
        printf 'clean\n'
    fi
}

notice_html_for_target() {
    local target="$1"
    printf '%s/packaging/licenses/targets/%s/THIRD_PARTY_NOTICES.html\n' "$ROOT" "$target"
}

verify_ldd_binary() {
    local bin="$1"
    if command -v ldd >/dev/null 2>&1; then
        local out rc missing
        set +e
        out="$(ldd "$bin" 2>&1)"
        rc=$?
        set -e
        [[ $rc -eq 0 ]] || fail "ldd failed for $bin:\n$out"
        missing="$(printf '%s\n' "$out" | grep '=> not found' || true)"
        [[ -z "$missing" ]] || fail "missing shared libraries in $bin:\n$missing"
    fi
}

build_release_binaries() {
    local target="$1"
    # Run from $ROOT so rustup selects $ROOT/rust-toolchain.toml, and pass
    # explicit --target and --target-dir so ambient CARGO_TARGET_DIR or
    # build.target settings can never cause staging to pick up stale binaries.
    (cd "$ROOT" && cargo build --release --locked \
        --target "$target" \
        --target-dir "$BUILD_TARGET_DIR" \
        --manifest-path "$ROOT/Cargo.toml" \
        -p quarry-gpui -p quarry-cli)
}

stage_bundle() {
    local dest="$1"
    local target="$2"
    local arch="$3"
    local bin_src_dir="$4"
    local tag="${5:-}"
    local version revision status notices_html

    version="$(app_version)"
    revision="$(git -C "$ROOT" rev-parse HEAD)"
    status="$(source_status)"
    notices_html="$(notice_html_for_target "$target")"

    [[ -x "$bin_src_dir/quarry-gpui" ]] || fail "missing built desktop binary: $bin_src_dir/quarry-gpui"
    [[ -x "$bin_src_dir/quarry" ]] || fail "missing built CLI binary: $bin_src_dir/quarry"
    [[ -f "$notices_html" ]] || fail "missing third-party notices for $target: $notices_html"
    [[ -f "$ICON_SOURCE" ]] || fail "missing icon asset: $ICON_SOURCE"
    [[ -f "$DESKTOP_SOURCE" ]] || fail "missing desktop file: $DESKTOP_SOURCE"
    [[ -f "$INSTALL_SCRIPT" ]] || fail "missing install script: $INSTALL_SCRIPT"
    [[ -f "$UNINSTALL_SCRIPT" ]] || fail "missing uninstall script: $UNINSTALL_SCRIPT"

    mkdir -p \
        "$dest/bin" \
        "$dest/share/applications" \
        "$dest/share/icons/hicolor/512x512/apps" \
        "$dest/share/doc/quarry/Rust"

    install -m 755 "$bin_src_dir/quarry-gpui" "$dest/bin/quarry-gpui"
    install -m 755 "$bin_src_dir/quarry" "$dest/bin/quarry"
    install -m 644 "$DESKTOP_SOURCE" "$dest/share/applications/dev.quarry.gpui.desktop"
    install -m 644 "$ICON_SOURCE" "$dest/share/icons/hicolor/512x512/apps/dev.quarry.gpui.png"
    install -m 644 "$ROOT/LICENSE-MIT" "$dest/share/doc/quarry/LICENSE-MIT"
    install -m 644 "$ROOT/LICENSE-APACHE" "$dest/share/doc/quarry/LICENSE-APACHE"
    install -m 644 "$notices_html" "$dest/share/doc/quarry/THIRD_PARTY_NOTICES.html"
    for rust_doc in "$RUST_LICENSES_DIR/"*; do
        [[ -f "$rust_doc" ]] || continue
        install -m 644 "$rust_doc" "$dest/share/doc/quarry/Rust/$(basename "$rust_doc")"
    done
    install -m 755 "$INSTALL_SCRIPT" "$dest/install.sh"
    install -m 755 "$UNINSTALL_SCRIPT" "$dest/uninstall.sh"

    python3 -B - "$dest/share/doc/quarry/RELEASE_METADATA.json" \
        "$version" "$tag" "$revision" "$target" "$arch" "$status" <<'PY'
import json, pathlib, sys
out, version, tag, revision, target, arch, status = sys.argv[1:]
payload = {
    "name": "Quarry",
    "version": version,
    "tag": tag or None,
    "git_revision": revision,
    "target": target,
    "architecture": arch,
    "source_status": status,
}
pathlib.Path(out).write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
PY

    verify_ldd_binary "$dest/bin/quarry-gpui"
    verify_ldd_binary "$dest/bin/quarry"
}

stage_deb_root() {
    local deb_root="$1"
    local bundle_dir="$2"
    local deb_arch="$3"
    local deb_version="$4"
    local min_glibc installed_size doc_dir

    [[ -x "$bundle_dir/bin/quarry-gpui" ]] || fail "missing staged desktop binary for .deb: $bundle_dir/bin/quarry-gpui"
    [[ -x "$bundle_dir/bin/quarry" ]] || fail "missing staged CLI binary for .deb: $bundle_dir/bin/quarry"
    [[ -f "$bundle_dir/share/applications/dev.quarry.gpui.desktop" ]] || fail "missing staged desktop entry for .deb"
    [[ -f "$bundle_dir/share/icons/hicolor/512x512/apps/dev.quarry.gpui.png" ]] || fail "missing staged icon for .deb"
    [[ -f "$bundle_dir/share/doc/quarry/THIRD_PARTY_NOTICES.html" ]] || fail "missing staged notices for .deb"

    doc_dir="$deb_root/usr/share/doc/$DEB_PACKAGE_NAME"
    min_glibc="$(detect_min_glibc "$bundle_dir/bin/quarry-gpui" "$bundle_dir/bin/quarry")"

    # Normalize directory/file creation modes regardless of caller umask (e.g. umask 077).
    (
        umask 022
        rm -rf "$deb_root"
        mkdir -p \
            "$deb_root/DEBIAN" \
            "$deb_root/usr/bin" \
            "$deb_root/usr/share/applications" \
            "$deb_root/usr/share/icons/hicolor/512x512/apps" \
            "$doc_dir/Rust"

        install -m 755 "$bundle_dir/bin/quarry-gpui" "$deb_root/usr/bin/quarry-gpui"
        install -m 755 "$bundle_dir/bin/quarry" "$deb_root/usr/bin/quarry"
        sed \
            -e 's|^Exec=.*|Exec=/usr/bin/quarry-gpui %F|' \
            -e 's|^TryExec=.*|TryExec=/usr/bin/quarry-gpui|' \
            "$bundle_dir/share/applications/dev.quarry.gpui.desktop" \
            > "$deb_root/usr/share/applications/dev.quarry.gpui.desktop"
        chmod 644 "$deb_root/usr/share/applications/dev.quarry.gpui.desktop"
        install -m 644 "$bundle_dir/share/icons/hicolor/512x512/apps/dev.quarry.gpui.png" \
            "$deb_root/usr/share/icons/hicolor/512x512/apps/dev.quarry.gpui.png"
        install -m 644 "$bundle_dir/share/doc/quarry/LICENSE-MIT" "$doc_dir/LICENSE-MIT"
        install -m 644 "$bundle_dir/share/doc/quarry/LICENSE-APACHE" "$doc_dir/LICENSE-APACHE"
        install -m 644 "$bundle_dir/share/doc/quarry/THIRD_PARTY_NOTICES.html" "$doc_dir/THIRD_PARTY_NOTICES.html"
        if [[ -f "$bundle_dir/share/doc/quarry/RELEASE_METADATA.json" ]]; then
            install -m 644 "$bundle_dir/share/doc/quarry/RELEASE_METADATA.json" "$doc_dir/RELEASE_METADATA.json"
        fi
        for rust_doc in "$bundle_dir/share/doc/quarry/Rust/"*; do
            [[ -f "$rust_doc" ]] || continue
            install -m 644 "$rust_doc" "$doc_dir/Rust/$(basename "$rust_doc")"
        done

        cat > "$doc_dir/copyright" <<EOF
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: Quarry
Source: https://github.com/danchamorro/quarry

Files: *
License: MIT or Apache-2.0
 Quarry is dual-licensed under the MIT License or the Apache License,
 Version 2.0, at your option. Full license texts and audited third-party
 dependency notices are installed alongside this file in
 /usr/share/doc/${DEB_PACKAGE_NAME}/LICENSE-MIT, /usr/share/doc/${DEB_PACKAGE_NAME}/LICENSE-APACHE,
 /usr/share/doc/${DEB_PACKAGE_NAME}/THIRD_PARTY_NOTICES.html, and /usr/share/doc/${DEB_PACKAGE_NAME}/Rust/.
EOF
        chmod 644 "$doc_dir/copyright"

        installed_size="$(du -sk "$deb_root/usr" | awk '{print $1}')"

        cat > "$deb_root/DEBIAN/control" <<EOF
Package: ${DEB_PACKAGE_NAME}
Version: ${deb_version}
Section: editors
Priority: optional
Architecture: ${deb_arch}
Installed-Size: ${installed_size}
Maintainer: Daniel Chamorro <https://github.com/danchamorro/quarry>
Homepage: https://github.com/danchamorro/quarry
Depends: libc6 (>= ${min_glibc}), libgcc-s1, libwayland-client0, libxkbcommon0, libxkbcommon-x11-0, libvulkan1, libfontconfig1, libfreetype6, libxcb1
Recommends: xdg-desktop-portal, mesa-vulkan-drivers, curl | wget
Description: GPU-accelerated editor for multi-gigabyte CSV and delimited text files
 Quarry is a local-first, zero-telemetry desktop application and CLI
 for browsing, searching, filtering, sorting, splitting, joining, and
 editing multi-gigabyte CSV, TSV, and delimited text files.
EOF
        chmod 644 "$deb_root/DEBIAN/control"

        cat > "$deb_root/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = "configure" ]; then
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database -q /usr/share/applications || true
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
    fi
fi
exit 0
EOF
        chmod 755 "$deb_root/DEBIAN/postinst"

        cat > "$deb_root/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
exit 0
EOF
        chmod 755 "$deb_root/DEBIAN/postrm"
    )
}

build_deb_package() {
    local deb_root="$1"
    local deb_file="$2"
    command -v dpkg-deb >/dev/null 2>&1 || fail "dpkg-deb is required to build a .deb package"
    rm -f "$deb_file"
    dpkg-deb --root-owner-group --build "$deb_root" "$deb_file" >/dev/null
    local info contents
    info="$(dpkg-deb --info "$deb_file")"
    contents="$(dpkg-deb --contents "$deb_file")"
    grep -q "Package: ${DEB_PACKAGE_NAME}" <<<"$info" || fail ".deb metadata missing Package: ${DEB_PACKAGE_NAME}"
    grep -q 'libxkbcommon-x11-0' <<<"$info" || fail ".deb metadata missing libxkbcommon-x11-0 dependency"
    grep -q './usr/bin/quarry-gpui' <<<"$contents" || fail ".deb missing /usr/bin/quarry-gpui"
    grep -q './usr/bin/quarry' <<<"$contents" || fail ".deb missing /usr/bin/quarry"
    grep -q './usr/share/applications/dev.quarry.gpui.desktop' <<<"$contents" || fail ".deb missing desktop entry"
    grep -q "./usr/share/doc/${DEB_PACKAGE_NAME}/THIRD_PARTY_NOTICES.html" <<<"$contents" || fail ".deb missing third-party notices"
    grep -q "./usr/share/doc/${DEB_PACKAGE_NAME}/copyright" <<<"$contents" || fail ".deb missing copyright file"
}

deb_app() {
    [[ "$(uname -s)" == "Linux" ]] || fail "linux-app.sh deb must run on Linux."
    command -v dpkg-deb >/dev/null 2>&1 || fail "dpkg-deb not found (install dpkg on Ubuntu/Debian)."
    local tag="" out_dir=""
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --tag)
                [[ $# -ge 2 ]] || fail "--tag requires a value (e.g. v0.2.0-beta.8)"
                tag="$2"
                shift 2
                ;;
            --out-dir)
                [[ $# -ge 2 ]] || fail "--out-dir requires a directory path"
                out_dir="$2"
                shift 2
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            *)
                fail "unknown deb argument: $1"
                ;;
        esac
    done

    local target arch deb_arch rust_release version deb_version bin_src_dir deb_name deb_file
    target="$(host_target)"
    arch="$(host_arch_label)"
    deb_arch="$(deb_arch_for_label "$arch")"
    rust_release="$(rust_release_version)"
    version="$(app_version)"
    if [[ -n "$tag" ]]; then
        validate_release_tag "$tag" "$version"
    fi
    deb_version="$(deb_version_from_tag "$version" "$tag")"

    "$ROOT/scripts/generate-notices.sh" --check --target "$target" --rust-release "$rust_release"
    build_release_binaries "$target"
    bin_src_dir="$BUILD_TARGET_DIR/$target/release"

    if [[ -z "$out_dir" ]]; then
        out_dir="$ROOT/target/package/linux-$arch"
    fi
    mkdir -p "$out_dir"
    out_dir="$(cd "$out_dir" && pwd)"

    STAGE_DIR="$(mktemp -d "$ROOT/target/.quarry-linux-deb.XXXXXX")"
    stage_bundle "$STAGE_DIR/bundle" "$target" "$arch" "$bin_src_dir" "$tag"
    stage_deb_root "$STAGE_DIR/deb-root" "$STAGE_DIR/bundle" "$deb_arch" "$deb_version"

    if [[ -n "$tag" ]]; then
        deb_name="$APP_NAME-$tag-linux-$arch.deb"
    else
        deb_name="${DEB_PACKAGE_NAME}_${deb_version}_${deb_arch}.deb"
    fi
    deb_file="$out_dir/$deb_name"
    build_deb_package "$STAGE_DIR/deb-root" "$deb_file"
    printf 'Packaged Debian Quarry (%s, %s)\n%s\n' "$target" "$(source_status)" "$deb_file"
}

package_app() {
    [[ "$(uname -s)" == "Linux" ]] || fail "linux-app.sh package must run on Linux."
    local target arch rust_release out_bundle bin_src_dir
    target="$(host_target)"
    arch="$(host_arch_label)"
    rust_release="$(rust_release_version)"

    "$ROOT/scripts/generate-notices.sh" --check --target "$target" --rust-release "$rust_release"
    build_release_binaries "$target"
    bin_src_dir="$BUILD_TARGET_DIR/$target/release"

    out_bundle="$ROOT/target/package/linux-$arch/$APP_NAME"
    rm -rf "$out_bundle"
    stage_bundle "$out_bundle" "$target" "$arch" "$bin_src_dir"
    printf 'Packaged Linux Quarry (%s, %s)\n%s\n' "$target" "$(source_status)" "$out_bundle"
}

install_app() {
    [[ "$(uname -s)" == "Linux" ]] || fail "linux-app.sh install must run on Linux."
    local arch bundle
    package_app
    arch="$(host_arch_label)"
    bundle="$ROOT/target/package/linux-$arch/$APP_NAME"
    "$bundle/install.sh" "$@"
}

uninstall_app() {
    "$UNINSTALL_SCRIPT" "$@"
}

release_app() {
    [[ "$(uname -s)" == "Linux" ]] || fail "linux-app.sh release must run on Linux."
    local tag="" out_dir=""
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --tag)
                [[ $# -ge 2 ]] || fail "--tag requires a value (e.g. v0.2.0-beta.2)"
                tag="$2"
                shift 2
                ;;
            --out-dir)
                [[ $# -ge 2 ]] || fail "--out-dir requires a directory path"
                out_dir="$2"
                shift 2
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            *)
                fail "unknown release argument: $1"
                ;;
        esac
    done

    if [[ -n "$(git -C "$ROOT" status --porcelain --untracked-files=normal)" ]]; then
        fail "release packaging requires a clean Git working tree."
    fi

    local target arch rust_release version revision post_revision tag_commit bin_src_dir
    target="$(host_target)"
    arch="$(host_arch_label)"
    rust_release="$(rust_release_version)"
    revision="$(git -C "$ROOT" rev-parse HEAD)"
    version="$(app_version)"
    if [[ -z "$tag" ]]; then
        tag="v$version"
    fi
    validate_release_tag "$tag" "$version"

    if tag_commit="$(git -C "$ROOT" rev-parse --verify "refs/tags/$tag^{commit}" 2>/dev/null)"; then
        [[ "$tag_commit" == "$revision" ]] \
            || fail "tag $tag points to $tag_commit, not packaged HEAD $revision (check out $tag first)."
    else
        fail "git tag $tag does not exist locally; create tag $tag on $revision before cutting a release."
    fi

    "$ROOT/scripts/generate-notices.sh" --release-check --target "$target" --rust-release "$rust_release"
    build_release_binaries "$target"
    bin_src_dir="$BUILD_TARGET_DIR/$target/release"

    post_revision="$(git -C "$ROOT" rev-parse HEAD)"
    [[ "$post_revision" == "$revision" ]] \
        || fail "HEAD changed during release build ($revision -> $post_revision); aborting."
    if [[ -n "$(git -C "$ROOT" status --porcelain --untracked-files=normal)" ]]; then
        fail "working tree became dirty during release build; aborting."
    fi

    if [[ -z "$out_dir" ]]; then
        out_dir="$ROOT/target/release-artifacts/$tag"
    fi
    mkdir -p "$out_dir"
    out_dir="$(cd "$out_dir" && pwd)"

    STAGE_DIR="$(mktemp -d "$ROOT/target/.quarry-linux-release.XXXXXX")"
    local bundle_name="$APP_NAME-$tag-linux-$arch"
    local bundle_dir="$STAGE_DIR/$bundle_name"
    local tarball="$out_dir/$bundle_name.tar.gz"
    local deb_file="$out_dir/$bundle_name.deb"
    local sums_file="$out_dir/SHA256SUMS-linux-$arch.txt"
    local manifest_file="$out_dir/release-manifest-linux-$arch.json"

    stage_bundle "$bundle_dir" "$target" "$arch" "$bin_src_dir" "$tag"
    rm -f "$tarball" "$deb_file"
    tar -C "$STAGE_DIR" -czf "$tarball" "$bundle_name"

    # Verify tarball round-trip extraction, install, CLI execution, and clean uninstall.
    local verify_dir="$STAGE_DIR/verify"
    local verify_prefix="$STAGE_DIR/verify prefix"
    mkdir -p "$verify_dir"
    tar -C "$verify_dir" -xzf "$tarball"
    "$verify_dir/$bundle_name/install.sh" --prefix "$verify_prefix"
    [[ -x "$verify_prefix/bin/quarry-gpui" ]] || fail "extracted tarball install missing quarry-gpui"
    [[ -x "$verify_prefix/bin/quarry" ]] || fail "extracted tarball install missing quarry"
    [[ -f "$verify_prefix/share/applications/dev.quarry.gpui.desktop" ]] || fail "extracted tarball install missing desktop file"
    "$verify_prefix/bin/quarry" --help >/dev/null || fail "extracted CLI --help check failed"
    "$verify_prefix/share/doc/quarry/uninstall.sh"
    [[ ! -e "$verify_prefix/bin/quarry-gpui" ]] || fail "uninstall did not remove quarry-gpui"
    [[ ! -e "$verify_prefix/bin/quarry" ]] || fail "uninstall did not remove quarry"

    local artifacts=("$tarball")
    if command -v dpkg-deb >/dev/null 2>&1; then
        local deb_arch deb_version
        deb_arch="$(deb_arch_for_label "$arch")"
        deb_version="$(deb_version_from_tag "$version" "$tag")"
        stage_deb_root "$STAGE_DIR/deb-root" "$bundle_dir" "$deb_arch" "$deb_version"
        build_deb_package "$STAGE_DIR/deb-root" "$deb_file"
        artifacts+=("$deb_file")
    fi

    local artifact_basenames=()
    local artifact
    for artifact in "${artifacts[@]}"; do
        artifact_basenames+=("$(basename "$artifact")")
    done

    if command -v sha256sum >/dev/null 2>&1; then
        (cd "$out_dir" && sha256sum "${artifact_basenames[@]}" > "$sums_file")
    else
        (cd "$out_dir" && shasum -a 256 "${artifact_basenames[@]}" > "$sums_file")
    fi

    python3 -B - "$manifest_file" "$tag" "$version" "$revision" "$target" "$arch" "${artifacts[@]}" <<'PY'
import hashlib, json, pathlib, sys
manifest_path, tag, version, revision, target, arch = sys.argv[1:7]
artifact_paths = [pathlib.Path(arg) for arg in sys.argv[7:]]
payload = {
    "tag": tag,
    "version": version,
    "git_revision": revision,
    "target": target,
    "architecture": arch,
    "artifacts": [
        {
            "file": p.name,
            "bytes": p.stat().st_size,
            "sha256": hashlib.sha256(p.read_bytes()).hexdigest(),
        }
        for p in artifact_paths
    ],
}
text = json.dumps(payload, indent=2) + "\n"
pathlib.Path(manifest_path).write_text(text, encoding="utf-8")
print(text, end="")
PY

    printf 'Linux release artifacts ready in %s\n' "$out_dir"
    cat "$sums_file"
}

self_test() {
    STAGE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/quarry-linux-selftest.XXXXXX")"
    STAGE_DIR="$(cd "$STAGE_DIR" && pwd)"
    local fake_bundle="$STAGE_DIR/Quarry-v0.2.0-linux-x86_64"
    # Test spaces, apostrophe, and literal '%' in prefix path!
    local prefix="$STAGE_DIR/o'brien 100% prefix"
    mkdir -p \
        "$fake_bundle/bin" \
        "$fake_bundle/share/applications" \
        "$fake_bundle/share/icons/hicolor/512x512/apps" \
        "$fake_bundle/share/doc/quarry/Rust" \
        "$prefix/bin"

    printf '#!/usr/bin/env bash\nexit 0\n' > "$fake_bundle/bin/quarry-gpui"
    printf '#!/usr/bin/env bash\nexit 0\n' > "$fake_bundle/bin/quarry"
    chmod 755 "$fake_bundle/bin/quarry-gpui" "$fake_bundle/bin/quarry"
    cp "$DESKTOP_SOURCE" "$fake_bundle/share/applications/dev.quarry.gpui.desktop"
    cp "$ICON_SOURCE" "$fake_bundle/share/icons/hicolor/512x512/apps/dev.quarry.gpui.png"
    cp "$ROOT/LICENSE-MIT" "$fake_bundle/share/doc/quarry/LICENSE-MIT"
    cp "$ROOT/LICENSE-APACHE" "$fake_bundle/share/doc/quarry/LICENSE-APACHE"
    cp "$(notice_html_for_target x86_64-unknown-linux-gnu)" "$fake_bundle/share/doc/quarry/THIRD_PARTY_NOTICES.html"
    cp "$RUST_LICENSES_DIR/LICENSE-MIT" "$fake_bundle/share/doc/quarry/Rust/LICENSE-MIT"
    cp "$INSTALL_SCRIPT" "$fake_bundle/install.sh"
    cp "$UNINSTALL_SCRIPT" "$fake_bundle/uninstall.sh"
    chmod 755 "$fake_bundle/install.sh" "$fake_bundle/uninstall.sh"

    # 1. Wrong-architecture bundle must be rejected before modifying prefix.
    printf '{"architecture": "mips64"}\n' > "$fake_bundle/share/doc/quarry/RELEASE_METADATA.json"
    if QUARRY_SKIP_LDD_CHECK=1 "$fake_bundle/install.sh" --prefix "$prefix" >/dev/null 2>&1; then
        fail "self-test: wrong-architecture bundle should have been rejected"
    fi
    [[ ! -e "$prefix/bin/quarry-gpui" ]] || fail "self-test: rejected wrong-arch install wrote files"
    rm -f "$fake_bundle/share/doc/quarry/RELEASE_METADATA.json"

    # 2. Unrepresentable '=' in prefix must be rejected before modifying prefix.
    local bad_prefix="$STAGE_DIR/bad=prefix"
    if QUARRY_SKIP_ARCH_CHECK=1 QUARRY_SKIP_LDD_CHECK=1 "$fake_bundle/install.sh" --prefix "$bad_prefix" >/dev/null 2>&1; then
        fail "self-test: '=' prefix should have been rejected"
    fi
    [[ ! -e "$bad_prefix/bin/quarry-gpui" ]] || fail "self-test: '=' prefix wrote files"

    # 3. Unowned pre-existing bin/quarry must block install and remain intact.
    printf 'unrelated-quarry-tool\n' > "$prefix/bin/quarry"
    if QUARRY_SKIP_ARCH_CHECK=1 QUARRY_SKIP_LDD_CHECK=1 "$fake_bundle/install.sh" --prefix "$prefix" >/dev/null 2>&1; then
        fail "self-test: collision with unowned bin/quarry should have failed"
    fi
    [[ "$(cat "$prefix/bin/quarry")" == "unrelated-quarry-tool" ]] || fail "self-test: unowned bin/quarry was overwritten"
    [[ ! -e "$prefix/bin/quarry-gpui" ]] || fail "self-test: failed collision install wrote quarry-gpui"

    # 4. Uninstall on a prefix where Quarry was never installed must delete nothing.
    "$UNINSTALL_SCRIPT" --prefix "$prefix" >/dev/null
    [[ "$(cat "$prefix/bin/quarry")" == "unrelated-quarry-tool" ]] || fail "self-test: uninstall deleted unowned bin/quarry"
    rm -f "$prefix/bin/quarry"

    # 5. Clean install into prefix with spaces, apostrophe, and '%'; verify XDG Exec/TryExec parsing.
    printf 'keep\n' > "$prefix/bin/other-tool"
    QUARRY_SKIP_ARCH_CHECK=1 QUARRY_SKIP_LDD_CHECK=1 "$fake_bundle/install.sh" --prefix "$prefix" >/dev/null
    [[ -x "$prefix/bin/quarry-gpui" ]] || fail "self-test: quarry-gpui not installed"
    [[ -x "$prefix/bin/quarry" ]] || fail "self-test: quarry CLI not installed"
    [[ -f "$prefix/share/icons/hicolor/512x512/apps/dev.quarry.gpui.png" ]] || fail "self-test: icon not installed"
    [[ -f "$prefix/share/doc/quarry/THIRD_PARTY_NOTICES.html" ]] || fail "self-test: notices not installed"
    [[ -f "$prefix/share/doc/quarry/installed-files.txt" ]] || fail "self-test: ownership manifest missing"
    [[ -x "$prefix/share/doc/quarry/uninstall.sh" ]] || fail "self-test: uninstall.sh not installed"

    local desktop="$prefix/share/applications/dev.quarry.gpui.desktop"
    python3 -B - "$desktop" "$prefix/bin/quarry-gpui" <<'PY'
import pathlib, sys

desktop_path, expected_bin = pathlib.Path(sys.argv[1]), sys.argv[2]
kv = {}
for line in desktop_path.read_text(encoding="utf-8").splitlines():
    if "=" in line and not line.startswith("["):
        k, v = line.split("=", 1)
        kv[k] = v

def unescape_desktop_string(s: str) -> str:
    out, i = [], 0
    while i < len(s):
        if s[i] == "\\" and i + 1 < len(s):
            nxt = s[i + 1]
            out.append({"s": " ", "n": "\n", "t": "\t", "r": "\r", "\\": "\\"}.get(nxt, "\\" + nxt))
            i += 2
        else:
            out.append(s[i])
            i += 1
    return "".join(out)

assert kv["StartupWMClass"] == "dev.quarry.gpui"
assert unescape_desktop_string(kv["TryExec"]) == expected_bin, (kv["TryExec"], expected_bin)

exec_str = unescape_desktop_string(kv["Exec"])
# Parse Desktop Entry Exec quoting (double quotes with \, ", $, ` escapes) and %% field code.
tokens, cur, in_q, i = [], [], False, 0
while i < len(exec_str):
    ch = exec_str[i]
    if in_q:
        if ch == "\\" and i + 1 < len(exec_str):
            cur.append(exec_str[i + 1])
            i += 2
        elif ch == '"':
            in_q = False
            i += 1
        else:
            cur.append(ch)
            i += 1
    else:
        if ch.isspace():
            if cur:
                tokens.append("".join(cur))
                cur = []
            i += 1
        elif ch == '"':
            in_q = True
            i += 1
        else:
            cur.append(ch)
            i += 1
if cur:
    tokens.append("".join(cur))
assert not in_q, f"Unclosed quote in Exec: {kv['Exec']}"
assert len(tokens) == 2 and tokens[1] == "%F", tokens
assert tokens[0].replace("%%", "%") == expected_bin, (tokens[0], expected_bin)
PY

    # 6. Extra user file inside doc dir must survive reinstall AND uninstall.
    printf 'user-notes\n' > "$prefix/share/doc/quarry/my-notes.txt"
    QUARRY_SKIP_ARCH_CHECK=1 QUARRY_SKIP_LDD_CHECK=1 "$fake_bundle/install.sh" --prefix "$prefix" >/dev/null
    [[ "$(cat "$prefix/share/doc/quarry/my-notes.txt")" == "user-notes" ]] || fail "self-test: reinstall deleted user doc file"

    "$prefix/share/doc/quarry/uninstall.sh" >/dev/null
    [[ ! -e "$prefix/bin/quarry-gpui" ]] || fail "self-test: quarry-gpui not removed"
    [[ ! -e "$prefix/bin/quarry" ]] || fail "self-test: quarry CLI not removed"
    [[ ! -e "$desktop" ]] || fail "self-test: desktop entry not removed"
    [[ ! -e "$prefix/share/icons/hicolor/512x512/apps/dev.quarry.gpui.png" ]] || fail "self-test: icon not removed"
    [[ ! -e "$prefix/share/doc/quarry/installed-files.txt" ]] || fail "self-test: manifest not removed"
    [[ "$(cat "$prefix/share/doc/quarry/my-notes.txt")" == "user-notes" ]] || fail "self-test: uninstall deleted user doc file"
    [[ -f "$prefix/bin/other-tool" ]] || fail "self-test: unrelated file was modified or removed"

    # 7. Default user install honors custom XDG_DATA_HOME and uninstalls cleanly.
    local fake_home="$STAGE_DIR/home"
    local custom_xdg="$STAGE_DIR/xdg-data"
    mkdir -p "$fake_home" "$custom_xdg"
    HOME="$fake_home" XDG_DATA_HOME="$custom_xdg" QUARRY_SKIP_ARCH_CHECK=1 QUARRY_SKIP_LDD_CHECK=1 \
        "$fake_bundle/install.sh" >/dev/null
    [[ -x "$fake_home/.local/bin/quarry-gpui" ]] || fail "self-test: XDG default install missing bin"
    [[ -f "$custom_xdg/applications/dev.quarry.gpui.desktop" ]] || fail "self-test: XDG_DATA_HOME desktop missing"
    HOME="$fake_home" XDG_DATA_HOME="$custom_xdg" "$custom_xdg/doc/quarry/uninstall.sh" >/dev/null
    [[ ! -e "$fake_home/.local/bin/quarry-gpui" ]] || fail "self-test: XDG uninstall left binary"
    [[ ! -e "$custom_xdg/applications/dev.quarry.gpui.desktop" ]] || fail "self-test: XDG uninstall left desktop"

    # 8. Failed first install mid-copy rolls back newly created files so retry succeeds.
    local fail_prefix="$STAGE_DIR/failed-first-install"
    mkdir -p "$fail_prefix/share/applications"
    chmod 555 "$fail_prefix/share/applications"
    if QUARRY_SKIP_ARCH_CHECK=1 QUARRY_SKIP_LDD_CHECK=1 "$fake_bundle/install.sh" --prefix "$fail_prefix" >/dev/null 2>&1; then
        chmod 755 "$fail_prefix/share/applications"
        fail "self-test: read-only applications dir should have failed first install"
    fi
    chmod 755 "$fail_prefix/share/applications"
    [[ ! -e "$fail_prefix/bin/quarry-gpui" ]] || fail "self-test: failed first install left untracked quarry-gpui"
    [[ ! -e "$fail_prefix/bin/quarry" ]] || fail "self-test: failed first install left untracked quarry"
    [[ ! -e "$fail_prefix/share/doc/quarry/installed-files.txt" ]] || fail "self-test: failed first install left stale manifest"
    QUARRY_SKIP_ARCH_CHECK=1 QUARRY_SKIP_LDD_CHECK=1 "$fake_bundle/install.sh" --prefix "$fail_prefix" >/dev/null
    [[ -x "$fail_prefix/bin/quarry-gpui" ]] || fail "self-test: retry after failed first install did not succeed"

    # 9. Active installation lock blocks concurrent install/uninstall; stale fallback lock recovers cleanly.
    if command -v flock >/dev/null 2>&1; then
        (
            exec 9>"$fail_prefix/share/.quarry-install.lock"
            flock -n 9
            if QUARRY_SKIP_ARCH_CHECK=1 QUARRY_SKIP_LDD_CHECK=1 "$fake_bundle/install.sh" --prefix "$fail_prefix" >/dev/null 2>&1; then
                exit 1
            fi
            if "$fail_prefix/share/doc/quarry/uninstall.sh" >/dev/null 2>&1; then
                exit 1
            fi
        ) || fail "self-test: active flock should have blocked concurrent install and uninstall"
    else
        mkdir "$fail_prefix/share/.quarry-install.lock.d"
        printf '%s\n' "$$" > "$fail_prefix/share/.quarry-install.lock.d/pid"
        if QUARRY_SKIP_ARCH_CHECK=1 QUARRY_SKIP_LDD_CHECK=1 "$fake_bundle/install.sh" --prefix "$fail_prefix" >/dev/null 2>&1; then
            rm -rf "$fail_prefix/share/.quarry-install.lock.d"
            fail "self-test: active PID lock should have blocked concurrent install"
        fi
        if "$fail_prefix/share/doc/quarry/uninstall.sh" >/dev/null 2>&1; then
            rm -rf "$fail_prefix/share/.quarry-install.lock.d"
            fail "self-test: active PID lock should have blocked concurrent uninstall"
        fi
        # Simulate a stale lock left by a SIGKILL'd process; install should recover automatically.
        printf '999999\n' > "$fail_prefix/share/.quarry-install.lock.d/pid"
        QUARRY_SKIP_ARCH_CHECK=1 QUARRY_SKIP_LDD_CHECK=1 "$fake_bundle/install.sh" --prefix "$fail_prefix" >/dev/null
    fi
    "$fail_prefix/share/doc/quarry/uninstall.sh" >/dev/null
    [[ ! -e "$fail_prefix/bin/quarry-gpui" ]] || fail "self-test: uninstall after unlocking failed"

    # 10. Debian (.deb) staging, prerelease version sorting, tag checks, umask 077 normalization, and strict glibc detection.
    [[ "$(deb_version_from_tag "0.2.0" "")" == "0.2.0-1" ]] \
        || fail "self-test: unexpected Debian default version"
    [[ "$(deb_version_from_tag "0.2.0" "v0.2.0-beta.8")" == "0.2.0~beta.8-1" ]] \
        || fail "self-test: unexpected Debian prerelease version"
    [[ "$(deb_version_from_tag "0.2.0" "v0.2.0-rc-")" == "0.2.0~rc--1" ]] \
        || fail "self-test: unexpected Debian trailing-hyphen prerelease version"
    [[ "$(deb_version_from_tag "1.0.0" "v1.0.0")" == "1.0.0-1" ]] \
        || fail "self-test: unexpected Debian release version"
    [[ "$(deb_arch_for_label "x86_64")" == "amd64" ]] || fail "self-test: x86_64 -> amd64 mapping failed"
    [[ "$(deb_arch_for_label "arm64")" == "arm64" ]] || fail "self-test: arm64 -> arm64 mapping failed"
    validate_release_tag "v0.2.0-beta.8" "0.2.0"
    if (validate_release_tag "v9.9.9" "0.2.0" >/dev/null 2>&1); then
        fail "self-test: mismatched --tag base version should have been rejected"
    fi
    if (validate_release_tag "bad-tag" "0.2.0" >/dev/null 2>&1); then
        fail "self-test: invalid --tag format should have been rejected"
    fi
    if (unset QUARRY_DEB_MIN_GLIBC; detect_min_glibc "$fake_bundle/bin/quarry-gpui" "$fake_bundle/bin/quarry" >/dev/null 2>&1); then
        fail "self-test: detect_min_glibc should fail on non-ELF stubs without explicit override"
    fi

    local deb_root="$STAGE_DIR/deb-root"
    (
        umask 077
        QUARRY_DEB_MIN_GLIBC="2.39" stage_deb_root "$deb_root" "$fake_bundle" "amd64" "0.2.0~beta.8-1"
    )
    grep -q "^Package: ${DEB_PACKAGE_NAME}$" "$deb_root/DEBIAN/control" || fail "self-test: .deb control missing Package"
    grep -q '^Version: 0.2.0~beta.8-1$' "$deb_root/DEBIAN/control" || fail "self-test: .deb control missing Version"
    grep -q 'libc6 (>= 2.39)' "$deb_root/DEBIAN/control" || fail "self-test: .deb control missing libc6 floor"
    grep -q 'libxkbcommon-x11-0' "$deb_root/DEBIAN/control" || fail "self-test: .deb control missing libxkbcommon-x11-0"
    grep -q '^Exec=/usr/bin/quarry-gpui %F$' "$deb_root/usr/share/applications/dev.quarry.gpui.desktop" \
        || fail "self-test: .deb desktop Exec not rewritten to /usr/bin/quarry-gpui"
    [[ -f "$deb_root/usr/share/doc/${DEB_PACKAGE_NAME}/copyright" ]] || fail "self-test: .deb missing copyright file"
    [[ -x "$deb_root/DEBIAN/postinst" && -x "$deb_root/DEBIAN/postrm" ]] || fail "self-test: .deb maintainer scripts not executable"
    python3 -B - "$deb_root" "$DEB_PACKAGE_NAME" <<'PY'
import os, stat, sys
root, pkg = sys.argv[1], sys.argv[2]
for rel in ("usr", "usr/bin", "usr/share", "usr/share/applications", f"usr/share/doc/{pkg}"):
    mode = stat.S_IMODE(os.stat(os.path.join(root, rel)).st_mode)
    assert mode == 0o755, f"expected 0755 for {rel}, got {oct(mode)}"
PY
    if command -v dpkg-deb >/dev/null 2>&1; then
        (umask 077; build_deb_package "$deb_root" "$STAGE_DIR/quarry-selftest.deb")
        local deb_contents
        deb_contents="$(dpkg-deb --contents "$STAGE_DIR/quarry-selftest.deb")"
        grep -q '^drwxr-xr-x root/root .* \./usr/bin/$' <<<"$deb_contents" \
            || fail "self-test: archived ./usr/bin/ did not have mode drwxr-xr-x under umask 077"
    fi

    printf 'Linux packaging self-test passed.\n'
}

main() {
    local cmd="${1:-}"
    shift || true
    case "$cmd" in
        package)
            package_app "$@"
            ;;
        install)
            install_app "$@"
            ;;
        uninstall)
            uninstall_app "$@"
            ;;
        deb)
            deb_app "$@"
            ;;
        release)
            release_app "$@"
            ;;
        self-test)
            self_test "$@"
            ;;
        -h|--help|"")
            usage
            ;;
        *)
            fail "unknown subcommand: $cmd"
            ;;
    esac
}

main "$@"
