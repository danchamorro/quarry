#!/bin/bash

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP_NAME="Quarry"
EXECUTABLE="Quarry"
BUNDLE_ID="io.github.danchamorro.quarry"
PACKAGE_APP="$ROOT/target/package/$APP_NAME.app"
INSTALL_APP="/Applications/$APP_NAME.app"
LEGACY_INSTALL_APP="/Applications/Quarry Egui.app"
BACKUP_DIR="$HOME/Library/Application Support/Quarry/Backups"
BACKUP_ARCHIVE="$BACKUP_DIR/Quarry-previous.zip"
LEGACY_BACKUP_ARCHIVE="$BACKUP_DIR/Quarry-Egui-legacy.zip"
PLIST_TEMPLATE="$ROOT/packaging/macos/Info.plist"
ICON_SOURCE="$ROOT/assets/quarry-logo-v3.png"
LOCK_FILE="/private/tmp/$BUNDLE_ID.$UID.lock"
APP_INSTALL_LOCK_FILE="/private/tmp/$BUNDLE_ID.$UID.install.lock"
LSREGISTER="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
PACKAGE_STAGE=""
INSTALL_STAGE=""
INSTALL_PREVIOUS=""
INSTALL_ACTIVATED=false
INSTALL_REPLACED=false
INSTALL_COMMITTED=false
BACKUP_TEMP=""
BACKUP_VERIFY_DIR=""
RELEASE_STAGE=""
SPARKLE_VERSION="2.10.1"
SPARKLE_URL="https://github.com/sparkle-project/Sparkle/releases/download/${SPARKLE_VERSION}/Sparkle-${SPARKLE_VERSION}.tar.xz"
SPARKLE_SHA256="1a856d2a9edb8e628de88121d7be04cf0e2167f8641650b78fca00b14244cf27"
SPARKLE_CACHE_DIR="${QUARRY_SPARKLE_CACHE_DIR:-$HOME/Library/Caches/Quarry/Sparkle/$SPARKLE_VERSION}"
LICENSE_RESOURCES=(LICENSE-MIT LICENSE-APACHE THIRD_PARTY_NOTICES.html Sparkle-LICENSE.txt
    Rust/COPYRIGHT-library.html Rust/COPYRIGHT-backtrace.html
    Rust/LICENSE-MIT Rust/LICENSE-APACHE Rust/Unicode-3.0.txt
    Rust/compiler-builtins-libm-LICENSE.txt Rust/compiler-rt-CREDITS.TXT)

fail() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

require_macos() {
    [[ "$(uname -s)" == "Darwin" ]] || fail "macOS packaging must run on macOS."
    [[ -x "$LSREGISTER" ]] || fail "LaunchServices registration tool is unavailable."
    for command in cargo codesign git lipo lockf plutil python3 "${RUSTC:-rustc}" sips unzip; do
        command -v "$command" >/dev/null || fail "required command is unavailable: $command"
    done
}

plist_value() {
    /usr/bin/plutil -extract "$1" raw "$2"
}

verify_signed_app() {
    local app="$1"
    local plist="$app/Contents/Info.plist"
    local executable binary

    [[ -d "$app" ]] || { printf 'error: app bundle not found: %s\n' "$app" >&2; return 1; }
    /usr/bin/plutil -lint "$plist" >/dev/null || return 1
    executable="$(plist_value CFBundleExecutable "$plist")" || return 1
    [[ -n "$executable" ]] || return 1
    binary="$app/Contents/MacOS/$executable"
    [[ -x "$binary" ]] || { printf 'error: app executable is missing: %s\n' "$binary" >&2; return 1; }
    /usr/bin/codesign --verify --deep --strict --verbose=2 "$app"
}

verify_app_identity() {
    local app="$1"
    local plist="$app/Contents/Info.plist"

    verify_signed_app "$app" || return 1
    [[ "$(plist_value CFBundleIdentifier "$plist")" == "$BUNDLE_ID" ]] || {
        printf 'error: unexpected bundle identifier in %s\n' "$app" >&2
        return 1
    }
    [[ "$(plist_value CFBundleExecutable "$plist")" == "$EXECUTABLE" ]] || {
        printf 'error: unexpected bundle executable in %s\n' "$app" >&2
        return 1
    }
    for key in CFBundleShortVersionString CFBundleVersion QuarryArchitecture QuarryGitRevision QuarrySourceStatus; do
        [[ -n "$(plist_value "$key" "$plist")" ]] || return 1
    done
    [[ -f "$app/Contents/Resources/Quarry.icns" ]] || {
        printf 'error: app icon is missing from %s\n' "$app" >&2
        return 1
    }
}

verify_app() {
    local app="$1"
    local plist="$app/Contents/Info.plist"

    verify_app_identity "$app" || return 1
    verify_app_licenses "$app" || return 1
    [[ "$(plist_value CFBundleDocumentTypes.0.CFBundleTypeRole "$plist")" == Editor ]] || {
        printf 'error: CSV editor role is missing from %s\n' "$app" >&2
        return 1
    }
    [[ "$(plist_value CFBundleDocumentTypes.0.LSItemContentTypes.0 "$plist")" == public.comma-separated-values-text ]] || {
        printf 'error: CSV document support is missing from %s\n' "$app" >&2
        return 1
    }
    [[ "$(plist_value CFBundleDocumentTypes.1.CFBundleTypeRole "$plist")" == Viewer ]] || {
        printf 'error: gzip viewer role is missing from %s\n' "$app" >&2
        return 1
    }
    [[ "$(plist_value CFBundleDocumentTypes.1.LSItemContentTypes.0 "$plist")" == org.gnu.gnu-zip-archive ]] || {
        printf 'error: gzip document support is missing from %s\n' "$app" >&2
        return 1
    }
    [[ "$(plist_value CFBundleDocumentTypes.2.CFBundleTypeRole "$plist")" == Viewer ]] || {
        printf 'error: Zstandard viewer role is missing from %s\n' "$app" >&2
        return 1
    }
    [[ "$(plist_value CFBundleDocumentTypes.2.LSHandlerRank "$plist")" == Alternate ]] || {
        printf 'error: Zstandard alternate handler rank is missing from %s\n' "$app" >&2
        return 1
    }
    [[ "$(plist_value CFBundleDocumentTypes.2.LSItemContentTypes.0 "$plist")" == com.facebook.zstd-archive ]] || {
        printf 'error: Zstandard document support is missing from %s\n' "$app" >&2
        return 1
    }
    [[ "$(plist_value UTImportedTypeDeclarations.0.UTTypeIdentifier "$plist")" == com.facebook.zstd-archive ]] || {
        printf 'error: Zstandard imported UTI declaration is missing from %s\n' "$app" >&2
        return 1
    }
}

