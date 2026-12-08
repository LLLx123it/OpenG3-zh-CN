// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
/* openg3_tap.so - preloaded into dji_media_server for OpenG3's mirror view
 * (LiveView and Studio, both from DJI's share encoder).
 *
 * What it taps: libwl_codec.so calls its own debug dumps, disabled in retail
 * builds so the calls do nothing (firmware 01.00.1600), through its PLT, and
 * the library is not DF_SYMBOLIC, so these preloaded definitions receive
 * every frame; each copies the frame to one local reader and calls the
 * original:
 *  - wl_codec_venc_send_dump(obj, frame, len): each frame of the LiveView
 *    share encoder (slots 4-7), what OpenG3 shows;
 *  - wl_codec_vdec_recv_dump(obj, frame, len): each frame of the drone's video
 *    right after it went to the hardware decoder (slots 0-3), relayed only on
 *    request (NATIVE_FLAG); otherwise only a notice of its size goes out
 *    (header alone, flag 2: the PC shows the drone's frame rate and bitrate).
 * It also keeps every screen frame for the share, makes the share encoder read
 * OpenG3's settings and limits its full pictures (see below).
 *
 * Safety rules:
 *  - never blocks DJI's receive thread: one non-blocking sendmsg per frame on a
 *    SOCK_SEQPACKET unix socket (whole message or nothing); when the reader
 *    lags the frame is dropped here and counted, the goggles never wait;
 *  - no reader connected: one non-blocking accept4 per frame, nothing else;
 *  - any error = forward only. The original function always runs.
 *
 * Wire format (one message per frame, little-endian): struct tap_hdr + data.
 * Abstract socket name: "openg3_studio".
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

#define EXPORT __attribute__((visibility("default")))
#define LOG_PATH "/data/local/tmp/openg3_tap.log"
#define SOCK_NAME "openg3_studio"
#define MAX_FRAME (8u << 20)
#define MAX_SLOTS 8
#define ENC_BASE 4 /* slots 0-3: drone streams (decoder), 4-7: share encoder */
/* the drone's native stream is relayed only when this file exists (the PC
 * normally uses the share encoder's output: "LiveView without OSD") */
#define NATIVE_FLAG "/data/local/tmp/openg3_studio_native"

struct tap_hdr {
    uint32_t magic;   /* 'O','G','T','1' */
    uint32_t len;     /* bytes of frame data that follow */
    uint64_t t_us;    /* CLOCK_MONOTONIC when the frame was tapped */
    uint32_t seq;     /* frames seen on this slot */
    uint32_t dropped; /* frames dropped on this slot since start */
    uint8_t slot;     /* 0-3 drone decoders, 4-7 share encoders, by order of appearance */
    uint8_t flags;    /* 1 cached parameter sets, 2 notice only (no data follows) */
    uint8_t rsv[2];
    uint32_t size;    /* bytes of the frame */
};

typedef long (*dump_fn)(void *, const void *, unsigned);

static dump_fn real_dump;
static int enabled;
static int lfd = -1, cfd = -1;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static void *slot_obj[MAX_SLOTS];
static uint32_t slot_seq[MAX_SLOTS], slot_drop[MAX_SLOTS];
static uint64_t slot_last[MAX_SLOTS]; /* now_us() of the slot's last frame */

static void logf_(const char *fmt, ...) __attribute__((format(printf, 1, 2)));
static void logf_(const char *fmt, ...) {
    char buf[256];
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(buf, sizeof buf, fmt, ap);
    va_end(ap);
    if (n <= 0)
        return;
    if (n > (int)sizeof buf - 1)
        n = sizeof buf - 1;
    int fd = open(LOG_PATH, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0644);
    if (fd >= 0) {
        (void)!write(fd, buf, n);
        close(fd);
    }
}

static uint64_t now_us(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000u + (uint64_t)ts.tv_nsec / 1000u;
}

EXPORT long wl_codec_vdec_recv_dump(void *obj, const void *data, unsigned len);

/* The original: next definition after ours, or libwl_codec's own. */
static dump_fn resolve(void) {
    dump_fn f = (dump_fn)dlsym(RTLD_NEXT, "wl_codec_vdec_recv_dump");
    if (!f || f == wl_codec_vdec_recv_dump) {
        void *h = dlopen("libwl_codec.so", RTLD_NOW | RTLD_NOLOAD);
        f = h ? (dump_fn)dlsym(h, "wl_codec_vdec_recv_dump") : NULL;
        if (f == wl_codec_vdec_recv_dump)
            f = NULL;
    }
    return f;
}

