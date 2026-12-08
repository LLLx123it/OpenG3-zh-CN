#!/system/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 OpenG3 contributors
# OpenG3 studio capture: dji_media_server with openg3_tap.so preloaded (RAM only).
#   start   stop the stock service (setprop dji.media_server 0), launch the
#           same binary with the tap preloaded, under a supervisor: whenever
#           our instance exits, for any reason, the supervisor gives the stock
#           service back (setprop dji.media_server 1)
#   stop    end our instance; the stock service comes back
#   status  RUNNING <pid> | STOCK
# Started only by OpenG3, never at boot. The goggles' video stops for a few
# seconds on start and on stop: on the ground only.
LIB=/data/local/tmp/openg3_tap.so
PIDF=/data/local/tmp/openg3_studio.pid
LOG=/data/local/tmp/openg3_studio.log
CTXF=/data/local/tmp/openg3_studio.ctx
ENVF=/data/local/tmp/openg3_studio.env
BIN=/system/bin/dji_media_server
# Our instance must run like init's: same SELinux domain (servicemanager's
# userspace SELinux cache still enforces after the RAM permissive switch and
# refuses addService to u:r:su) and same environment.

ours() {
    [ -f $PIDF ] || return 1
    P=$(cat $PIDF)
    [ -n "$P" ] && kill -0 $P 2>/dev/null && grep -q -F openg3_tap.so /proc/$P/maps 2>/dev/null
}

case "$1" in
supervise)
    trap '' HUP
    CTX=$(cat $CTXF 2>/dev/null)
    [ -n "$CTX" ] || CTX=u:r:dji_services:s0
    ENVV=$(cat $ENVF 2>/dev/null)
    [ -n "$ENVV" ] || ENVV="PATH=/sbin:/system/sbin:/system/bin:/system/xbin ANDROID_ROOT=/system ANDROID_DATA=/data"
    # the tap is preloaded into the media server only (not into runcon/env)
    env -i $ENVV /system/bin/runcon $CTX /system/bin/env LD_PRELOAD=$LIB $BIN </dev/null >>$LOG 2>&1 &
    P=$!
    echo $P > $PIDF
    echo "$(date '+%T') media server $P started with the tap" >> $LOG
    wait $P
    echo "$(date '+%T') media server $P exited ($?): stock service back" >> $LOG
    rm -f $PIDF
    setprop dji.media_server 1
    ;;
start)
    if ours; then echo "RUNNING $(cat $PIDF)"; exit 0; fi
    [ -f $LIB ] || { echo NOLIB; exit 1; }
    # copy the stock instance's SELinux context and environment
    SP=$(pidof dji_media_server)
    if [ -n "$SP" ]; then
        tr -d '\000' < /proc/$SP/attr/current > $CTXF
        tr '\000' '\n' < /proc/$SP/environ > $ENVF
    fi
    setprop dji.media_server 0
    i=0
    while pidof dji_media_server >/dev/null; do
        i=$((i + 1))
        if [ $i -gt 50 ]; then setprop dji.media_server 1; echo STOP_TIMEOUT; exit 1; fi
        sleep 0.2
    done
    trap '' HUP
    setsid sh $0 supervise </dev/null >>$LOG 2>&1 &
    sleep 2
    if ours; then echo "RUNNING $(cat $PIDF)"; exit 0; fi
    echo FAILED
    exit 1
    ;;
stop)
    if ours; then
        P=$(cat $PIDF)
        kill $P
        i=0
        while kill -0 $P 2>/dev/null; do
            i=$((i + 1))
            [ $i -gt 25 ] && kill -9 $P
            sleep 0.2
        done
    fi
    [ "$(getprop dji.media_server)" = 1 ] || setprop dji.media_server 1
    i=0
    while ! pidof dji_media_server >/dev/null; do
        i=$((i + 1))
        if [ $i -gt 50 ]; then echo STOCK_NOT_BACK; exit 1; fi
        sleep 0.2
    done
    echo STOCK
    ;;
status)
    if ours; then echo "RUNNING $(cat $PIDF)"; else echo STOCK; fi
    ;;
*)
    echo "usage: $0 start|stop|status"
    exit 2
    ;;
esac