verify_app_licenses() {
    local app="$1"
    local notice

    for notice in "${LICENSE_RESOURCES[@]}"; do
        [[ -s "$app/Contents/Resources/Licenses/$notice" ]] || {
            printf 'error: license notice is missing or empty: %s\n' "$notice" >&2
            return 1
        }
    done
}

register_app() {
    "$LSREGISTER" -f "$1"
}

make_icon() {
    /usr/bin/sips -s format icns "$ICON_SOURCE" --out "$1" >/dev/null
}

ensure_sparkle_framework() {
    local mode="${1:-dev}"
    if [[ -n "${QUARRY_SPARKLE_FRAMEWORK:-}" ]]; then
        if [[ "$mode" == "release" ]]; then
            fail "QUARRY_SPARKLE_FRAMEWORK override is not permitted for release builds."
        fi
        [[ -d "$QUARRY_SPARKLE_FRAMEWORK" ]] || fail "QUARRY_SPARKLE_FRAMEWORK not found: $QUARRY_SPARKLE_FRAMEWORK"
        printf '%s\n' "$QUARRY_SPARKLE_FRAMEWORK"
        return 0
    fi
    local tarball="$SPARKLE_CACHE_DIR/Sparkle-$SPARKLE_VERSION.tar.xz"
    local extracted="$SPARKLE_CACHE_DIR/extracted"
    local sha_marker="$extracted/.sparkle-sha256"
    local framework="$extracted/Sparkle.framework"
    /bin/mkdir -p "$SPARKLE_CACHE_DIR"
    if [[ ! -f "$tarball" ]]; then
        printf 'Downloading Sparkle %s...\n' "$SPARKLE_VERSION" >&2
        /usr/bin/curl -fsSL "$SPARKLE_URL" -o "$tarball.tmp.$$" || fail "failed to download Sparkle $SPARKLE_VERSION"
        /bin/mv -f "$tarball.tmp.$$" "$tarball"
    fi
    local actual_sha
    actual_sha="$(/usr/bin/shasum -a 256 "$tarball" | /usr/bin/awk '{print $1}')"
    if [[ "$actual_sha" != "$SPARKLE_SHA256" ]]; then
        /bin/rm -f "$tarball"
        fail "Sparkle $SPARKLE_VERSION SHA-256 mismatch (expected $SPARKLE_SHA256, got $actual_sha)"
    fi
    if [[ "$mode" == "release" ]]; then
        local fresh_dir="${2:-}"
        [[ -n "$fresh_dir" ]] || fail "release mode requires a fresh extraction directory"
        /bin/rm -rf "$fresh_dir"
        /bin/mkdir -p "$fresh_dir"
        /usr/bin/tar -xf "$tarball" -C "$fresh_dir" || fail "failed to extract verified Sparkle $SPARKLE_VERSION"
        [[ -d "$fresh_dir/Sparkle.framework/Versions/B" ]] || fail "Sparkle.framework missing after release extraction"
        printf '%s\n' "$fresh_dir/Sparkle.framework"
        return 0
    fi
    if [[ -d "$framework/Versions/B" && -f "$sha_marker" && "$(cat "$sha_marker" 2>/dev/null)" == "$SPARKLE_SHA256" ]]; then
        printf '%s\n' "$framework"
        return 0
    fi
    /bin/rm -rf "$extracted"
    /bin/mkdir -p "$extracted"
    /usr/bin/tar -xf "$tarball" -C "$extracted" || fail "failed to extract Sparkle $SPARKLE_VERSION"
    [[ -d "$framework/Versions/B" ]] || fail "Sparkle.framework missing after extraction"
    printf '%s\n' "$SPARKLE_SHA256" > "$sha_marker"
    printf '%s\n' "$framework"
}

sign_app_bundle() {
    local app="$1"
    local identity="$2"
    local hardened="$3"
    local flags=(--force --sign "$identity")
    if [[ "$hardened" == "true" ]]; then
        flags+=(--options runtime --timestamp)
    else
        flags+=(--timestamp=none)
    fi

    local fw="$app/Contents/Frameworks/Sparkle.framework"
    if [[ -d "$fw" ]]; then
        # Sign Sparkle 2 nested components inside-out (never `--deep` on XPCs).
        for nested in \
            "$fw/Versions/B/XPCServices/Installer.xpc" \
            "$fw/Versions/B/XPCServices/Downloader.xpc" \
            "$fw/Versions/B/Autoupdate" \
            "$fw/Versions/B/Updater.app" \
            "$fw"
        do
            [[ -e "$nested" ]] || continue
            /usr/bin/codesign "${flags[@]}" "$nested"
        done
    fi
    /usr/bin/codesign "${flags[@]}" "$app"
}

process_is_running() {
    local status

    if /usr/bin/pgrep -x "$1" >/dev/null 2>&1; then
        return 0
    else
        status=$?
    fi
    [[ "$status" -eq 1 ]] && return 1
    fail "could not inspect running processes before installation."
}

