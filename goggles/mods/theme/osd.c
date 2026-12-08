// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
/* ─────────────────────── OSD zones for OpenG3's Studio ─────────────────────── */
/*
 * OpenG3's Studio output is the drone's own video plus only the OSD items the
 * user picks; their pixels come from here. EW draws the whole interface into
 * the viewport bitmap EwBeginUpdate returns, and the frame is complete when
 * EwEndUpdate is called (libew_gls calls both through its PLT, so these
 * preloaded definitions run, then forward to the originals).
 *
 * While a reader (g3stream --capture) is connected to @openg3_osd (abstract
 * unix socket, SOCK_SEQPACKET), each zone listed in
 * /data/local/tmp/openg3_osd_zones ("x y w h" per line, interface pixels) that
 * a frame touched is copied to it, at most every 50 ms (and every zone again
 * every 2 s), as one message:
 *   u32 'OGO1', u16 x, u16 y, u16 w, u16 h, then w*h*4 bytes (the
 *   interface's pixels as EW stores them: premultiplied, 4 bytes each).
 * A reader that connects gets every zone at once. The socket is non-blocking:
 * a reader that lags loses updates, the interface never waits. No reader: one
 * non-blocking accept4 per frame. No zones file: nothing is copied. Reads
 * only: nothing of the interface is changed. The curved OSD (curve.c) bends
 * the frame first; a zone gets its unbent pixels back (curve_unbend): the
 * Studio keeps DJI's straight OSD.
 */
#include <errno.h>
#include <stddef.h>
#include <stdint.h>
#include <sys/socket.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <time.h>

#define OSD_SOCK "openg3_osd"
#define OSD_ZONES "/data/local/tmp/openg3_osd_zones"
#define OSD_MAX_ZONES 32
#define OSD_MAX_PIXELS (640 * 400)
#define OSD_INTERVAL_US 50000u

typedef void *(*begin_update_fn)(void *viewport);
typedef void (*end_update_fn)(void *viewport, bmp_rect area);

static begin_update_fn r_begin_update;
static end_update_fn r_end_update;
static void *g_osd_vp, *g_osd_fb;
static int g_osd_lfd = -1, g_osd_cfd = -1, g_osd_off;
static bmp_rect g_zone[OSD_MAX_ZONES];
static int g_zone_n, g_zone_dirty[OSD_MAX_ZONES];
static struct timespec g_zones_mtime;
static uint64_t g_zones_checked, g_osd_sent, g_osd_refresh, g_osd_listen_tried;
static unsigned char *g_osd_px;

static uint64_t osd_now_us(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000u + (uint64_t)ts.tv_nsec / 1000u;
}

static void *ewrte_sym(const char *name) {
    void *f = dlsym(RTLD_NEXT, name);
    if (!f) {
        void *h = dlopen("libewrte_gfx_soft.11.00.so", RTLD_NOW | RTLD_NOLOAD);
        f = h ? dlsym(h, name) : 0;
    }
    return f;
}

static void osd_listen(void) {
    int s = socket(AF_UNIX, SOCK_SEQPACKET | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
    if (s < 0) return;
    struct sockaddr_un a;
    memset(&a, 0, sizeof a);
    a.sun_family = AF_UNIX;
    memcpy(a.sun_path + 1, OSD_SOCK, sizeof OSD_SOCK - 1); /* abstract */
    socklen_t al = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + 1 + sizeof OSD_SOCK - 1);
    if (bind(s, (struct sockaddr *)&a, al) < 0 || listen(s, 1) < 0) {
        close(s);
        return;
    }
    g_osd_lfd = s;
    OGLOG("osd: listening on @openg3_osd");
}

/* "x y w h" lines; every zone is sent again after a change */
static void osd_load_zones(void) {
    g_zone_n = 0;
    FILE *f = fopen(OSD_ZONES, "r");
    if (!f) return;
    int x, y, w, h;
    while (g_zone_n < OSD_MAX_ZONES && fscanf(f, "%d %d %d %d", &x, &y, &w, &h) == 4) {
        if (x < 0 || y < 0 || w <= 0 || h <= 0 || x > 8192 || y > 8192 || (long)w * h > OSD_MAX_PIXELS) continue;
        g_zone[g_zone_n] = (bmp_rect){ x, y, x + w, y + h };
        g_zone_dirty[g_zone_n] = 1;
        g_zone_n++;
    }
    fclose(f);
}

static void osd_check_zones(uint64_t now) {
    if (now - g_zones_checked < 1000000u) return;
    g_zones_checked = now;
    struct stat st;
    struct timespec m = { 0, 0 };
    if (stat(OSD_ZONES, &st) == 0) m = st.st_mtim;
    if (m.tv_sec != g_zones_mtime.tv_sec || m.tv_nsec != g_zones_mtime.tv_nsec) {
        g_zones_mtime = m;
        osd_load_zones();
    }
}

static void osd_drop_reader(void) {
    close(g_osd_cfd);
    g_osd_cfd = -1;
}

static void curve_unbend(bmp_rect z, unsigned char *px);   /* curve.c */

/* one zone to the reader: 0 sent or dropped, -1 reader gone, -2 pixels not
 * readable */
