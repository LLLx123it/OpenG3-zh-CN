#!/usr/bin/env sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 OpenG3 contributors
# Assemble the GPS-HAL boot constructor stub and emit its bytes.
#
#   NDK=/path/to/android-ndk-r27c sh build.sh
#
# The stub (openg3_gps_ctor.S) is a freestanding, relocation-free aarch64 blob
# that OpenG3's ELF patcher injects into the user's gps.default.so. Because it
# carries no relocations, the patcher embeds its raw bytes directly: this script
# assembles it, checks there are no relocations, disassembles it for review, and
# prints the bytes as the Rust array to paste into
# `desktop/openg3-core/src/gpshook.rs` (const STUB) when the source changes.
set -e
: "${NDK:?set NDK to your Android NDK path (e.g. ~/Android/android-ndk-r27c)}"

case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*) HOST=windows-x86_64; EXE=.exe ;;
    Darwin)               HOST=darwin-x86_64;  EXE= ;;
    *)                    HOST=linux-x86_64;   EXE= ;;
esac
BIN="$NDK/toolchains/llvm/prebuilt/$HOST/bin"
TARGET=aarch64-linux-android28
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT

"$BIN/clang$EXE" --target=$TARGET -c openg3_gps_ctor.S -o "$OUT/stub.o"

# A relocation would make the embedded bytes position-dependent — refuse it.
if "$BIN/llvm-readelf$EXE" -r "$OUT/stub.o" | grep -q "contains"; then
    echo "ERROR: the stub has relocations; it must be fully PC-relative." >&2
    "$BIN/llvm-readelf$EXE" -r "$OUT/stub.o" >&2
    exit 1
fi

echo "=== disassembly (for review) ==="
"$BIN/llvm-objdump$EXE" -d "$OUT/stub.o"

"$BIN/llvm-objcopy$EXE" -O binary --only-section=.text "$OUT/stub.o" "$OUT/stub.bin"

echo ""
echo "=== STUB bytes for gpshook.rs (paste into const STUB) ==="
PY=$(command -v python3 || command -v python)
: "${PY:?python3 (or python) is required to emit the byte array}"
"$PY" - "$OUT/stub.bin" <<'PY'
import sys
b = open(sys.argv[1], "rb").read()
print(f"// {len(b)} bytes, assembled from goggles/gpshook/openg3_gps_ctor.S")
for i in range(0, len(b), 12):
    print("    " + " ".join(f"0x{c:02x}," for c in b[i:i + 12]))
PY