require_app_closed() {
    if process_is_running "$EXECUTABLE" \
        || process_is_running QuarryEgui \
        || process_is_running quarry-egui \
        || process_is_running quarry-gpui
    then
        fail "Quit Quarry before installing an update."
    fi
}

run_with_lock() {
    [[ "${QUARRY_PACKAGE_LOCKED:-}" == 1 ]] && return
    exec /usr/bin/lockf -k -t 0 "$LOCK_FILE" \
        /usr/bin/env QUARRY_PACKAGE_LOCKED=1 "$0" "$@"
}

acquire_app_install_lock() {
    exec 9>>"$APP_INSTALL_LOCK_FILE" \
        || fail "could not open the application installation lock."
    /usr/bin/lockf -s -t 0 9 || fail "Quit Quarry before installing an update."
}

backup_app() {
    local app="$1"
    local archive="$2"
    local extracted

    /bin/mkdir -p "$BACKUP_DIR"
    BACKUP_TEMP="$archive.tmp.$$"
    BACKUP_VERIFY_DIR="$(mktemp -d "$BACKUP_DIR/.verify.XXXXXX")"
    extracted="$BACKUP_VERIFY_DIR/$(basename "$app")"
    /bin/rm -f "$BACKUP_TEMP"
    if ! /usr/bin/ditto -c -k --sequesterRsrc --keepParent "$app" "$BACKUP_TEMP" \
        || ! /usr/bin/unzip -tq "$BACKUP_TEMP" >/dev/null \
        || ! /usr/bin/ditto -x -k "$BACKUP_TEMP" "$BACKUP_VERIFY_DIR" \
        || ! verify_signed_app "$extracted"
    then
        fail "could not create a verified rollback archive for $app"
    fi
    /bin/mv -f "$BACKUP_TEMP" "$archive"
    BACKUP_TEMP=""
    /bin/rm -rf "$BACKUP_VERIFY_DIR"
    BACKUP_VERIFY_DIR=""
    printf 'Saved rollback archive %s\n' "$archive"
}