static int osd_send_zone(void *fb, bmp_rect z) {
    static lockbmp_fn lock;
    static unlockbmp_fn unlock;
    if (!lock) lock = (lockbmp_fn)dlsym(RTLD_DEFAULT, "EwLockBitmap");
    if (!unlock) unlock = (unlockbmp_fn)dlsym(RTLD_DEFAULT, "EwUnlockBitmap");
    if (!lock || !unlock) return -2;
    /* clip to the interface (XBitmap: int Format, then the frame size) */
    int bw = ((int *)fb)[1], bh = ((int *)fb)[2];
    if (bw <= 0 || bh <= 0 || bw > 8192 || bh > 8192) return -2;
    if (z.x2 > bw) z.x2 = bw;
    if (z.y2 > bh) z.y2 = bh;
    if (z.x1 >= z.x2 || z.y1 >= z.y2) return 0;
    surf_mem *L = lock(fb, 0, z, 1, 0);
    if (!L) return 0;
    int w = z.x2 - z.x1, h = z.y2 - z.y1, ok = L->pixel1 && L->pitch1x == 4;
    if (ok)
        for (int y = 0; y < h; y++)
            memcpy(g_osd_px + (size_t)y * w * 4, L->pixel1 + (long)y * L->pitch1y, (size_t)w * 4);
    unlock(L);
    if (!ok) return -2;
    curve_unbend(z, g_osd_px);
    unsigned char hdr[12];
    uint32_t magic = 0x314f474f; /* "OGO1" */
    uint16_t v[4] = { (uint16_t)z.x1, (uint16_t)z.y1, (uint16_t)w, (uint16_t)h };
    memcpy(hdr, &magic, 4);
    memcpy(hdr + 4, v, 8);
    struct iovec iov[2] = { { hdr, sizeof hdr }, { g_osd_px, (size_t)w * h * 4 } };
    struct msghdr m;
    memset(&m, 0, sizeof m);
    m.msg_iov = iov;
    m.msg_iovlen = 2;
    if (sendmsg(g_osd_cfd, &m, MSG_DONTWAIT | MSG_NOSIGNAL) >= 0) return 0;
    if (errno == EAGAIN || errno == EWOULDBLOCK || errno == ENOBUFS || errno == EMSGSIZE) return 0;
    return -1;
}

static void osd_frame(void *fb, bmp_rect area) {
    uint64_t now = osd_now_us();
    if (g_osd_lfd < 0) {
        if (now - g_osd_listen_tried < 5000000u) return;
        g_osd_listen_tried = now;
        osd_listen();
        if (g_osd_lfd < 0) return;
    }
    if (g_osd_cfd < 0) {
        int c = accept4(g_osd_lfd, NULL, NULL, SOCK_NONBLOCK | SOCK_CLOEXEC);
        if (c < 0) return;
        int sz = 4 << 20;
        if (setsockopt(c, SOL_SOCKET, SO_SNDBUFFORCE, &sz, sizeof sz) < 0)
            setsockopt(c, SOL_SOCKET, SO_SNDBUF, &sz, sizeof sz);
        if (!g_osd_px) g_osd_px = malloc((size_t)OSD_MAX_PIXELS * 4);
        if (!g_osd_px) {
            close(c);
            return;
        }
        g_osd_cfd = c;
        g_zones_checked = 0;
        g_zones_mtime = (struct timespec){ -1, -1 }; /* reload: every zone once */
        char msg[64];
        snprintf(msg, sizeof msg, "osd: reader connected, interface %dx%d", ((int *)fb)[1], ((int *)fb)[2]);
        OGLOG(msg);
    }
    osd_check_zones(now);
    /* every zone again every 2 s: an update the reader lost gets fixed */
    if (now - g_osd_refresh > 2000000u) {
        g_osd_refresh = now;
        for (int i = 0; i < g_zone_n; i++) g_zone_dirty[i] = 1;
    }
    for (int i = 0; i < g_zone_n; i++)
        if (area.x1 < g_zone[i].x2 && g_zone[i].x1 < area.x2 && area.y1 < g_zone[i].y2 && g_zone[i].y1 < area.y2)
            g_zone_dirty[i] = 1;
    if (now - g_osd_sent < OSD_INTERVAL_US) return;
    g_osd_sent = now;
    for (int i = 0; i < g_zone_n; i++) {
        if (!g_zone_dirty[i]) continue;
        g_zone_dirty[i] = 0;
        int r = osd_send_zone(fb, g_zone[i]);
        if (r == -2) {
            g_osd_off = 1; /* the interface's pixels are not readable: stop for good */
            OGLOG("osd: interface pixels NOT readable, OSD zones off");
            osd_drop_reader();
            return;
        }
        if (r < 0) {
            OGLOG("osd: reader gone");
            osd_drop_reader();
            return;
        }
    }
}

/* Only the interface's main viewport (the first one at least 1280 pixels
 * wide) is read; another one, if any, is left alone. */
static void curve_begin(void);   /* curve.c */
static void curve_frame(void *fb);

__attribute__((visibility("default")))
void *EwBeginUpdate(void *viewport) {
    if (!r_begin_update) r_begin_update = (begin_update_fn)ewrte_sym("EwBeginUpdate");
    void *fb = r_begin_update ? r_begin_update(viewport) : 0;
    if (!g_osd_vp && fb && ((int *)fb)[1] >= 1280) g_osd_vp = viewport;
    g_osd_fb = viewport == g_osd_vp ? fb : 0;
    if (g_osd_fb) curve_begin();
    return fb;
}

__attribute__((visibility("default")))
void EwEndUpdate(void *viewport, bmp_rect area) {
    if (!r_end_update) r_end_update = (end_update_fn)ewrte_sym("EwEndUpdate");
    if (viewport == g_osd_vp && g_osd_fb) {
        curve_frame(g_osd_fb);
        if (!g_osd_off) osd_frame(g_osd_fb, area);
    }
    g_osd_fb = 0;
    if (r_end_update) r_end_update(viewport, area);
}