__attribute__((constructor)) static void tap_init(void) {
    /* children of the media server must not load the tap again */
    unsetenv("LD_PRELOAD");
    /* The capture serves whatever reader connects. The persistent Mods choice
     * "LiveView / Studio = Non" is enforced upstream (auto_start skips it and the
     * menu toggle stops the tapped server), so the tap no longer consults
     * /data/openg3/no_studio: reading it only at start latched a stale "forward
     * only" that survived the flag being cleared, leaving LiveView black. */
    int s = socket(AF_UNIX, SOCK_SEQPACKET | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
    if (s < 0) {
        logf_("openg3_tap: pid %d, socket failed %d\n", getpid(), errno);
        return;
    }
    struct sockaddr_un a;
    memset(&a, 0, sizeof a);
    a.sun_family = AF_UNIX;
    memcpy(a.sun_path + 1, SOCK_NAME, sizeof SOCK_NAME - 1); /* abstract */
    socklen_t al = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + 1 + sizeof SOCK_NAME - 1);
    if (bind(s, (struct sockaddr *)&a, al) < 0 || listen(s, 1) < 0) {
        logf_("openg3_tap: pid %d, bind/listen failed %d\n", getpid(), errno);
        close(s);
        return;
    }
    lfd = s;
    enabled = 1;
    logf_("openg3_tap: pid %d, listening on @%s\n", getpid(), SOCK_NAME);
}

/* Slot of a decoder or encoder instance. DJI makes new instances when the
 * goggles' video restarts (the old ones are gone): a new one takes a free
 * slot, else the one silent the longest. */
static void ps_forget(int slot);

static int slot_of(void *obj, int base) {
    for (int i = base; i < base + ENC_BASE; i++)
        if (slot_obj[i] == obj)
            return i;
    int k = base;
    for (int i = base; i < base + ENC_BASE; i++) {
        if (!slot_obj[i]) {
            k = i;
            break;
        }
        if (slot_last[i] < slot_last[k])
            k = i;
    }
    slot_obj[k] = obj;
    slot_seq[k] = slot_drop[k] = 0;
    ps_forget(k);
    logf_("openg3_tap: %s instance %p -> slot %d\n", base ? "share encoder" : "decoder", obj, k);
    return k;
}

/* Parameter sets: the drone's stream (H.264 on firmware 01.00.1600, gradual
 * intra refresh, no IDR) carries its SPS/PPS only now and then (start of the
 * stream, I-frame requests). A reader that connects later could not decode,
 * so the latest ones seen are kept per slot and sent first to a new reader
 * (header flag 1). H.264 types 7/8, H.265 types 32/33/34. */
#define PS_MAX 512
enum { PS_VPS, PS_SPS, PS_PPS, PS_N };
static uint8_t ps_data[MAX_SLOTS][PS_N][PS_MAX];
static unsigned ps_len[MAX_SLOTS][PS_N];
static unsigned first_logged[MAX_SLOTS];
static uint8_t ps_codec[MAX_SLOTS]; /* 0 not known yet, 4 H.264, 5 H.265 */

/* a slot taken by a new instance: the old one's parameter sets are not its */
static void ps_forget(int slot) {
    memset(ps_len[slot], 0, sizeof ps_len[slot]);
    first_logged[slot] = 0;
    ps_codec[slot] = 0;
}

/* keeps the frame's parameter sets; 1 when they changed (a stream that
 * starts again) */
