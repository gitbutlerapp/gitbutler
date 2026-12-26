#!/usr/bin/env bash
set -euo pipefail

THIS="$0"
function log {
    printf "[%s] %s\n\n" "$THIS" "$*"
}

ROOT="$(dirname "$THIS")/../.."

# Use CARGO_BUILD_TARGET if set, otherwise use rustc default triple
if [ -n "${CARGO_BUILD_TARGET:-}" ]; then
    TRIPLE="$CARGO_BUILD_TARGET"
else
    TRIPLE=${TRIPLE_OVERRIDE:-$(rustc --print host-tuple)}
fi

TARGET_ROOT="${CARGO_TARGET_DIR:-$ROOT/target}/${TRIPLE_OVERRIDE:-${CARGO_BUILD_TARGET:+$CARGO_BUILD_TARGET}}/release"
CRATE_ROOT="$ROOT/crates/gitbutler-tauri"

# BINARIES
ASKPASS="gitbutler-git-askpass"
BUT="but"

if [ -f "$TARGET_ROOT/$ASKPASS.exe" ]; then
    log injecting windows gitbutler-git binaries into crates/gitbutler-tauri "(TRIPLE=${TRIPLE})"
    cp -v "$TARGET_ROOT/$ASKPASS.exe" "$CRATE_ROOT/$ASKPASS-${TRIPLE}.exe"
    if [ -f "$TARGET_ROOT/$BUT.exe" ]; then
      # Bundled as a resource (see `scripts/release.sh`), so that it ends up in `<install dir>/bin`.
      mkdir -p "$CRATE_ROOT/bin"
      cp -v "$TARGET_ROOT/$BUT.exe" "$CRATE_ROOT/bin/$BUT.exe"
    fi
elif [ -f "$TARGET_ROOT/$ASKPASS" ]; then
    log injecting gitbutler-git binaries into crates/gitbutler-tauri "(TRIPLE=${TRIPLE})"
    cp -v "$TARGET_ROOT/$ASKPASS" "$CRATE_ROOT/$ASKPASS-${TRIPLE}"
else
    log gitbutler-git binaries are not built
    exit 1
fi
