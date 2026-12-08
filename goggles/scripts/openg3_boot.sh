#!/system/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 OpenG3 contributors
#
# openg3_boot.sh — the boot-persistence launcher.
#
# Run at every boot by the DT_INIT constructor injected into gps.default.so
# (openg3-core::gpshook), inside dji_sys — SELinux domain dji_services, under
# enforcing, early in boot. It takes over the goggles UI: as soon as init
# launches the stock dji_glasses it stops it (before it finishes rendering) and
# relaunches it with the OpenG3 loader + mods on LD_PRELOAD, then supervises.
# Because this already runs in dji_services, the relaunched dji_glasses inherits
# that domain — no runcon needed (unlike the PC-side session launcher).
#
# Speed: the stock UI is grabbed the instant its process appears and the wait
# for it to die is a fast poll (no fixed sleep), so persistence adds as little
# as possible to boot — our render replaces the stock render rather than
# following a finished one.
#
# Anti-brick:
#   * kill-switch /data/.openg3_disabled => stay stock, no-op.
#   * cross-boot counter: +1 each boot, SELF-DISABLE at MAXFAIL un-acked boots,
#     but RESET once the modded UI has stayed up GRACE seconds (a healthy boot),
#     so normal boots never accumulate.
#   * within-session supervisor: respawn on crash, give up after 5 crashes in
#     120 s and hand the display back to the stock init service.
#   * if the stock dji_glasses cannot be stopped, ABORT (never two instances).

export PATH=/sbin:/system/sbin:/system/bin:/system/xbin

# Each boot starts with the Settings > Mods page available: clear the in-session
# guard (mod_control re-hides the page only if the UI restarts twice in <90 s
# within THIS session). /tmp is not reliably cleared at boot on this firmware,
# so we clear it ourselves rather than let a stale count hide the page.
rm -f /tmp/openg3_menu_guard 2>/dev/null

KILL=/data/.openg3_disabled
CNT=/data/.openg3_bootcount
PRELOAD_FILE=/vendor/openg3/preload
RESTART=/data/local/tmp/openg3_restart
LOG=/data/local/tmp/openg3_boot.log
BIN=/system/bin/dji_glasses
ARGS="-g -f"
MAXFAIL=5
GRACE=45

log() {
    echo "$(date '+%H:%M:%S' 2>/dev/null) $1" >> "$LOG" 2>/dev/null
    echo "[openg3] $1" > /dev/kmsg 2>/dev/null
}

[ -f "$KILL" ] && { log "kill-switch present -> stock, no-op"; exit 0; }

# cross-boot counter: self-disable after MAXFAIL boots that never acked healthy
n=0
[ -f "$CNT" ] && n=$(cat "$CNT" 2>/dev/null)
case "$n" in ''|*[!0-9]*) n=0 ;; esac
n=$((n + 1))
echo "$n" > "$CNT" 2>/dev/null
if [ "$n" -ge "$MAXFAIL" ]; then
    log "$n un-acked boots -> self-disable (stay stock)"
    touch "$KILL" 2>/dev/null
    exit 0
fi
log "boot attempt $n/$MAXFAIL ctx=$(cat /proc/self/attr/current 2>/dev/null) enforce=$(getenforce 2>/dev/null)"

PRELOAD=$(cat "$PRELOAD_FILE" 2>/dev/null)
[ -n "$PRELOAD" ] || { log "no preload file -> stock"; exit 0; }
case "$PRELOAD" in
    */openg3_loader.so*) : ;;
    *) log "preload has no loader -> stock"; exit 0 ;;
esac

# Wait (bounded, ~30 s) for init to launch the stock dji_glasses, then grab it
# the instant it appears — before it renders — and wait only until it is gone.
i=0
while [ -z "$(pidof dji_glasses)" ] && [ "$i" -lt 150 ]; do sleep 0.2; i=$((i + 1)); done
stop dji_glasses 2>/dev/null
i=0
while [ -n "$(pidof dji_glasses)" ] && [ "$i" -lt 50 ]; do
    kill $(pidof dji_glasses) 2>/dev/null
    sleep 0.1
    i=$((i + 1))
done
if [ -n "$(pidof dji_glasses)" ]; then
    log "stock dji_glasses will not stop -> ABORT, hand back to stock"
    start dji_glasses 2>/dev/null
    exit 0
fi
log "stock dji_glasses stopped; taking over"

crash=0
t0=$(date +%s 2>/dev/null)
while true; do
    rm -f "$RESTART" 2>/dev/null
    LD_PRELOAD="$PRELOAD" "$BIN" $ARGS &
    gpid=$!
    log "modded dji_glasses started pid=$gpid"
    # healthy-boot ack: still up after GRACE s -> reset the cross-boot counter
    ( sleep "$GRACE"; kill -0 "$gpid" 2>/dev/null && { rm -f "$CNT"; log "healthy boot (+${GRACE}s) -> counter reset"; } ) &
    wait "$gpid"
    log "modded dji_glasses exited rc=$?"

    if [ -f "$RESTART" ]; then
        rm -f "$RESTART" 2>/dev/null
        log "intentional restart"
        continue
    fi
    [ -f "$KILL" ] && { log "kill-switch set -> hand UI back to stock"; break; }

    now=$(date +%s 2>/dev/null)
    [ $((now - t0)) -ge 120 ] && { crash=0; t0=$now; }
    crash=$((crash + 1))
    if [ "$crash" -ge 5 ]; then
        log "$crash crashes in <120s -> give up, hand UI back to stock"
        break
    fi
    log "respawn #$crash in 1s"
    sleep 1
done

start dji_glasses 2>/dev/null
log "=== fell back to stock dji_glasses ==="
exit 0