static int scan_ps(int slot, const uint8_t *d, unsigned len) {
    int changed = 0;
    unsigned lim = len < 8192 ? len : 8192;
    for (unsigned i = 0; i + 4 < lim; i++) {
        if (d[i] || d[i + 1] || d[i + 2] != 1) continue;
        unsigned s = i + 3;
        unsigned e = s + 1;
        while (e + 3 <= len && !(d[e] == 0 && d[e + 1] == 0 && (d[e + 2] == 1 || (d[e + 2] == 0 && e + 3 < len && d[e + 3] == 1))))
            e++;
        if (e + 3 > len) e = len;
        int t264 = d[s] & 0x1f, t265 = (d[s] >> 1) & 0x3f, k = -1;
        /* the slot's codec, from what only one of them has: H.264's SPS (type
         * 7, then its profile), H.265's VPS (0x40 0x01, first of its set). Read
         * as H.264, an H.265 IDR slice (0x28) passes for a PPS and the real one
         * is lost; read as H.265, some H.264 slices pass for parameter sets. */
        if (t264 == 7 && d[s + 1] >= 44) ps_codec[slot] = 4;
        else if (d[s] == 0x40 && d[s + 1] == 0x01) ps_codec[slot] = 5;
        if (ps_codec[slot] == 4) {
            if (t264 == 7) k = PS_SPS;
            else if (t264 == 8) k = PS_PPS;
        } else if (ps_codec[slot] == 5) {
            if (t265 == 32) k = PS_VPS;
            else if (t265 == 33) k = PS_SPS;
            else if (t265 == 34) k = PS_PPS;
        }
        if (k >= 0 && e - s + 4 <= PS_MAX) {
            static const uint8_t sc[4] = {0, 0, 0, 1};
            if (ps_len[slot][k] != e - s + 4 || memcmp(ps_data[slot][k] + 4, d + s, e - s) != 0) {
                changed = 1;
                logf_("openg3_tap: slot %d parameter set %d (%u bytes)\n", slot, k, e - s);
            }
            memcpy(ps_data[slot][k], sc, 4);
            memcpy(ps_data[slot][k] + 4, d + s, e - s);
            ps_len[slot][k] = e - s + 4;
        }
        i = e - 1;
    }
    return changed;
}

/* diagnostics: NAL types and the start of the first frames of each slot */
static void log_first(int slot, const uint8_t *d, unsigned len) {
    if (first_logged[slot] >= 6) return;
    first_logged[slot]++;
    char types[96];
    int n = 0;
    unsigned lim = len < 8192 ? len : 8192;
    for (unsigned i = 0; i + 3 < lim && n < 80; i++)
        if (!d[i] && !d[i + 1] && d[i + 2] == 1) {
            n += snprintf(types + n, sizeof types - n, "%02x ", d[i + 3]);
            i += 2;
        }
    types[n] = 0;
    logf_("openg3_tap: slot %d frame %u: %u bytes, NAL header bytes %s\n", slot, first_logged[slot], len, types);
    if (first_logged[slot] <= 2) {
        char path[64];
        snprintf(path, sizeof path, "/data/local/tmp/openg3_tap_first_%d.bin", slot);
        int fd = open(path, O_WRONLY | O_CREAT | (first_logged[slot] == 1 ? O_TRUNC : O_APPEND) | O_CLOEXEC, 0644);
        if (fd >= 0) {
            (void)!write(fd, d, len < (512u << 10) ? len : (512u << 10));
            close(fd);
        }
    }
}

/* one message to the reader (`len` bytes of data follow the header, of a
 * frame of `size` bytes); 0 sent, 1 dropped (full), -1 reader gone */
static int send_msg(int slot, uint8_t flags, const void *data, unsigned len, unsigned size) {
    struct tap_hdr h;
    memset(&h, 0, sizeof h);
    h.magic = 0x3154474f; /* "OGT1" */
    h.len = len;
    h.t_us = now_us();
    h.seq = slot_seq[slot];
    h.dropped = slot_drop[slot];
    h.slot = (uint8_t)slot;
    h.flags = flags;
    h.size = size;
    struct iovec iov[2] = {{&h, sizeof h}, {(void *)data, len}};
    struct msghdr m;
    memset(&m, 0, sizeof m);
    m.msg_iov = iov;
    m.msg_iovlen = len ? 2 : 1;
    if (sendmsg(cfd, &m, MSG_DONTWAIT | MSG_NOSIGNAL) >= 0) return 0;
    if (errno == EAGAIN || errno == EWOULDBLOCK || errno == ENOBUFS || errno == EMSGSIZE) return 1;
    return -1;
}

/* a slot's parameter sets to the reader (header flag 1), if it has any */
static int send_ps(int slot) {
    uint8_t blob[PS_N * PS_MAX];
    unsigned n = 0;
    for (int k = 0; k < PS_N; k++) {
        memcpy(blob + n, ps_data[slot][k], ps_len[slot][k]);
        n += ps_len[slot][k];
    }
    return n ? send_msg(slot, 1, blob, n, n) : 0;
}