package_app() {
    local package_id version build revision source_status source_changes
    local architecture host_target rust_release rustc_info binary app plist post_revision post_changes

    [[ -f "$PLIST_TEMPLATE" ]] || fail "Info.plist template is missing."
    [[ -f "$ICON_SOURCE" ]] || fail "icon source is missing."

    package_id="$(cd "$ROOT" && cargo pkgid --offline -p quarry-gpui)"
    version="${package_id##*#}"
    [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "app version must be numeric x.y.z: $version"

    git -C "$ROOT" rev-parse --is-inside-work-tree >/dev/null 2>&1 \
        || fail "packaging requires a Git checkout."
    [[ "$(git -C "$ROOT" rev-parse --is-shallow-repository)" == false ]] \
        || fail "packaging requires full Git history."
    revision="$(git -C "$ROOT" rev-parse --verify HEAD)"
    build="${QUARRY_BUILD_NUMBER:-$(git -C "$ROOT" rev-list --count HEAD)}"
    [[ "$build" =~ ^[1-9][0-9]{0,6}$ ]] \
        || fail "Git commit count is not a valid macOS build number: $build"
    if ! source_changes="$(git -C "$ROOT" status --porcelain --untracked-files=normal)"; then
        fail "could not determine whether the source checkout is clean."
    fi
    source_status=clean
    [[ -z "$source_changes" ]] || source_status=dirty
    rustc_info="$(cd "$ROOT" && "${RUSTC:-rustc}" -vV)"
    host_target="$(/usr/bin/sed -n 's/^host: //p' <<< "$rustc_info")"
    rust_release="$(/usr/bin/sed -n 's/^release: //p' <<< "$rustc_info")"
    [[ -n "$host_target" ]] || fail "could not determine the native Rust target."
    "$ROOT/scripts/generate-notices.sh" --check --target "$host_target" --rust-release "$rust_release"
    (
        cd "$ROOT"
        cargo build --release --locked --target "$host_target" --target-dir "$ROOT/target" -p quarry-gpui
    )
    post_revision="$(git -C "$ROOT" rev-parse --verify HEAD)"
    [[ "$post_revision" == "$revision" ]] || fail "source revision changed during the build."
    if ! post_changes="$(git -C "$ROOT" status --porcelain --untracked-files=normal)"; then
        fail "could not recheck the source checkout after the build."
    fi
    [[ "$post_changes" == "$source_changes" ]] || fail "source checkout changed during the build."
    binary="$ROOT/target/$host_target/release/quarry-gpui"
    architecture="$(/usr/bin/lipo -archs "$binary")"

    /bin/mkdir -p "$ROOT/target"
    PACKAGE_STAGE="$(mktemp -d "$ROOT/target/.quarry-package.XXXXXX")"
    app="$PACKAGE_STAGE/$APP_NAME.app"
    plist="$app/Contents/Info.plist"

    /bin/mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    /bin/mkdir -p "$app/Contents/Resources/Licenses"
    /bin/cp "$ROOT/LICENSE-MIT" "$ROOT/LICENSE-APACHE" \
        "$ROOT/packaging/licenses/THIRD_PARTY_NOTICES.html" \
        "$ROOT/packaging/licenses/Sparkle-LICENSE.txt" \
        "$app/Contents/Resources/Licenses/"
    /bin/cp -R "$ROOT/packaging/licenses/rust" "$app/Contents/Resources/Licenses/Rust"
    /usr/bin/install -m 0755 "$binary" "$app/Contents/MacOS/$EXECUTABLE"
    /bin/cp "$PLIST_TEMPLATE" "$plist"
    /usr/bin/plutil -replace CFBundleShortVersionString -string "$version" "$plist"
    /usr/bin/plutil -replace CFBundleVersion -string "$build" "$plist"
    /usr/bin/plutil -replace QuarryArchitecture -string "$architecture" "$plist"
    /usr/bin/plutil -replace QuarryGitRevision -string "$revision" "$plist"
    /usr/bin/plutil -replace QuarrySourceStatus -string "$source_status" "$plist"
    if [[ -n "${QUARRY_RELEASE_TAG:-}" ]]; then
        /usr/bin/plutil -replace QuarryReleaseTag -string "$QUARRY_RELEASE_TAG" "$plist"
    fi
    if [[ -n "${QUARRY_UPDATE_PUBLIC_KEY:-}" ]]; then
        /usr/bin/plutil -replace SUPublicEDKey -string "$QUARRY_UPDATE_PUBLIC_KEY" "$plist"
    fi
    if [[ -n "${QUARRY_UPDATE_FEED_URL_PLIST:-}" ]]; then
        /usr/bin/plutil -replace SUFeedURL -string "$QUARRY_UPDATE_FEED_URL_PLIST" "$plist"
    fi
    make_icon "$app/Contents/Resources/Quarry.icns"

    # Bundle pinned Sparkle.framework when explicitly requested (e.g. `release` or
    # QUARRY_BUNDLE_SPARKLE=1) or when already cached locally (unless QUARRY_BUNDLE_SPARKLE=0).
    local bundle_sparkle="${QUARRY_BUNDLE_SPARKLE:-auto}"
    if [[ "$bundle_sparkle" == "1" ]] \
        || { [[ "$bundle_sparkle" == "auto" ]] && [[ -d "$SPARKLE_CACHE_DIR/extracted/Sparkle.framework/Versions/B" || -n "${QUARRY_SPARKLE_FRAMEWORK:-}" ]]; }
    then
        local sparkle_fw
        sparkle_fw="$(ensure_sparkle_framework)"
        /bin/mkdir -p "$app/Contents/Frameworks"
        /usr/bin/ditto "$sparkle_fw" "$app/Contents/Frameworks/Sparkle.framework"
    fi

    sign_app_bundle "$app" "-" "false"
    verify_app "$app" || fail "packaged app verification failed."

    /bin/mkdir -p "$(dirname "$PACKAGE_APP")"
    /bin/rm -rf "$PACKAGE_APP"
    /bin/mv "$app" "$PACKAGE_APP"
    /bin/rm -rf "$PACKAGE_STAGE"
    PACKAGE_STAGE=""

    printf 'Packaged %s %s (%s, %s, %s source)\n' \
        "$APP_NAME" "$version" "$revision" "$architecture" "$source_status"
    printf '%s\n' "$PACKAGE_APP"
}

install_app() {
    local install_dir candidate

    install_dir="$(dirname "$INSTALL_APP")"
    acquire_app_install_lock
    require_app_closed
    [[ -d "$install_dir" && -w "$install_dir" ]] || fail "$install_dir is not writable for this account."
    package_app
    require_app_closed

    if [[ -e "$INSTALL_APP" ]]; then
        verify_app_identity "$INSTALL_APP" || fail "the current installed app is not a valid rollback source."
        backup_app "$INSTALL_APP" "$BACKUP_ARCHIVE"
    fi
    if [[ -e "$LEGACY_INSTALL_APP" ]]; then
        verify_signed_app "$LEGACY_INSTALL_APP" \
            || fail "the legacy installed app is not a valid rollback source."
        backup_app "$LEGACY_INSTALL_APP" "$LEGACY_BACKUP_ARCHIVE"
    fi

    require_app_closed
    INSTALL_STAGE="$(mktemp -d "$install_dir/.quarry-install.XXXXXX")"
    candidate="$INSTALL_STAGE/candidate.app"
    INSTALL_PREVIOUS="$INSTALL_STAGE/previous.app"
    /usr/bin/ditto "$PACKAGE_APP" "$candidate"
    verify_app "$candidate" || fail "staged installation verification failed."
    require_app_closed

    if [[ -e "$INSTALL_APP" ]]; then
        INSTALL_REPLACED=true
        /bin/mv "$INSTALL_APP" "$INSTALL_PREVIOUS"
    fi
    INSTALL_ACTIVATED=true
    if ! /bin/mv "$candidate" "$INSTALL_APP"; then
        fail "installation failed; the previous app will be restored."
    fi
    if ! verify_app "$INSTALL_APP" \
        || ! /usr/bin/cmp -s "$PACKAGE_APP/Contents/Info.plist" "$INSTALL_APP/Contents/Info.plist" \
        || ! /usr/bin/cmp -s "$PACKAGE_APP/Contents/MacOS/$EXECUTABLE" "$INSTALL_APP/Contents/MacOS/$EXECUTABLE" \
        || ! register_app "$INSTALL_APP"
    then
        fail "installation verification failed; the previous app will be restored."
    fi

    INSTALL_COMMITTED=true
    /bin/rm -rf "$INSTALL_STAGE"
    INSTALL_STAGE=""
    INSTALL_PREVIOUS=""
    INSTALL_ACTIVATED=false
    INSTALL_REPLACED=false
    INSTALL_COMMITTED=false
    if [[ -e "$LEGACY_INSTALL_APP" ]]; then
        /bin/rm -rf "$LEGACY_INSTALL_APP"
        printf 'Removed legacy app %s\n' "$LEGACY_INSTALL_APP"
    fi
    /bin/rm -rf "$PACKAGE_APP"
    printf 'Installed and verified %s\n' "$INSTALL_APP"
}

restore_backup_app() {
    local archive="${1:-$BACKUP_ARCHIVE}"
    local install_dir archive_stage candidate

    install_dir="$(dirname "$INSTALL_APP")"
    acquire_app_install_lock
    require_app_closed
    [[ -d "$install_dir" && -w "$install_dir" ]] || fail "$install_dir is not writable for this account."
    [[ -f "$archive" ]] || fail "rollback archive not found: $archive"
    /usr/bin/unzip -tq "$archive" >/dev/null || fail "rollback archive is corrupted: $archive"

    INSTALL_STAGE="$(mktemp -d "$install_dir/.quarry-install.XXXXXX")"
    archive_stage="$INSTALL_STAGE/archive"
    candidate="$archive_stage/$APP_NAME.app"
    INSTALL_PREVIOUS="$INSTALL_STAGE/previous.app"
    /bin/mkdir "$archive_stage" || fail "could not create rollback extraction directory."
    /usr/bin/ditto -x -k "$archive" "$archive_stage" || fail "could not extract rollback archive: $archive"
    verify_app_identity "$candidate" || fail "rollback archive does not contain a valid signed Quarry.app."
    require_app_closed

    if [[ -e "$INSTALL_APP" ]]; then
        INSTALL_REPLACED=true
        /bin/mv "$INSTALL_APP" "$INSTALL_PREVIOUS"
    fi
    INSTALL_ACTIVATED=true
    if ! /bin/mv "$candidate" "$INSTALL_APP"; then
        fail "rollback failed; the existing app will be restored."
    fi
    if ! verify_app_identity "$INSTALL_APP" || ! register_app "$INSTALL_APP"; then
        fail "rollback verification failed; the existing app will be restored."
    fi

    INSTALL_COMMITTED=true
    /bin/rm -rf "$INSTALL_STAGE"
    INSTALL_STAGE=""
    INSTALL_PREVIOUS=""
    INSTALL_ACTIVATED=false
    INSTALL_REPLACED=false
    INSTALL_COMMITTED=false
    printf 'Restored and verified %s from %s\n' "$INSTALL_APP" "$archive"
}

rollback_install() {
    local restored=true
    local install_dir

    [[ -n "$INSTALL_STAGE" ]] || return 0
    install_dir="$(dirname "$INSTALL_APP")"
    if [[ "$INSTALL_COMMITTED" != true ]]; then
        if [[ "$INSTALL_ACTIVATED" == true && -e "$INSTALL_APP" ]]; then
            /bin/rm -rf "$INSTALL_APP" || restored=false
        fi
        if [[ "$INSTALL_REPLACED" == true && -e "$INSTALL_PREVIOUS" ]]; then
            if [[ -e "$INSTALL_APP" ]] || ! /bin/mv "$INSTALL_PREVIOUS" "$INSTALL_APP"; then
                restored=false
            fi
        fi
        if [[ -e "$INSTALL_APP" ]] && ! register_app "$INSTALL_APP"; then
            restored=false
        fi
    fi
    if [[ "$restored" == true ]]; then
        case "$INSTALL_STAGE" in
            "$install_dir"/.quarry-install.*) /bin/rm -rf "$INSTALL_STAGE" ;;
        esac
    else
        printf 'error: rollback app remains at %s\n' "$INSTALL_PREVIOUS" >&2
    fi
    INSTALL_STAGE=""
    INSTALL_PREVIOUS=""
    INSTALL_ACTIVATED=false
    INSTALL_REPLACED=false
    INSTALL_COMMITTED=false
    [[ "$restored" == true ]]
}

