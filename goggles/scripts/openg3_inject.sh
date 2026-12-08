#!/system/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 OpenG3 contributors
#
# openg3_inject.sh — the OpenG3 mod launcher.
#
# Takes over the goggles interface: stops the stock dji_glasses and relaunches
# it with the OpenG3 loader + mods on LD_PRELOAD, so their interposition
# (overlay, bitmap/wallpaper, theme) is mapped before symbol binding and the
# loader's openg3_mod_init then wires each mod in. It then supervises the UI: a
# crash is respawned, but after too many crashes in a short window the launcher
# hands the display back to the stock init service, so the goggles are never
# left without a usable UI. A mod that needs the UI to reload at start touches
# /data/local/tmp/openg3_restart before exiting; that is respawned at once and
# not counted as a crash.
#
# Expects SELinux permissive and root (the OpenG3 installer arranges both). The
# preload comes from /data/local/tmp/openg3_preload if present, otherwise it is
# built from the mods the installer deployed. This is the session launcher; the
# persistent boot hook is installed separately and reuses the same supervision.
#
# Safety first: if the stock dji_glasses cannot be stopped, ABORT rather than
# run a second instance.

BIN=/system/bin/dji_glasses
ARGS="-g -f"
CTX=u:r:dji_services:s0
ENVPATH=/sbin:/system/sbin:/system/bin:/system/xbin
PRELOAD_FILE=/data/local/tmp/openg3_preload
RESTART=/data/local/tmp/openg3_restart
DISABLE=/data/.openg3_disabled
LOG=/data/local/tmp/openg3_inject.log
MAXCRASH=5
WINDOW=120

log() {
    echo "$(date '+%H:%M:%S' 2>/dev/null) $1" >> "$LOG" 2>/dev/null
    echo "[openg3] $1" > /dev/kmsg 2>/dev/null
}

# LD_PRELOAD to launch with: the installer's file, else the mods it deployed to
# /data/local/tmp (loader first — its order decides interposition).
build_preload() {
    if [ -s "$PRELOAD_FILE" ]; then
        cat "$PRELOAD_FILE"
        return
    fi
    p=/data/local/tmp/openg3_loader.so
    for m in mod_control mod_theme openg3_bitmap; do
        [ -f "/data/local/tmp/$m.so" ] && p="$p:/data/local/tmp/$m.so"
    done
    echo "$p"
}

# Detach from the adb shell so supervision outlives the connection.
if [ "$1" != "--child" ]; then
    setsid sh "$0" --child </dev/null >/dev/null 2>&1 &
    exit 0
fi

[ -f "$DISABLE" ] && { log "kill-switch present -> stock, no-op"; exit 0; }

# fresh Settings > Mods guard for this launch (see openg3_boot.sh).
rm -f /tmp/openg3_menu_guard 2>/dev/null

LOADER=/data/local/tmp/openg3_loader.so
[ -f "$LOADER" ] || LOADER=/vendor/openg3/openg3_loader.so
[ -f "$LOADER" ] || { log "loader missing -> stock, no-op"; exit 0; }

PRELOAD=$(build_preload)
log "=== launcher start ctx=$(cat /proc/self/attr/current 2>/dev/null) enforce=$(getenforce 2>/dev/null) ==="
log "preload=$PRELOAD"

# Stop the stock UI cleanly through init; fall back to a direct kill if ctl.stop
# is refused (or if a hand-launched instance is running). Never two instances.
stop dji_glasses 2>/dev/null
i=0
while [ -n "$(pidof dji_glasses)" ] && [ "$i" -lt 10 ]; do sleep 1; i=$((i + 1)); done
if [ -n "$(pidof dji_glasses)" ]; then
    kill $(pidof dji_glasses) 2>/dev/null
    sleep 2
fi
if [ -n "$(pidof dji_glasses)" ]; then
    log "stock dji_glasses will not stop (pid $(pidof dji_glasses)) -> ABORT, leaving stock UI"
    exit 0
fi
log "stock dji_glasses stopped; taking over"

crash=0
t0=$(date +%s 2>/dev/null)
while true; do
    rm -f "$RESTART" 2>/dev/null
    runcon "$CTX" env -i PATH="$ENVPATH" LD_PRELOAD="$PRELOAD" "$BIN" $ARGS &
    gpid=$!
    log "modded dji_glasses started pid=$gpid"
    wait "$gpid"
    log "modded dji_glasses exited rc=$?"

    if [ -f "$RESTART" ]; then
        rm -f "$RESTART" 2>/dev/null
        log "intentional restart"
        continue
    fi
    [ -f "$DISABLE" ] && { log "kill-switch set -> hand UI back to stock"; break; }

    now=$(date +%s 2>/dev/null)
    [ $((now - t0)) -ge "$WINDOW" ] && { crash=0; t0=$now; }
    crash=$((crash + 1))
    if [ "$crash" -ge "$MAXCRASH" ]; then
        log "$crash crashes in <${WINDOW}s -> give up, hand UI back to stock"
        break
    fi
    log "respawn #$crash in 2s"
    sleep 2
done

start dji_glasses 2>/dev/null
log "=== fell back to stock dji_glasses ==="
exit 0