/* relay the drone's native stream? (flag file, checked once a second) */
static int native_wanted(void) {
    static uint64_t checked;
    static int wanted;
    uint64_t now = now_us();
    if (now - checked > 1000000u) {
        checked = now;
        wanted = access(NATIVE_FLAG, F_OK) == 0;
    }
    return wanted;
}

static void tap(void *obj, int base, const void *data, unsigned len) {
    pthread_mutex_lock(&lock);
    int slot = slot_of(obj, base);
    slot_last[slot] = now_us();
    slot_seq[slot]++;
    log_first(slot, (const uint8_t *)data, len);
    int ps_new = scan_ps(slot, (const uint8_t *)data, len);
    if (cfd < 0) {
        int c = accept4(lfd, NULL, NULL, SOCK_NONBLOCK | SOCK_CLOEXEC);
        if (c < 0)
            goto out;
        int sz = 8 << 20;
        if (setsockopt(c, SOL_SOCKET, SO_SNDBUFFORCE, &sz, sizeof sz) < 0)
            setsockopt(c, SOL_SOCKET, SO_SNDBUF, &sz, sizeof sz);
        cfd = c;
        logf_("openg3_tap: reader connected\n");
        /* parameter sets first, so the reader can decode from now on */
        for (int s = 0; s < MAX_SLOTS; s++)
            if (send_ps(s) < 0) {
                close(cfd);
                cfd = -1;
                goto out;
            }
    }
    int notice = base == 0 && !native_wanted();
    /* a drone stream that starts again while only its notices go out: its
     * parameter sets still reach the PC (its picture size) */
    if (notice && ps_new && send_ps(slot) < 0) {
        close(cfd);
        cfd = -1;
        logf_("openg3_tap: reader gone (%d)\n", errno);
        goto out;
    }
    int r = notice ? send_msg(slot, 2, NULL, 0, len) : send_msg(slot, 0, data, len, len);
    if (notice && r > 0)
        goto out;
    if (r > 0) {
        slot_drop[slot]++;
    } else if (r < 0) {
        close(cfd);
        cfd = -1;
        logf_("openg3_tap: reader gone (%d)\n", errno);
    }
out:
    pthread_mutex_unlock(&lock);
}

static int resolved;

EXPORT long wl_codec_vdec_recv_dump(void *obj, const void *data, unsigned len) {
    if (!__atomic_load_n(&resolved, __ATOMIC_ACQUIRE)) {
        dump_fn r = resolve();
        __atomic_store_n(&real_dump, r, __ATOMIC_RELEASE);
        __atomic_store_n(&resolved, 1, __ATOMIC_RELEASE);
        logf_("openg3_tap: original wl_codec_vdec_recv_dump %s\n", r ? "found" : "NOT FOUND");
    }
    dump_fn f = __atomic_load_n(&real_dump, __ATOMIC_ACQUIRE);
    if (enabled && data && len > 0 && len <= MAX_FRAME)
        tap(obj, 0, data, len);
    return f ? f(obj, data, len) : 0;
}

/* Share encoder settings. When the share pipeline is built, libOmxWlSink reads
 * DJI's encoder configuration (wifi_share_pipe.json "url" ->
 * /etc/wifi_share_cfg.json -> wl_config_filename
 * /etc/ZV902_lv_venc_period_gdr.json) with fopen. If
 * /data/local/tmp/openg3_venc.json exists, that copy is read instead (bitrate,
 * encoding mode); /system is never touched. Any other fopen goes straight to
 * libc. Applied at the share's next start. */
#define VENC_CFG "/etc/ZV902_lv_venc_period_gdr.json"
#define VENC_CFG_SYS "/system/etc/ZV902_lv_venc_period_gdr.json"
#define VENC_OVERRIDE "/data/local/tmp/openg3_venc.json"
typedef FILE *(*fopen_fn)(const char *, const char *);

EXPORT FILE *fopen(const char *path, const char *mode) {
    static fopen_fn real;
    fopen_fn f = __atomic_load_n(&real, __ATOMIC_ACQUIRE);
    if (!f) {
        f = (fopen_fn)dlsym(RTLD_NEXT, "fopen");
        if (!f || f == fopen) {
            void *h = dlopen("libc.so", RTLD_NOW | RTLD_NOLOAD);
            f = h ? (fopen_fn)dlsym(h, "fopen") : NULL;
        }
        __atomic_store_n(&real, f, __ATOMIC_RELEASE);
    }
    if (!f || f == fopen) {
        errno = ENOSYS;
        return NULL;
    }
    if (path && (strcmp(path, VENC_CFG) == 0 || strcmp(path, VENC_CFG_SYS) == 0) && access(VENC_OVERRIDE, R_OK) == 0) {
        logf_("openg3_tap: share encoder settings read from %s\n", VENC_OVERRIDE);
        return f(VENC_OVERRIDE, mode);
    }
    return f(path, mode);
}