cleanup() {
    local status=$?

    set +e
    rollback_install
    case "$PACKAGE_STAGE" in
        "$ROOT"/target/.quarry-package.*) /bin/rm -rf "$PACKAGE_STAGE" ;;
    esac
    case "$BACKUP_VERIFY_DIR" in
        "$BACKUP_DIR"/.verify.*) /bin/rm -rf "$BACKUP_VERIFY_DIR" ;;
    esac
    case "$BACKUP_TEMP" in
        "$BACKUP_DIR"/*.tmp.*) /bin/rm -f "$BACKUP_TEMP" ;;
    esac
    case "$RELEASE_STAGE" in
        "$ROOT"/target/.quarry-release.*) /bin/rm -rf "$RELEASE_STAGE" ;;
    esac
    return "$status"
}

discover_developer_id() {
    local matches count
    if [[ -n "${QUARRY_SIGN_IDENTITY:-}" ]]; then
        printf '%s\n' "$QUARRY_SIGN_IDENTITY"
        return 0
    fi
    matches="$(/usr/bin/security find-identity -v -p codesigning | /usr/bin/sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p')"
    count="$(printf '%s\n' "$matches" | /usr/bin/sed '/^$/d' | /usr/bin/wc -l | /usr/bin/tr -d ' ')"
    if [[ "$count" -eq 0 ]]; then
        fail "no valid 'Developer ID Application' signing identity found in Keychain (set --identity or QUARRY_SIGN_IDENTITY)."
    fi
    if [[ "$count" -gt 1 ]]; then
        fail "multiple 'Developer ID Application' identities found; specify one with --identity or QUARRY_SIGN_IDENTITY."
    fi
    printf '%s\n' "$matches"
}

submit_for_notarization() {
    local artifact="$1"
    local notary_profile="$2"
    local log_path="$3"
    local submit_args=(submit "$artifact" --wait --output-format json)

    if [[ -n "${APPLE_API_KEY_PATH:-}" && -n "${APPLE_API_KEY_ID:-}" && -n "${APPLE_API_ISSUER_ID:-}" ]]; then
        submit_args+=(--key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID")
    elif [[ -n "${APPLE_ID:-}" && -n "${APPLE_TEAM_ID:-}" && -n "${APPLE_APP_PASSWORD:-}" ]]; then
        submit_args+=(--apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "$APPLE_APP_PASSWORD")
    else
        submit_args+=(--keychain-profile "$notary_profile")
    fi

    /usr/bin/xcrun notarytool "${submit_args[@]}" > "$log_path"
    python3 - "$log_path" <<'PY'
import json, sys
data = json.load(open(sys.argv[1], encoding="utf-8"))
status = data.get("status")
sub_id = data.get("id", "<unknown>")
print(f"Notarization submission {sub_id}: {status}")
if status != "Accepted":
    sys.exit(f"error: notarization failed with status {status!r} (see {sys.argv[1]})")
PY
}

release_app() {
    local tag="" identity="" notary_profile="${QUARRY_NOTARY_PROFILE:-quarry-notary}" out_dir=""
    local version build revision arch source_status app_stage app submit_zip dmg_stage
    local final_zip final_dmg verify_extract sums_file manifest_file

    while [[ "$#" -gt 0 ]]; do
        case "$1" in
            --tag)
                [[ "$#" -ge 2 ]] || fail "--tag requires a value."
                tag="$2"
                shift 2
                ;;
            --identity)
                [[ "$#" -ge 2 ]] || fail "--identity requires a value."
                identity="$2"
                shift 2
                ;;
            --notary-profile)
                [[ "$#" -ge 2 ]] || fail "--notary-profile requires a value."
                notary_profile="$2"
                shift 2
                ;;
            --out-dir)
                [[ "$#" -ge 2 ]] || fail "--out-dir requires a value."
                out_dir="$2"
                shift 2
                ;;
            *)
                fail "unknown release option: $1"
                ;;
        esac
    done

    for cmd in hdiutil security shasum spctl xcrun; do
        command -v "$cmd" >/dev/null || fail "required release command is unavailable: $cmd"
    done

    if [[ -n "$(git -C "$ROOT" status --porcelain --untracked-files=normal)" ]]; then
        fail "release packaging requires a clean Git working tree."
    fi
    "$ROOT/scripts/generate-notices.sh" --release-check

    if [[ -z "$identity" ]]; then
        identity="$(discover_developer_id)"
    fi

    QUARRY_BUNDLE_SPARKLE=1 QUARRY_RELEASE_TAG="${tag:-}" package_app

    version="$(plist_value CFBundleShortVersionString "$PACKAGE_APP/Contents/Info.plist")"
    build="$(plist_value CFBundleVersion "$PACKAGE_APP/Contents/Info.plist")"
    revision="$(plist_value QuarryGitRevision "$PACKAGE_APP/Contents/Info.plist")"
    arch="$(plist_value QuarryArchitecture "$PACKAGE_APP/Contents/Info.plist")"
    source_status="$(plist_value QuarrySourceStatus "$PACKAGE_APP/Contents/Info.plist")"
    [[ "$source_status" == clean ]] || fail "release candidate must have QuarrySourceStatus=clean (got: $source_status)."

    if [[ -z "$tag" ]]; then
        tag="v$version"
    fi
    [[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] \
        || fail "release tag must match vX.Y.Z or vX.Y.Z-prerelease: $tag"
    local tag_base_version="${tag#v}"
    tag_base_version="${tag_base_version%%-*}"
    [[ "$tag_base_version" == "$version" ]] \
        || fail "release tag $tag base version ($tag_base_version) does not match packaged app version ($version)."
    local tag_commit
    if tag_commit="$(git -C "$ROOT" rev-parse --verify "refs/tags/$tag^{commit}" 2>/dev/null)"; then
        [[ "$tag_commit" == "$revision" ]] \
            || fail "tag $tag points to $tag_commit, not packaged HEAD $revision (check out $tag first)."
    else
        fail "git tag $tag does not exist locally; create tag $tag on $revision before cutting a release."
    fi
    if [[ -z "$out_dir" ]]; then
        out_dir="$ROOT/target/release-artifacts/$tag"
    fi

    /bin/mkdir -p "$out_dir"
    out_dir="$(cd "$out_dir" && pwd)"
    RELEASE_STAGE="$(mktemp -d "$ROOT/target/.quarry-release.XXXXXX")"
    app_stage="$RELEASE_STAGE/app"
    app="$app_stage/$APP_NAME.app"
    submit_zip="$RELEASE_STAGE/$APP_NAME-notarization.zip"
    dmg_stage="$RELEASE_STAGE/dmg-root"
    verify_extract="$RELEASE_STAGE/verify-zip"
    final_zip="$out_dir/$APP_NAME-$tag-macos-$arch.zip"
    final_dmg="$out_dir/$APP_NAME-$tag-macos-$arch.dmg"
    sums_file="$out_dir/SHA256SUMS-macos-$arch.txt"
    manifest_file="$out_dir/release-manifest.json"

    /bin/mkdir -p "$app_stage" "$dmg_stage" "$verify_extract"
    /usr/bin/ditto "$PACKAGE_APP" "$app"
    /usr/bin/plutil -replace QuarryReleaseTag -string "$tag" "$app/Contents/Info.plist"

    printf 'Refreshing verified Sparkle %s framework for release...\n' "$SPARKLE_VERSION"
    local release_sparkle_fw
    release_sparkle_fw="$(ensure_sparkle_framework release "$RELEASE_STAGE/sparkle")"
    /bin/rm -rf "$app/Contents/Frameworks/Sparkle.framework"
    /bin/mkdir -p "$app/Contents/Frameworks"
    /usr/bin/ditto "$release_sparkle_fw" "$app/Contents/Frameworks/Sparkle.framework"

    printf 'Signing %s with %s\n' "$app" "$identity"
    [[ -d "$app/Contents/Frameworks/Sparkle.framework" ]] || fail "release app is missing Sparkle.framework."
    sign_app_bundle "$app" "$identity" "true"
    verify_app "$app" || fail "Developer ID signed app verification failed."

    printf 'Submitting %s for Apple notarization...\n' "$APP_NAME.app"
    /usr/bin/ditto -c -k --sequesterRsrc --keepParent "$app" "$submit_zip"
    submit_for_notarization "$submit_zip" "$notary_profile" "$out_dir/notarization-app.json"

    /usr/bin/xcrun stapler staple "$app"
    /usr/bin/xcrun stapler validate "$app"
    /usr/sbin/spctl --assess --type execute --verbose=2 "$app"

    # Repack stapled .app into final release ZIP and verify extraction round-trip.
    /bin/rm -f "$final_zip"
    /usr/bin/ditto -c -k --sequesterRsrc --keepParent "$app" "$final_zip"
    /usr/bin/ditto -x -k "$final_zip" "$verify_extract"
    verify_app "$verify_extract/$APP_NAME.app" || fail "extracted release ZIP verification failed."
    /usr/bin/xcrun stapler validate "$verify_extract/$APP_NAME.app"

    # Build, Developer ID sign, notarize, and staple the release DMG.
    /usr/bin/ditto "$app" "$dmg_stage/$APP_NAME.app"
    /bin/ln -s /Applications "$dmg_stage/Applications"
    /bin/rm -f "$final_dmg"
    /usr/bin/hdiutil create -volname "$APP_NAME" -srcfolder "$dmg_stage" -ov -format UDZO "$final_dmg" >/dev/null
    /usr/bin/codesign --force --timestamp --sign "$identity" "$final_dmg"
    /usr/bin/codesign --verify --verbose=2 "$final_dmg"

    printf 'Submitting %s for Apple notarization...\n' "$(basename "$final_dmg")"
    submit_for_notarization "$final_dmg" "$notary_profile" "$out_dir/notarization-dmg.json"
    /usr/bin/xcrun stapler staple "$final_dmg"
    /usr/bin/xcrun stapler validate "$final_dmg"

    (
        cd "$out_dir"
        /usr/bin/shasum -a 256 "$(basename "$final_dmg")" "$(basename "$final_zip")" > "$sums_file"
    )
    python3 - "$manifest_file" "$tag" "$version" "$build" "$revision" "$arch" "$final_dmg" "$final_zip" <<'PY'
import hashlib, json, pathlib, sys
manifest_path, tag, version, build, rev, arch, dmg_p, zip_p = sys.argv[1:]
def info(p):
    path = pathlib.Path(p)
    data = path.read_bytes()
    return {
        "file": path.name,
        "bytes": len(data),
        "sha256": hashlib.sha256(data).hexdigest(),
    }
payload = {
    "tag": tag,
    "version": version,
    "build": build,
    "git_revision": rev,
    "architecture": arch,
    "artifacts": [info(dmg_p), info(zip_p)],
}
pathlib.Path(manifest_path).write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
print(json.dumps(payload, indent=2))
PY

    /bin/rm -rf "$RELEASE_STAGE"
    RELEASE_STAGE=""
    printf 'Release artifacts ready in %s\n' "$out_dir"
    /bin/cat "$sums_file"
}

make_test_signed_app() {
    local app="$1"
    local revision="$2"
    local plist="$app/Contents/Info.plist"

    /bin/mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    printf '#!/bin/sh\nexit 0\n' > "$app/Contents/MacOS/$EXECUTABLE"
    /bin/chmod 0755 "$app/Contents/MacOS/$EXECUTABLE"
    /bin/cp "$PLIST_TEMPLATE" "$plist"
    /usr/bin/plutil -replace CFBundleShortVersionString -string "0.1.0" "$plist"
    /usr/bin/plutil -replace CFBundleVersion -string "1" "$plist"
    /usr/bin/plutil -replace QuarryArchitecture -string "arm64" "$plist"
    /usr/bin/plutil -replace QuarryGitRevision -string "$revision" "$plist"
    /usr/bin/plutil -replace QuarrySourceStatus -string "clean" "$plist"
    printf 'test-icon\n' > "$app/Contents/Resources/Quarry.icns"
    /usr/bin/codesign --force --deep --sign - --timestamp=none "$app" >/dev/null 2>&1
}

self_test_rollback() {
    local test_root old_src new_src target_src old_archive target_archive corrupt_zip wrong_src wrong_zip fail_once_lsregister

    test_root="$(mktemp -d /private/tmp/quarry-rollback-test.XXXXXX)"
    LSREGISTER=/usr/bin/true
    INSTALL_APP="$test_root/Quarry.app"
    INSTALL_STAGE="$test_root/.quarry-install.test"
    INSTALL_PREVIOUS="$INSTALL_STAGE/previous.app"
    /bin/mkdir -p "$INSTALL_APP" "$INSTALL_PREVIOUS"
    /usr/bin/touch "$INSTALL_APP/new.marker" "$INSTALL_PREVIOUS/old.marker"
    INSTALL_ACTIVATED=true
    INSTALL_REPLACED=true
    INSTALL_COMMITTED=false
    rollback_install
    if [[ ! -f "$INSTALL_APP/old.marker" || -e "$INSTALL_APP/new.marker" ]]; then
        fail "rollback self-test failed; test data remains at $test_root"
    fi
    /bin/rm -rf "$INSTALL_APP"

    BACKUP_DIR="$test_root/backups"
    APP_INSTALL_LOCK_FILE="$test_root/install.lock"
    old_src="$test_root/old-src/$APP_NAME.app"
    new_src="$test_root/new-src/$APP_NAME.app"
    target_src="$test_root/target-src/$APP_NAME.app"
    old_archive="$BACKUP_DIR/old.zip"
    target_archive="$BACKUP_DIR/target.zip"
    corrupt_zip="$BACKUP_DIR/corrupt.zip"
    wrong_src="$test_root/wrong-src/Other.app"
    wrong_zip="$BACKUP_DIR/wrong.zip"

    make_test_signed_app "$old_src" "rev-old"
    make_test_signed_app "$new_src" "rev-new"
    make_test_signed_app "$target_src" "rev-target"
    backup_app "$old_src" "$old_archive" >/dev/null
    backup_app "$target_src" "$target_archive" >/dev/null
    /usr/bin/ditto "$new_src" "$INSTALL_APP"

    # 1. Valid archive restore replaces the current app with the archived bundle.
    (
        trap cleanup EXIT
        LSREGISTER=/usr/bin/true
        require_app_closed() { return 0; }
        restore_backup_app "$old_archive" >/dev/null
    ) || fail "valid archive restore failed; test data remains at $test_root"
    [[ "$(plist_value QuarryGitRevision "$INSTALL_APP/Contents/Info.plist")" == "rev-old" ]] \
        || fail "valid archive restore did not activate expected revision; test data remains at $test_root"

    # 2. Corrupt archive is rejected and leaves the installed app untouched.
    printf 'not a valid zip archive\n' > "$corrupt_zip"
    if (
        trap cleanup EXIT
        LSREGISTER=/usr/bin/true
        require_app_closed() { return 0; }
        restore_backup_app "$corrupt_zip" >/dev/null 2>&1
    ); then
        fail "corrupt rollback archive was accepted; test data remains at $test_root"
    fi
    [[ "$(plist_value QuarryGitRevision "$INSTALL_APP/Contents/Info.plist")" == "rev-old" ]] \
        || fail "corrupt archive changed the installed app; test data remains at $test_root"

    # 3. Wrong-shaped archive (valid zip without Quarry.app) is rejected cleanly.
    /bin/mkdir -p "$wrong_src"
    printf 'wrong\n' > "$wrong_src/marker"
    /usr/bin/ditto -c -k --keepParent "$wrong_src" "$wrong_zip"
    if (
        trap cleanup EXIT
        LSREGISTER=/usr/bin/true
        require_app_closed() { return 0; }
        restore_backup_app "$wrong_zip" >/dev/null 2>&1
    ); then
        fail "wrong-shaped rollback archive was accepted; test data remains at $test_root"
    fi
    [[ "$(plist_value QuarryGitRevision "$INSTALL_APP/Contents/Info.plist")" == "rev-old" ]] \
        || fail "wrong-shaped archive changed the installed app; test data remains at $test_root"

    # 4. Post-swap verification/registration failure restores the previous app,
    # even when the archive also contains a top-level previous.app entry.
    /bin/mkdir -p "$test_root/target-src/previous.app"
    printf 'decoy\n' > "$test_root/target-src/previous.app/decoy.marker"
    /usr/bin/ditto -c -k --sequesterRsrc "$test_root/target-src" "$target_archive"
    fail_once_lsregister="$test_root/fail-once-lsregister.sh"
    cat > "$fail_once_lsregister" <<EOF
#!/bin/sh
if [ ! -f "$test_root/lsregister-failed-once" ]; then
    : > "$test_root/lsregister-failed-once"
    exit 1
fi
exit 0
EOF
    /bin/chmod 0755 "$fail_once_lsregister"
    if (
        trap cleanup EXIT
        LSREGISTER="$fail_once_lsregister"
        require_app_closed() { return 0; }
        restore_backup_app "$target_archive" >/dev/null 2>&1
    ); then
        fail "post-swap registration failure was not detected; test data remains at $test_root"
    fi
    [[ "$(plist_value QuarryGitRevision "$INSTALL_APP/Contents/Info.plist")" == "rev-old" ]] \
        || fail "post-swap rollback did not restore previous app; test data remains at $test_root"
    if /usr/bin/find "$test_root" -maxdepth 1 -name '.quarry-install.*' | grep -q .; then
        fail "post-swap rollback left staging directory behind; test data remains at $test_root"
    fi

    /bin/rm -rf "$test_root"
    printf 'Rollback self-test passed.\n'
}

self_test_licenses() {
    local test_root notice

    test_root="$(mktemp -d /private/tmp/quarry-license-test.XXXXXX)"
    /bin/mkdir -p "$test_root/Contents/Resources/Licenses/Rust"
    for notice in "${LICENSE_RESOURCES[@]}"; do
        printf 'test notice\n' > "$test_root/Contents/Resources/Licenses/$notice"
    done
    verify_app_licenses "$test_root" || fail "complete license notices were rejected."
    for notice in "${LICENSE_RESOURCES[@]}"; do
        : > "$test_root/Contents/Resources/Licenses/$notice"
        if verify_app_licenses "$test_root" 2>/dev/null; then
            fail "empty license notice was accepted: $notice"
        fi
        /bin/rm "$test_root/Contents/Resources/Licenses/$notice"
        if verify_app_licenses "$test_root" 2>/dev/null; then
            fail "missing license notice was accepted: $notice"
        fi
        printf 'test notice\n' > "$test_root/Contents/Resources/Licenses/$notice"
    done
    /bin/rm -rf "$test_root"
    printf 'License notice self-test passed.\n'
}

usage() {
    printf 'Usage: %s package|install|release [--tag vX.Y.Z] [--identity ID] [--notary-profile NAME] [--out-dir DIR]|rollback [archive-path]|verify [app-path]|self-test\n' "$0"
}

trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

require_macos
case "${1:-package}" in
    package | install | release | rollback) run_with_lock "$@" ;;
esac
case "${1:-package}" in
    package)
        [[ "$#" -eq 0 || "$#" -eq 1 ]] || { usage >&2; exit 2; }
        package_app
        ;;
    install)
        [[ "$#" -eq 1 ]] || { usage >&2; exit 2; }
        install_app
        ;;
    release)
        shift
        release_app "$@"
        ;;
    rollback)
        [[ "$#" -le 2 ]] || { usage >&2; exit 2; }
        restore_backup_app "${2:-$BACKUP_ARCHIVE}"
        ;;
    verify)
        [[ "$#" -le 2 ]] || { usage >&2; exit 2; }
        verify_app "${2:-$INSTALL_APP}" || fail "app verification failed."
        printf 'Verified %s\n' "${2:-$INSTALL_APP}"
        ;;
    self-test)
        [[ "$#" -eq 1 ]] || { usage >&2; exit 2; }
        self_test_rollback
        self_test_licenses
        python3 -B "$ROOT/packaging/licenses/test_generate.py"
        python3 -B "$ROOT/scripts/test_extract_release_notes.py"
        python3 -B "$ROOT/scripts/test_generate_update_feeds.py"
        ;;
    *)
        usage >&2
        exit 2
        ;;
esac
