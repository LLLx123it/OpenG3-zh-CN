#!/usr/bin/env sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 OpenG3 contributors
# Build the one-click OpenG3 release: the goggles-side artifacts first, then the
# desktop apps (which embed them into the installer exe). Run from the repo root.
#
#   NDK=/path/to/android-ndk-r27c sh scripts/build-release.sh
#
# Needs: the Android NDK (r27c+), and the Rust target aarch64-unknown-linux-musl
# (rustup target add aarch64-unknown-linux-musl).
set -e
: "${NDK:?set NDK to your Android NDK path (e.g. ~/Android/android-ndk-r27c)}"
ROOT=$(cd "$(dirname "$0")/.." && pwd)

echo "[1/3] goggles mods (NDK)…"
( cd "$ROOT/goggles" && NDK="$NDK" sh build.sh )

echo "[2/3] g3stream helper (aarch64)…"
( cd "$ROOT/goggles/g3stream" && cargo build --release )

echo "[3/3] desktop apps (embedding the payload)…"
( cd "$ROOT/desktop" && cargo build --release -p openg3 -p openg3-bridge )

echo "done:"
echo "  $ROOT/desktop/target/release/openg3.exe         (installer + control)"
echo "  $ROOT/desktop/target/release/openg3-bridge.exe  (studio PC app)"