/* Full pictures of the share encoder. DJI's share service never lifts its
 * "send a full picture" request for our relay (libwlm logs
 * libwlm_share_liveview_bool_iframe_v2:1 forever), so the encoder recovers
 * non-stop: a fast refresh band crossing the picture in DJI's GDR mode, a full
 * picture every few frames in on-demand mode. The encoder asks
 * wl_codec_venc_check_error_recovery(obj) each frame (through libwl_codec's
 * PLT), which sets priv->force_i (priv = *(obj + 8), +0x1a4 on firmware
 * 01.00.1600) when a full picture is due. Keep at most one every 2 s: no band
 * in on-demand mode, and a regular full picture for players that join. Only
 * when DJI's code still stores force_i where expected (checked in memory). */
#define IFRAME_MIN_US 2000000u
#define FORCE_I_OFF 0x1a4
#define FORCE_I_STORE_AT 0xec       /* str w9, [x21, #0x1a4] in the original */
#define FORCE_I_STORE_INSN 0xb901a6a9u
typedef long (*recovery_fn)(void *);

EXPORT long wl_codec_venc_check_error_recovery(void *obj);

EXPORT long wl_codec_venc_check_error_recovery(void *obj) {
    static recovery_fn real;
    static int resolved_rec, layout_ok;
    static uint64_t last_i;
    if (!__atomic_load_n(&resolved_rec, __ATOMIC_ACQUIRE)) {
        recovery_fn f = (recovery_fn)dlsym(RTLD_NEXT, "wl_codec_venc_check_error_recovery");
        if (!f || f == wl_codec_venc_check_error_recovery) {
            void *h = dlopen("libwl_codec.so", RTLD_NOW | RTLD_NOLOAD);
            f = h ? (recovery_fn)dlsym(h, "wl_codec_venc_check_error_recovery") : NULL;
            if (f == wl_codec_venc_check_error_recovery)
                f = NULL;
        }
        layout_ok = f && *(const uint32_t *)((const uint8_t *)f + FORCE_I_STORE_AT) == FORCE_I_STORE_INSN;
        __atomic_store_n(&real, f, __ATOMIC_RELEASE);
        __atomic_store_n(&resolved_rec, 1, __ATOMIC_RELEASE);
        logf_("openg3_tap: share encoder recovery %s\n",
              !f ? "original NOT FOUND" : layout_ok ? "limited to one full picture per 2 s" : "left alone (unknown firmware)");
    }
    recovery_fn f = __atomic_load_n(&real, __ATOMIC_ACQUIRE);
    long r = f ? f(obj) : 0;
    /* only with OpenG3's encoder settings: DJI's own mode needs its recovery */
    static uint64_t checked;
    static int ours;
    uint64_t t = now_us();
    if (t - checked > 1000000u) {
        checked = t;
        ours = access(VENC_OVERRIDE, F_OK) == 0;
    }
    if (layout_ok && ours && obj) {
        uint8_t *priv = *(uint8_t **)((uint8_t *)obj + 8);
        if (priv) {
            volatile int32_t *force_i = (volatile int32_t *)(priv + FORCE_I_OFF);
            if (*force_i == 1) {
                uint64_t now = now_us();
                if (now - last_i < IFRAME_MIN_US)
                    *force_i = 0;
                else
                    last_i = now;
            }
        }
    }
    return r;
}

/* Full frame rate for the PC. The LiveView share takes the screen from DJI's
 * LCDC writeback, which LiveviewWorkMode::updateRecordParam sets through
 * LiveviewObjectLcdc::setLcdcWriteBackDropFrameType(type): with
 * dji_media_service.json's max_display_fps 100, type 0 (keep every frame)
 * only when the display runs at exactly 60 or 120 Hz, else 1 (drop every
 * other frame). With the drone at 30/60 img/s the display runs at 59.94 Hz,
 * truncated to 59: half the frames are dropped and LiveView gets 30 img/s.
 * The call goes through libWorkModeLiveview's PLT: keep every frame (60 img/s
 * at 59.94 Hz; at 100 Hz DJI also halves the share's own rate: 50 img/s).
 * Only the screen copy changes, not the goggles' display.
 * Kill switch: /data/openg3/no_full_fps at the media server's start. */
