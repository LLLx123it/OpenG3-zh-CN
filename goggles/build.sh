#!/usr/bin/env sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 OpenG3 contributors
# Build the OpenG3 goggles-side mods with the Android NDK (r27c or newer).
#
#   NDK=/path/to/android-ndk-r27c sh build.sh
#
# Outputs to goggles/build/ (git-ignored); the OpenG3 installer pushes them to
# the device. Cross-platform: picks the NDK host toolchain for your OS.
set -e
: "${NDK:?set NDK to your Android NDK path (e.g. ~/Android/android-ndk-r27c)}"

case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*) HOST=windows-x86_64; EXE=.exe ;;
    Darwin)               HOST=darwin-x86_64;  EXE= ;;
    *)                    HOST=linux-x86_64;   EXE= ;;
esac
CLANG="$NDK/toolchains/llvm/prebuilt/$HOST/bin/clang$EXE"
TARGET=aarch64-linux-android28
OUT=build
INC=mods/include

mkdir -p "$OUT/sim"

# openg3_loader: LD_PRELOAD'd into the goggles UI, drives each mod's
# init/register handshake (links libc; runs inside dji_glasses).
"$CLANG" --target=$TARGET -shared -fPIC -O2 -fuse-ld=lld \
    -Wl,-soname,openg3_loader.so -o "$OUT/openg3_loader.so" loader/openg3_loader.c -ldl
echo "built $OUT/openg3_loader.so"

# mod_control: the "Mods" page in the goggles' Settings menu, and the agent that
# runs the simulator, RealView and OTG commands (no libc, freestanding).
# -O1, not -O2: with this NDK/lld the -O2 link drops/zeroes parts of the merged
# string table (menu labels come out empty), -O1 keeps every literal intact.
"$CLANG" --target=$TARGET -shared -fPIC -O1 -fno-builtin -nostdlib -fuse-ld=lld \
    -I"$INC" -Wl,-soname,mod_control.so -o "$OUT/mod_control.so" mods/control/mod.c
echo "built $OUT/mod_control.so"

# openg3_bitmap: custom-wallpaper hook (redirects extern_bitmap reads to
# /vendor/custom; no libc, freestanding).
"$CLANG" --target=$TARGET -shared -fPIC -O2 -fno-builtin -nostdlib -fuse-ld=lld \
    -I"$INC" -Wl,-soname,openg3_bitmap.so -o "$OUT/openg3_bitmap.so" mods/bitmap/mod.c
echo "built $OUT/openg3_bitmap.so"

# mod_theme: custom fonts, menu/OSD themes, text colours, the Overlay and the
# curved OSD (links libc/libm/libdl for stb_truetype; theme/mod.c includes the
# other theme/*.c units).
"$CLANG" --target=$TARGET -shared -fPIC -O2 -fvisibility=hidden \
    -I"$INC" -Wl,-soname,mod_theme.so -o "$OUT/mod_theme.so" mods/theme/mod.c -lm -ldl
echo "built $OUT/mod_theme.so"

# openg3_tap: preloaded into the media server, taps the LiveView/Studio stream
# and tunes the share encoder (full frame rate, parameter sets for late joiners).
"$CLANG" --target=$TARGET -shared -fPIC -O2 -Wall -Wextra -fvisibility=hidden \
    -Wl,-soname,openg3_tap.so -Wl,-z,defs -o "$OUT/openg3_tap.so" mods/studio/tap.c -ldl
echo "built $OUT/openg3_tap.so"

# sim_receiver: PC-window simulator receiver (executable; DJI libraries are
# dlopen'ed on the device). It exports its duss_hal_display_timing_set, which
# DJI's display sink then calls instead of the HAL's (the panel's refresh).
"$CLANG" --target=$TARGET -O2 -Wall -Wextra -Wl,--export-dynamic-symbol=duss_hal_display_timing_set -o "$OUT/sim/sim_receiver" mods/sim/receiver.c -ldl
echo "built $OUT/sim/sim_receiver"