#define FULL_FPS_OFF "/data/openg3/no_full_fps"
typedef int (*drop_fn)(void *, int);
static const char DROP_SYM[] =
    "_ZN3dji18LiveviewObjectLcdc29setLcdcWriteBackDropFrameTypeE17OMX_DROPFRAMETYPE";

EXPORT int _ZN3dji18LiveviewObjectLcdc29setLcdcWriteBackDropFrameTypeE17OMX_DROPFRAMETYPE(void *self, int type);

EXPORT int _ZN3dji18LiveviewObjectLcdc29setLcdcWriteBackDropFrameTypeE17OMX_DROPFRAMETYPE(void *self, int type) {
    static drop_fn real;
    static int resolved_drop, full = -1;
    if (!__atomic_load_n(&resolved_drop, __ATOMIC_ACQUIRE)) {
        drop_fn f = (drop_fn)dlsym(RTLD_NEXT, DROP_SYM);
        if (!f || f == _ZN3dji18LiveviewObjectLcdc29setLcdcWriteBackDropFrameTypeE17OMX_DROPFRAMETYPE) {
            void *h = dlopen("libWorkModeLiveview.so", RTLD_NOW | RTLD_NOLOAD);
            f = h ? (drop_fn)dlsym(h, DROP_SYM) : NULL;
            if (f == _ZN3dji18LiveviewObjectLcdc29setLcdcWriteBackDropFrameTypeE17OMX_DROPFRAMETYPE)
                f = NULL;
        }
        __atomic_store_n(&real, f, __ATOMIC_RELEASE);
        __atomic_store_n(&resolved_drop, 1, __ATOMIC_RELEASE);
    }
    if (full < 0)
        full = access(FULL_FPS_OFF, F_OK) != 0;
    int want = full ? 0 : type;
    drop_fn f = __atomic_load_n(&real, __ATOMIC_ACQUIRE);
    logf_("openg3_tap: screen writeback drop type %d -> %d%s\n", type, want, f ? "" : " (original NOT FOUND)");
    return f ? f(self, want) : -1;
}

/* The share encoder's output: libwl_codec encodes the LiveView share
 * (screen, or the drone's video without OSD when the share source is the
 * drone: stream_source_type 0) and, before sending each frame to the share
 * service, calls its own wl_codec_venc_send_dump(obj, frame, len) - DJI's
 * debug dump, disabled in retail builds (wl_codec_venc send path @0x16654 and
 * @0x16950, through the PLT). Same handling as the decoder side. */
EXPORT long wl_codec_venc_send_dump(void *obj, const void *data, unsigned len);

static dump_fn real_venc_dump;
static int venc_resolved;

static dump_fn resolve_venc(void) {
    dump_fn f = (dump_fn)dlsym(RTLD_NEXT, "wl_codec_venc_send_dump");
    if (!f || f == wl_codec_venc_send_dump) {
        void *h = dlopen("libwl_codec.so", RTLD_NOW | RTLD_NOLOAD);
        f = h ? (dump_fn)dlsym(h, "wl_codec_venc_send_dump") : NULL;
        if (f == wl_codec_venc_send_dump)
            f = NULL;
    }
    return f;
}

EXPORT long wl_codec_venc_send_dump(void *obj, const void *data, unsigned len) {
    if (!__atomic_load_n(&venc_resolved, __ATOMIC_ACQUIRE)) {
        dump_fn r = resolve_venc();
        __atomic_store_n(&real_venc_dump, r, __ATOMIC_RELEASE);
        __atomic_store_n(&venc_resolved, 1, __ATOMIC_RELEASE);
        logf_("openg3_tap: original wl_codec_venc_send_dump %s\n", r ? "found" : "NOT FOUND");
    }
    dump_fn f = __atomic_load_n(&real_venc_dump, __ATOMIC_ACQUIRE);
    if (enabled && data && len > 0 && len <= MAX_FRAME)
        tap(obj, ENC_BASE, data, len);
    return f ? f(obj, data, len) : 0;
}
